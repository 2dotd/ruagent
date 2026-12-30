//! Port of docker-agent `pkg/runtime/structured_output.go`: tool-mode
//! structured output. The agent gets an internal output tool; a valid,
//! exclusive call to it ends the turn with the validated JSON as the answer,
//! and a plain-text stop earns a bounded reminder before the run fails with
//! `structured_output_failed`.
//!
//! Deviations: Go wraps each intercepted call in an OTel span and records
//! tool-call telemetry; the runtime has no tracer, so only `tracing` logs
//! remain. `ERROR_CODE_STRUCTURED_OUTPUT_FAILED` lives here rather than in
//! the frozen `event` module.

use ruagent_config::latest::StructuredOutput;
use ruagent_core::chat::{Message as ChatMessage, MessageRole};
use ruagent_core::tools::{NoopRuntime, Tool, ToolCall, ToolCallResult};
use ruagent_core::{Context, Error, Result};
use ruagent_platform::modelinfo::lookup_claude5;
use ruagent_tools::builtin::structuredoutput::TOOL_NAME;

use super::event::{Event, EventSink};
use super::local::LocalRuntime;
use crate::agent::Agent;
use crate::session::SharedSession;

/// Go `ErrorCodeStructuredOutputFailed` (event.go:336).
pub const ERROR_CODE_STRUCTURED_OUTPUT_FAILED: &str = "structured_output_failed";

/// Go `maxStructuredOutputReminders`.
pub(crate) const MAX_STRUCTURED_OUTPUT_REMINDERS: i32 = 2;

/// Go `structuredOutputReminderText`.
fn reminder_text() -> String {
    format!(
        "Reminder: this conversation requires structured output. Do not answer in plain text. Call the {TOOL_NAME} tool with your final answer as arguments matching its JSON schema; a valid call ends the turn."
    )
}

/// Go `loopState.structuredOutputReminderMessages`: the transient system
/// reminder, never persisted.
pub(crate) fn reminder_messages(reminders: i32) -> Vec<ChatMessage> {
    if reminders == 0 {
        return Vec::new();
    }
    vec![ChatMessage {
        role: MessageRole::System,
        content: reminder_text(),
        ..Default::default()
    }]
}

/// Go `findToolByName`.
fn find_tool_by_name<'a>(tools: &'a [Tool], name: &str) -> Option<&'a Tool> {
    tools.iter().find(|t| t.name == name)
}

/// Go `structuredOutputEnabled`.
pub(crate) fn structured_output_enabled(sess: &SharedSession, a: &Agent) -> bool {
    StructuredOutput::tool_mode(a.structured_output())
        && !sess.read().unwrap().disable_structured_output
}

/// Go `appendStructuredOutputTool`: a name collision with the reserved tool
/// or an uncompilable schema fails the turn.
pub(crate) fn append_structured_output_tool(
    mut tools: Vec<Tool>,
    sess: &SharedSession,
    a: &Agent,
) -> Result<Vec<Tool>> {
    if !structured_output_enabled(sess, a) {
        return Ok(tools);
    }
    let ot = a.structured_output_tool().map_err(|e| {
        Error::Other(anyhow::anyhow!(
            "invalid structured_output configuration: {e}"
        ))
    })?;
    let Some(ot) = ot else {
        return Ok(tools);
    };
    if tools.iter().any(|t| t.name == TOOL_NAME) {
        return Err(Error::Other(anyhow::anyhow!(
            "tool name {TOOL_NAME:?} is reserved for tool-mode structured output; rename or remove the conflicting tool"
        )));
    }
    tools.push(ot.definition());
    Ok(tools)
}

/// What [`LocalRuntime::handle_structured_output_calls`] decided.
pub(crate) struct StructuredOutcome {
    /// The calls left for the dispatcher.
    pub dispatch: Vec<ToolCall>,
    /// A valid exclusive call: its output is the turn's final answer.
    pub finalized: Option<String>,
}

impl LocalRuntime {
    /// Go `handleStructuredOutputCalls`: intercepts output-tool calls before
    /// dispatch. They bypass approval and user tool hooks; every intercepted
    /// call gets a recorded response so the history stays well formed.
    #[allow(clippy::too_many_arguments)]
    pub(crate) async fn handle_structured_output_calls(
        &self,
        ctx: &Context,
        sess: &SharedSession,
        a: &Agent,
        calls: &[ToolCall],
        tools: &[Tool],
        model_id: &str,
        events: &EventSink,
    ) -> StructuredOutcome {
        let passthrough = StructuredOutcome {
            dispatch: calls.to_vec(),
            finalized: None,
        };
        if !structured_output_enabled(sess, a) {
            return passthrough;
        }
        let (output_calls, other_calls): (Vec<_>, Vec<_>) = calls
            .iter()
            .cloned()
            .partition(|tc| tc.function.name == TOOL_NAME);
        if output_calls.is_empty() {
            return passthrough;
        }
        let Some(tool) = find_tool_by_name(tools, TOOL_NAME).cloned() else {
            return passthrough;
        };

        if output_calls.len() > 1 || !other_calls.is_empty() {
            tracing::warn!(
                agent = a.name(),
                output_calls = output_calls.len(),
                other_calls = other_calls.len(),
                "Structured output call rejected: not exclusive in its batch"
            );
            let reject = format!(
                "Structured output rejected: {TOOL_NAME} must be the only tool call in the response. Finish any other tool use first, then call {TOOL_NAME} alone with the final answer."
            );
            for tc in &output_calls {
                self.reject_structured_output_call(ctx, sess, a, tc, &tool, &reject, events)
                    .await;
            }
            return StructuredOutcome {
                dispatch: other_calls,
                finalized: None,
            };
        }

        let tc = &output_calls[0];
        let result = self
            .run_structured_output_call(ctx, sess, a, tc, &tool, events)
            .await;
        if result.is_error {
            tracing::debug!(agent = a.name(), error = %result.output, "Structured output call failed validation; letting the model retry");
            return StructuredOutcome {
                dispatch: Vec::new(),
                finalized: None,
            };
        }

        self.add_agent_message(
            sess,
            a,
            ChatMessage {
                role: MessageRole::Assistant,
                content: result.output.clone(),
                created_at: self.now_rfc3339(),
                model: model_id.to_string(),
                ..Default::default()
            },
            events,
        )
        .await;
        StructuredOutcome {
            dispatch: Vec::new(),
            finalized: Some(result.output),
        }
    }

    /// Go `runStructuredOutputCall`: validates the final answer through the
    /// tool's handler and records the response.
    async fn run_structured_output_call(
        &self,
        ctx: &Context,
        sess: &SharedSession,
        a: &Agent,
        tc: &ToolCall,
        tool: &Tool,
        events: &EventSink,
    ) -> ToolCallResult {
        let result = self
            .instrument_structured_output_call(ctx, sess, a, tc, async {
                match &tool.handler {
                    Some(h) => h.call(ctx, tc, &NoopRuntime).await,
                    None => Err(ruagent_core::Error::Other(anyhow::anyhow!(
                        "structured output handler missing"
                    ))),
                }
            })
            .await;
        self.record_structured_output_response(sess, a, tc, tool, &result, events)
            .await;
        result
    }

    /// Go `rejectStructuredOutputCall`: answers a structured-output call with
    /// `reject_msg` without running its handler.
    #[allow(clippy::too_many_arguments)]
    async fn reject_structured_output_call(
        &self,
        ctx: &Context,
        sess: &SharedSession,
        a: &Agent,
        tc: &ToolCall,
        tool: &Tool,
        reject_msg: &str,
        events: &EventSink,
    ) {
        let result = self
            .instrument_structured_output_call(ctx, sess, a, tc, async {
                Ok(ToolCallResult::error(reject_msg))
            })
            .await;
        self.record_structured_output_response(sess, a, tc, tool, &result, events)
            .await;
    }

    /// Go `instrumentStructuredOutputCall`: runs `exec` and reports the call
    /// to telemetry; a handler error becomes an error result. (No OTel span:
    /// the runtime has no tracer.)
    async fn instrument_structured_output_call(
        &self,
        ctx: &Context,
        sess: &SharedSession,
        a: &Agent,
        tc: &ToolCall,
        exec: impl std::future::Future<Output = ruagent_core::Result<ToolCallResult>>,
    ) -> ToolCallResult {
        let started = (self.inner.now)();
        let (result, call_err) = match exec.await {
            Ok(r) => {
                let err = r.is_error.then(|| anyhow::anyhow!("{}", r.output));
                (r, err)
            }
            Err(e) => (
                ToolCallResult::error(format!("Error calling tool: {e}")),
                Some(anyhow::anyhow!("{e}")),
            ),
        };
        let elapsed = ((self.inner.now)() - started).to_std().unwrap_or_default();
        let sid = sess.read().unwrap().id.clone();
        self.inner.telemetry.record_tool_call(
            ctx,
            &tc.function.name,
            &sid,
            a.name(),
            elapsed,
            call_err.as_ref(),
        );
        result
    }

    /// Go `recordStructuredOutputResponse`.
    async fn record_structured_output_response(
        &self,
        sess: &SharedSession,
        a: &Agent,
        tc: &ToolCall,
        tool: &Tool,
        result: &ToolCallResult,
        events: &EventSink,
    ) {
        events.emit(Event::tool_call(tc.clone(), tool.clone(), a.name()));
        events.emit(Event::tool_call_response(
            &tc.id,
            tool.clone(),
            Some(result.clone()),
            &result.output,
            a.name(),
        ));
        let content = if result.output.trim().is_empty() {
            "(no output)".to_string()
        } else {
            result.output.clone()
        };
        self.add_agent_message(
            sess,
            a,
            ChatMessage {
                role: MessageRole::Tool,
                content,
                tool_call_id: tc.id.clone(),
                is_error: result.is_error,
                created_at: self.now_rfc3339(),
                ..Default::default()
            },
            events,
        )
        .await;
    }

    /// Go `structuredOutputStop`: a plain-text stop under tool mode. Returns
    /// `true` to continue with a reminder, `false` when the run failed.
    /// Claude 5 models reject a request ending on their own answer, so they
    /// fail at once.
    pub(crate) async fn structured_output_stop(
        &self,
        ctx: &Context,
        sess: &SharedSession,
        a: &Agent,
        serving_model: &str,
        reminders: &mut i32,
        events: &EventSink,
    ) -> bool {
        let rejects_prefill = lookup_claude5(serving_model).is_some();
        if !rejects_prefill && *reminders < MAX_STRUCTURED_OUTPUT_REMINDERS {
            *reminders += 1;
            tracing::info!(
                agent = a.name(),
                reminder = *reminders,
                max = MAX_STRUCTURED_OUTPUT_REMINDERS,
                "Model stopped without structured output; injecting transient reminder"
            );
            return true;
        }
        let msg = if rejects_prefill {
            format!(
                "Agent terminated: the model did not deliver structured output via the {TOOL_NAME} tool; {serving_model} cannot be reminded because it rejects a request ending on its own answer."
            )
        } else {
            format!(
                "Agent terminated: the model did not deliver structured output via the {TOOL_NAME} tool after {MAX_STRUCTURED_OUTPUT_REMINDERS} reminders."
            )
        };
        tracing::warn!(
            agent = a.name(),
            max = MAX_STRUCTURED_OUTPUT_REMINDERS,
            "Structured output failed: reminders exhausted"
        );
        self.emit_error(sess, ERROR_CODE_STRUCTURED_OUTPUT_FAILED, &msg, events)
            .await;
        self.notify_error(ctx, a, sess, &msg).await;
        self.add_agent_message(
            sess,
            a,
            ChatMessage {
                role: MessageRole::Assistant,
                content: msg,
                created_at: self.now_rfc3339(),
                ..Default::default()
            },
            events,
        )
        .await;
        false
    }
}

#[cfg(test)]
#[path = "structured_output_tests.rs"]
mod structured_output_tests;
