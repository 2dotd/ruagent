//! Port of `pkg/ahphost/translate/turn.go`: a turn's runtime events into
//! chat actions, and users' tool call confirmations back to the runtime.

use std::collections::HashMap;
use std::sync::Arc;

use base64::Engine as _;
use chrono::{DateTime, Utc};
use ruagent_core::tools::{FunctionCall, Tool, ToolCall, ToolCallResult as RuntimeToolResult};
use ruagent_runtime::runtime::event::{
    ERROR_CODE_CONTEXT_EXCEEDED, ERROR_CODE_MODEL_ERROR, ERROR_CODE_RATE_LIMITED,
    ERROR_CODE_TOOL_FAILED,
};
use ruagent_runtime::runtime::{Event, ResumeRequest};

use crate::ahphost::types::{
    ActionType, ChatActivityChangedAction, ChatDeltaAction, ChatErrorAction, ChatReasoningAction,
    ChatResponsePartAction, ChatToolCallCompleteAction, ChatToolCallConfirmedAction,
    ChatToolCallContentChangedAction, ChatToolCallDeltaAction, ChatToolCallReadyAction,
    ChatToolCallStartAction, ChatTurnCancelledAction, ChatTurnCompleteAction, ChatUsageAction,
    ConfirmationOption, ConfirmationOptionKind, ErrorInfo, ErrorResponsePart, MarkdownResponsePart,
    ReasoningResponsePart, ResponsePart, ResponsePartKind, StateAction, StringOrMarkdown,
    ToolCallCancellationReason, ToolCallClientContributor, ToolCallConfirmationReason,
    ToolCallContributor, ToolCallContributorKind, ToolCallResult, ToolInput, ToolResultContent,
    ToolResultContentType, ToolResultEmbeddedResourceContent, ToolResultResourceContent,
    ToolResultTextContent, UsageInfo,
};
use crate::ahphost::wire;

/// Confirmation option IDs offered for a tool call.
pub const OPTION_APPROVE: &str = "approve";
pub const OPTION_APPROVE_ALWAYS: &str = "approve-always";
pub const OPTION_DENY: &str = "deny";

/// Marks the tools of an active client: the category names the client
/// that runs them.
const CLIENT_TOOL_CATEGORY: &str = "ahp-client:";

/// Go `ClientToolCategory`: the category of the tools a client runs.
pub fn client_tool_category(client_id: &str) -> String {
    format!("{CLIENT_TOOL_CATEGORY}{client_id}")
}

/// Go `clientToolOwner`: the client that runs a tool, if a client does.
fn client_tool_owner(def: &Tool) -> Option<&str> {
    def.category.strip_prefix(CLIENT_TOOL_CATEGORY)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PartKind {
    Markdown,
    Reasoning,
}

/// The text part that streamed content is appended to.
struct OpenPart {
    id: String,
    kind: PartKind,
    source: String,
    started: DateTime<Utc>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum ToolPhase {
    Streaming,
    AwaitingConfirmation,
    Running,
    Done,
}

/// One invocation of a tool.
struct ToolCallState {
    id: String,
    def: Tool,
    phase: ToolPhase,
    /// What it printed, its tail past [`MAX_TOOL_OUTPUT`].
    output: String,
}

/// The last error of the turn's agent (Go `*runtime.ErrorEvent`).
#[derive(Clone)]
struct TurnError {
    code: String,
    message: String,
}

/// Go `Turn`: turns the runtime events of one turn into chat actions.
pub struct Turn {
    turn_id: String,
    started_at: DateTime<Utc>,
    now: Arc<dyn Fn() -> DateTime<Utc> + Send + Sync>,

    // Kept for parity with Go, which records it but does not read it in
    // this package.
    #[allow(dead_code)]
    resuming: bool,
    /// Keeps part IDs unique across the runs of a turn.
    part_prefix: String,
    parts: usize,
    open: Option<OpenPart>,
    /// Current invocations by (agent, runtime call ID). Runtime IDs repeat
    /// within a turn, so every invocation gets an AHP ID of its own.
    calls: HashMap<(String, String), ToolCallState>,
    num_calls: usize,
    /// Sums the turn's model responses.
    used: UsageInfo,
    /// What the chat shows it is doing, empty when nothing.
    activity: String,
    /// The session of the turn's agent.
    root: String,
    /// The last error of the turn's agent, unless it answered after: some
    /// errors, such as a failed compaction, do not end the turn.
    err: Option<TurnError>,
}

/// Failures a later run of the same history can get past.
const RESUMABLE_ERRORS: &[&str] = &[
    "",
    ERROR_CODE_MODEL_ERROR,
    ERROR_CODE_RATE_LIMITED,
    ERROR_CODE_CONTEXT_EXCEEDED,
    ERROR_CODE_TOOL_FAILED,
];

/// Bounds the streamed output of a running call shown at once.
const MAX_TOOL_OUTPUT: usize = 64 << 10;

impl Turn {
    /// Go `NewTurn`: translates a run of `turn_id`. A resuming run
    /// continues a failed turn, whose parts exist.
    pub fn new(
        turn_id: &str,
        started_at: DateTime<Utc>,
        now: Arc<dyn Fn() -> DateTime<Utc> + Send + Sync>,
        resuming: bool,
    ) -> Turn {
        Turn {
            turn_id: turn_id.to_string(),
            started_at,
            now,
            resuming,
            part_prefix: uuid::Uuid::new_v4().to_string()[..8].to_string(),
            parts: 0,
            open: None,
            calls: HashMap::new(),
            num_calls: 0,
            used: UsageInfo::default(),
            activity: String::new(),
            root: String::new(),
            err: None,
        }
    }

    fn is_root(&self, session_id: &str) -> bool {
        session_id.is_empty() || self.root.is_empty() || session_id == self.root
    }

    /// Go `CallID`: the AHP ID of an agent's current invocation with a
    /// runtime call ID.
    pub fn call_id(&self, agent: &str, runtime_id: &str) -> Option<String> {
        self.calls
            .get(&(agent.to_string(), runtime_id.to_string()))
            .map(|c| c.id.clone())
    }

    /// Go `call`: an agent's current invocation with a runtime call ID, if
    /// it runs.
    fn call(&mut self, agent: &str, runtime_id: &str) -> Option<&mut ToolCallState> {
        self.calls
            .get_mut(&(agent.to_string(), runtime_id.to_string()))
            .filter(|c| c.phase != ToolPhase::Done)
    }

    /// Go `CarryUsage`: starts the turn's usage from what its earlier runs
    /// used.
    pub fn carry_usage(&mut self, usage: UsageInfo) {
        self.used = usage;
    }

    /// Go `Translate`: the chat actions of one event.
    pub fn translate(&mut self, event: &Event) -> Vec<StateAction> {
        match event {
            Event::AgentChoice {
                ctx,
                content,
                session_id,
                ..
            } => {
                if !content.is_empty() && self.is_root(session_id) {
                    self.err = None;
                }
                self.text(
                    PartKind::Markdown,
                    format!("{session_id}/{}", ctx.agent_name),
                    content,
                )
            }
            Event::AgentChoiceReasoning {
                ctx,
                content,
                session_id,
                ..
            } => self.text(
                PartKind::Reasoning,
                format!("{session_id}/{}", ctx.agent_name),
                content,
            ),
            Event::PartialToolCall {
                ctx,
                tool_call,
                tool_definition,
            } => {
                let def = tool_definition.clone().unwrap_or_default();
                let mut actions = self.start_tool(&ctx.agent_name, tool_call, &def);
                let turn_id = self.turn_id.clone();
                if let Some(c) = self.call(&ctx.agent_name, &tool_call.id) {
                    if c.phase == ToolPhase::Streaming && !tool_call.function.arguments.is_empty() {
                        actions.push(StateAction::ChatToolCallDelta(ChatToolCallDeltaAction {
                            r#type: ActionType::ChatToolCallDelta,
                            turn_id,
                            tool_call_id: c.id.clone(),
                            content: Some(tool_call.function.arguments.clone()),
                            ..Default::default()
                        }));
                    }
                }
                actions
            }
            Event::ToolCallOutput {
                ctx,
                tool_call_id,
                output,
                ..
            } => self.tool_output(&ctx.agent_name, tool_call_id, output),
            Event::BudgetExceeded {
                session_id,
                message,
                stop_message,
                ..
            } => {
                // The agent stops here: say why, as the stop message it
                // records does.
                let text = match stop_message {
                    Some(m) if !m.message.content.is_empty() => &m.message.content,
                    _ => message,
                };
                self.text(PartKind::Markdown, format!("{session_id}/budget"), text)
            }
            Event::ToolCallsRetracted { ctx, tool_call_ids } => {
                self.retract(&ctx.agent_name, tool_call_ids)
            }
            Event::ToolCallConfirmation {
                ctx,
                tool_call,
                tool_definition,
                ..
            } => {
                let mut actions = self.start_tool(&ctx.agent_name, tool_call, tool_definition);
                let Some(c) = self.call(&ctx.agent_name, &tool_call.id) else {
                    return actions;
                };
                c.phase = ToolPhase::AwaitingConfirmation;
                let id = c.id.clone();
                actions.extend(self.set_activity(&format!(
                    "Waiting for approval of {}",
                    display_name(tool_definition)
                )));
                actions.push(StateAction::ChatToolCallReady(ChatToolCallReadyAction {
                    r#type: ActionType::ChatToolCallReady,
                    turn_id: self.turn_id.clone(),
                    tool_call_id: id,
                    invocation_message: invocation_message(tool_definition),
                    tool_input: tool_input(tool_call),
                    confirmation_title: Some(StringOrMarkdown::new_plain(format!(
                        "Run {}?",
                        display_name(tool_definition)
                    ))),
                    options: confirmation_options(tool_definition),
                    ..Default::default()
                }));
                actions
            }
            Event::ToolCall {
                ctx,
                tool_call,
                tool_definition,
            } => {
                let mut actions = self.start_tool(&ctx.agent_name, tool_call, tool_definition);
                actions.extend(self.ready(&ctx.agent_name, tool_call, tool_definition));
                actions.extend(
                    self.set_activity(&format!("Running {}", display_name(tool_definition))),
                );
                actions
            }
            Event::ToolCallResponse {
                ctx,
                tool_call_id,
                tool_definition,
                response,
                result,
            } => self.complete_tool(
                &ctx.agent_name,
                tool_call_id,
                tool_definition,
                response,
                result.as_ref(),
            ),
            Event::TokenUsage { usage, .. } => self.usage(usage),
            Event::StreamStarted { session_id, .. } => {
                // The first stream is the root session's; delegated agents'
                // follow.
                if self.root.is_empty() {
                    self.root = session_id.clone();
                }
                Vec::new()
            }
            Event::Error {
                session_id,
                error,
                code,
            } => {
                // A delegated agent's failure fails its tool call, not the
                // turn.
                if self.is_root(session_id) {
                    self.err = Some(TurnError {
                        code: code.clone(),
                        message: error.clone(),
                    });
                }
                Vec::new()
            }
            _ => Vec::new(),
        }
    }

    fn elapsed_ms(&self, since: DateTime<Utc>) -> i64 {
        ((self.now)() - since).num_milliseconds()
    }

    /// Go `Finish`: ends the turn — cancelled, failed with the last error,
    /// or complete.
    pub fn finish(&mut self, cancelled: bool) -> Vec<StateAction> {
        let mut actions = self.close_part();
        actions.extend(self.set_activity(""));
        let duration = self.elapsed_ms(self.started_at);
        let turn_id = self.turn_id.clone();
        if cancelled {
            actions.push(StateAction::ChatTurnCancelled(ChatTurnCancelledAction {
                r#type: ActionType::ChatTurnCancelled,
                turn_id,
                duration,
                ..Default::default()
            }));
        } else if let Some(err) = &self.err {
            let error_type = if err.code.is_empty() {
                "error".to_string()
            } else {
                err.code.clone()
            };
            actions.push(StateAction::ChatError(ChatErrorAction {
                r#type: ActionType::ChatError,
                turn_id,
                duration,
                part: ErrorResponsePart {
                    kind: ResponsePartKind::Error,
                    error: ErrorInfo {
                        error_type,
                        message: err.message.clone(),
                        ..Default::default()
                    },
                    resumable: Some(RESUMABLE_ERRORS.contains(&err.code.as_str())),
                },
                ..Default::default()
            }));
        } else {
            actions.push(StateAction::ChatTurnComplete(ChatTurnCompleteAction {
                r#type: ActionType::ChatTurnComplete,
                turn_id,
                duration,
                ..Default::default()
            }));
        }
        actions
    }

    /// Go `text`: appends streamed content to the open part of its kind and
    /// source, or opens a new part: a tool call or the other kind ends a
    /// part.
    fn text(&mut self, kind: PartKind, source: String, content: &str) -> Vec<StateAction> {
        if content.is_empty() {
            return Vec::new();
        }
        if let Some(open) = &self.open {
            if open.kind == kind && open.source == source {
                let part_id = open.id.clone();
                let turn_id = self.turn_id.clone();
                return vec![if kind == PartKind::Reasoning {
                    StateAction::ChatReasoning(ChatReasoningAction {
                        r#type: ActionType::ChatReasoning,
                        turn_id,
                        part_id,
                        content: content.to_string(),
                        ..Default::default()
                    })
                } else {
                    StateAction::ChatDelta(ChatDeltaAction {
                        r#type: ActionType::ChatDelta,
                        turn_id,
                        part_id,
                        content: content.to_string(),
                        ..Default::default()
                    })
                }];
            }
        }

        let mut actions = self.close_part();
        self.parts += 1;
        let id = format!("{}-{}", self.part_prefix, self.parts);
        let started = (self.now)();
        let part = if kind == PartKind::Reasoning {
            ResponsePart::Reasoning(ReasoningResponsePart {
                kind: ResponsePartKind::Reasoning,
                id: id.clone(),
                content: content.to_string(),
                started_at: Some(wire::timestamp(started)),
                ..Default::default()
            })
        } else {
            ResponsePart::Markdown(MarkdownResponsePart {
                kind: ResponsePartKind::Markdown,
                id: id.clone(),
                content: content.to_string(),
            })
        };
        self.open = Some(OpenPart {
            id,
            kind,
            source,
            started,
        });
        actions.push(StateAction::ChatResponsePart(ChatResponsePartAction {
            r#type: ActionType::ChatResponsePart,
            turn_id: self.turn_id.clone(),
            part,
            ..Default::default()
        }));
        actions
    }

    /// Go `closePart`: ends the open part, publishing a reasoning run's
    /// duration.
    fn close_part(&mut self) -> Vec<StateAction> {
        let Some(open) = self.open.take() else {
            return Vec::new();
        };
        if open.kind != PartKind::Reasoning {
            return Vec::new();
        }
        vec![StateAction::ChatReasoning(ChatReasoningAction {
            r#type: ActionType::ChatReasoning,
            turn_id: self.turn_id.clone(),
            part_id: open.id,
            duration: Some(self.elapsed_ms(open.started)),
            ..Default::default()
        })]
    }

    /// Go `startTool`: starts an invocation, unless one with the call's ID
    /// runs.
    fn start_tool(&mut self, agent: &str, call: &ToolCall, def: &Tool) -> Vec<StateAction> {
        if call.id.is_empty() || self.call(agent, &call.id).is_some() {
            return Vec::new();
        }
        self.num_calls += 1;
        let id = format!("{}-call-{}", self.part_prefix, self.num_calls);
        self.calls.insert(
            (agent.to_string(), call.id.clone()),
            ToolCallState {
                id: id.clone(),
                def: def.clone(),
                phase: ToolPhase::Streaming,
                output: String::new(),
            },
        );
        let contributor = client_tool_owner(def).map(|client| {
            ToolCallContributor::Client(ToolCallClientContributor {
                kind: ToolCallContributorKind::Client,
                client_id: client.to_string(),
            })
        });
        let mut actions = self.close_part();
        actions.push(StateAction::ChatToolCallStart(ChatToolCallStartAction {
            r#type: ActionType::ChatToolCallStart,
            turn_id: self.turn_id.clone(),
            tool_call_id: id,
            tool_name: call.function.name.clone(),
            display_name: display_name(def),
            contributor,
            ..Default::default()
        }));
        actions
    }

    /// Go `ready`: moves a streaming call to running. A call that awaited
    /// confirmation was moved by the client's approval.
    fn ready(&mut self, agent: &str, call: &ToolCall, def: &Tool) -> Vec<StateAction> {
        let turn_id = self.turn_id.clone();
        let Some(c) = self.call(agent, &call.id) else {
            return Vec::new();
        };
        let phase = c.phase;
        c.phase = phase.max(ToolPhase::Running);
        if phase != ToolPhase::Streaming {
            return Vec::new();
        }
        vec![StateAction::ChatToolCallReady(ChatToolCallReadyAction {
            r#type: ActionType::ChatToolCallReady,
            turn_id,
            tool_call_id: c.id.clone(),
            invocation_message: invocation_message(def),
            tool_input: tool_input(call),
            confirmed: Some(ToolCallConfirmationReason::NotNeeded),
            ..Default::default()
        })]
    }

    fn complete_tool(
        &mut self,
        agent: &str,
        tool_call_id: &str,
        def: &Tool,
        response: &str,
        result: Option<&RuntimeToolResult>,
    ) -> Vec<StateAction> {
        let Some(c) = self.call(agent, tool_call_id) else {
            return Vec::new();
        };
        let result = tool_result(def, response, result);
        if c.phase == ToolPhase::Streaming && !result.success {
            // Refused before it ran, by a rule or hook: show it denied.
            // Moving it to running would tell its client to run it.
            c.phase = ToolPhase::Done;
            let (id, call_def) = (c.id.clone(), c.def.clone());
            let message = if response.is_empty() {
                past_tense(def, true)
            } else {
                response.to_string()
            };
            let mut actions =
                self.cancel(&id, &call_def, ToolCallCancellationReason::Denied, &message);
            actions.extend(self.set_activity(""));
            return actions;
        }
        let mut actions = Vec::new();
        if c.phase == ToolPhase::Streaming {
            // Reducers ignore completions of calls that never became ready.
            let call = ToolCall {
                id: tool_call_id.to_string(),
                function: FunctionCall {
                    name: def.name.clone(),
                    ..Default::default()
                },
                ..Default::default()
            };
            actions = self.ready(agent, &call, def);
        }
        let Some(c) = self
            .calls
            .get_mut(&(agent.to_string(), tool_call_id.to_string()))
        else {
            return actions;
        };
        c.phase = ToolPhase::Done;
        let id = c.id.clone();

        // A client's call is complete already, with its own result, unless
        // the host failed it: reducers leave completed calls as they are.
        actions.push(StateAction::ChatToolCallComplete(
            ChatToolCallCompleteAction {
                r#type: ActionType::ChatToolCallComplete,
                turn_id: self.turn_id.clone(),
                tool_call_id: id,
                result,
                ..Default::default()
            },
        ));
        actions.extend(self.set_activity(""));
        actions
    }

    /// Go `cancel`: ends a call that has not run, through pending
    /// confirmation — the only way out of streaming that reducers take
    /// without running it.
    fn cancel(
        &self,
        id: &str,
        def: &Tool,
        reason: ToolCallCancellationReason,
        message: &str,
    ) -> Vec<StateAction> {
        vec![
            StateAction::ChatToolCallReady(ChatToolCallReadyAction {
                r#type: ActionType::ChatToolCallReady,
                turn_id: self.turn_id.clone(),
                tool_call_id: id.to_string(),
                invocation_message: invocation_message(def),
                options: confirmation_options(def),
                ..Default::default()
            }),
            StateAction::ChatToolCallConfirmed(ChatToolCallConfirmedAction {
                r#type: ActionType::ChatToolCallConfirmed,
                turn_id: self.turn_id.clone(),
                tool_call_id: id.to_string(),
                reason: Some(reason),
                reason_message: Some(StringOrMarkdown::new_plain(message)),
                ..Default::default()
            }),
        ]
    }

    /// Go `retract`: ends the streamed calls a retry or fallback discarded,
    /// so calls of the next attempt start afresh.
    fn retract(&mut self, agent: &str, ids: &[String]) -> Vec<StateAction> {
        let mut actions = Vec::new();
        for id in ids {
            let Some(c) = self.call(agent, id) else {
                continue;
            };
            if c.phase != ToolPhase::Streaming {
                continue;
            }
            c.phase = ToolPhase::Done;
            let (call_id, def) = (c.id.clone(), c.def.clone());
            actions.extend(self.cancel(
                &call_id,
                &def,
                ToolCallCancellationReason::Skipped,
                "Discarded by a retry",
            ));
        }
        actions
    }

    /// Go `setActivity`: changes what the chat shows it is doing.
    fn set_activity(&mut self, activity: &str) -> Vec<StateAction> {
        if activity == self.activity {
            return Vec::new();
        }
        self.activity = activity.to_string();
        vec![StateAction::ChatActivityChanged(
            ChatActivityChangedAction {
                r#type: ActionType::ChatActivityChanged,
                activity: (!activity.is_empty()).then(|| activity.to_string()),
            },
        )]
    }

    /// Go `toolOutput`: publishes what a running call printed so far.
    fn tool_output(&mut self, agent: &str, tool_call_id: &str, output: &str) -> Vec<StateAction> {
        let turn_id = self.turn_id.clone();
        let Some(c) = self.call(agent, tool_call_id) else {
            return Vec::new();
        };
        if c.phase != ToolPhase::Running || output.is_empty() {
            return Vec::new();
        }
        // Each change carries the whole output: keep its tail, so a chatty
        // tool does not grow every action and the replay log with it.
        c.output.push_str(output);
        if c.output.len() > MAX_TOOL_OUTPUT {
            // Go slices bytes then drops the invalid leading bytes
            // (ToValidUTF8): the same as cutting at the next char boundary.
            let mut cut = c.output.len() - MAX_TOOL_OUTPUT;
            while !c.output.is_char_boundary(cut) {
                cut += 1;
            }
            c.output.drain(..cut);
        }
        vec![StateAction::ChatToolCallContentChanged(
            ChatToolCallContentChangedAction {
                r#type: ActionType::ChatToolCallContentChanged,
                turn_id,
                tool_call_id: c.id.clone(),
                content: vec![text_content(&c.output)],
                ..Default::default()
            },
        )]
    }

    /// Go `usage`: adds a model response's tokens to the turn's — the
    /// protocol's usage is the whole turn's. Snapshots report no new
    /// response.
    fn usage(&mut self, usage: &ruagent_runtime::runtime::event::Usage) -> Vec<StateAction> {
        let Some(last) = usage.last_message.as_ref() else {
            return Vec::new();
        };
        if usage.snapshot_only {
            return Vec::new();
        }
        let used = &mut self.used;
        used.input_tokens = Some(used.input_tokens.unwrap_or(0) + last.usage.input_tokens);
        used.output_tokens = Some(used.output_tokens.unwrap_or(0) + last.usage.output_tokens);
        used.cache_read_tokens =
            Some(used.cache_read_tokens.unwrap_or(0) + last.usage.cached_input_tokens);
        if !last.model.is_empty() {
            used.model = Some(last.model.clone());
        }
        vec![StateAction::ChatUsage(ChatUsageAction {
            r#type: ActionType::ChatUsage,
            turn_id: self.turn_id.clone(),
            usage: self.used.clone(),
            ..Default::default()
        })]
    }
}

/// Go `toolResult`: the result of a completed call — its text,
/// attachments and structured content.
fn tool_result(def: &Tool, response: &str, r: Option<&RuntimeToolResult>) -> ToolCallResult {
    let fallback;
    let r = match r {
        Some(r) => r,
        None => {
            fallback = RuntimeToolResult {
                output: response.to_string(),
                ..Default::default()
            };
            &fallback
        }
    };
    let mut result = ToolCallResult {
        success: !r.is_error,
        past_tense_message: StringOrMarkdown::new_plain(past_tense(def, r.is_error)),
        ..Default::default()
    };
    if !r.output.is_empty() {
        result.content.push(text_content(&r.output));
    }
    for m in r.images.iter().chain(&r.audios) {
        result.content.push(embedded(&m.mime_type, &m.data));
    }
    for d in &r.documents {
        if !d.data.is_empty() {
            result.content.push(embedded(&d.mime_type, &d.data));
        } else if !d.text.is_empty() {
            let data = base64::engine::general_purpose::STANDARD.encode(d.text.as_bytes());
            result.content.push(embedded(&d.mime_type, &data));
        } else if !d.uri.is_empty() {
            result
                .content
                .push(ToolResultContent::Resource(ToolResultResourceContent {
                    r#type: ToolResultContentType::Resource,
                    uri: d.uri.clone(),
                    content_type: Some(d.mime_type.clone()),
                    ..Default::default()
                }));
        }
    }
    // Go unmarshals into the map and drops the error: anything but an
    // object leaves it empty.
    if let Some(serde_json::Value::Object(obj)) = &r.structured_content {
        result.structured_content = obj.clone().into_iter().collect();
    }
    result
}

fn text_content(text: &str) -> ToolResultContent {
    ToolResultContent::Text(ToolResultTextContent {
        r#type: ToolResultContentType::Text,
        text: text.to_string(),
    })
}

fn embedded(content_type: &str, data: &str) -> ToolResultContent {
    ToolResultContent::EmbeddedResource(ToolResultEmbeddedResourceContent {
        r#type: ToolResultContentType::EmbeddedResource,
        content_type: content_type.to_string(),
        data: data.to_string(),
    })
}

fn display_name(def: &Tool) -> String {
    let name = def.display_name();
    if name.is_empty() {
        def.name.clone()
    } else {
        name
    }
}

fn invocation_message(def: &Tool) -> StringOrMarkdown {
    StringOrMarkdown::new_plain(display_name(def))
}

fn past_tense(def: &Tool, failed: bool) -> String {
    if failed {
        format!("{} failed", display_name(def))
    } else {
        display_name(def)
    }
}

fn tool_input(call: &ToolCall) -> Option<ToolInput> {
    if call.function.arguments.is_empty() {
        return None;
    }
    Some(ToolInput {
        inline: Some(call.function.arguments.clone()),
        ..Default::default()
    })
}

fn confirmation_options(def: &Tool) -> Vec<ConfirmationOption> {
    vec![
        ConfirmationOption {
            id: OPTION_APPROVE.into(),
            label: "Allow".into(),
            kind: ConfirmationOptionKind::Approve,
            ..Default::default()
        },
        ConfirmationOption {
            id: OPTION_APPROVE_ALWAYS.into(),
            label: format!("Always allow {}", display_name(def)),
            kind: ConfirmationOptionKind::Approve,
            ..Default::default()
        },
        ConfirmationOption {
            id: OPTION_DENY.into(),
            label: "Deny".into(),
            kind: ConfirmationOptionKind::Deny,
            ..Default::default()
        },
    ]
}

/// Go `Resume`: the runtime's answer to a user's tool call confirmation.
pub fn resume(a: &ChatToolCallConfirmedAction, tool_name: &str) -> ResumeRequest {
    if !a.approved {
        let reason = a
            .reason_message
            .as_ref()
            .map(|m| m.as_text().to_string())
            .unwrap_or_default();
        return ResumeRequest::reject(reason);
    }
    if a.selected_option_id.as_deref() == Some(OPTION_APPROVE_ALWAYS) {
        return ResumeRequest::approve_tool(tool_name);
    }
    ResumeRequest::approve()
}
