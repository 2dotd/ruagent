//! Port of docker-agent `pkg/runtime/streaming.go` (`handleStream`),
//! `xml_tool_calls.go` and the tool-name sanitiser from `loop.go`.
//!
//! Deviations (core has no such delta fields yet): media deltas, media-file
//! markers, OpenAIResponse/ThoughtSignature, server fallbacks,
//! usage attempts and answer-draft checkpointing are not handled. The Go
//! reader goroutine + `recvCh` becomes a direct `select!` on `stream.next()`;
//! `cancelStream` is unnecessary because dropping the stream cancels it.

use std::collections::{HashMap, HashSet};
use std::sync::OnceLock;
use std::time::Duration;

use futures::StreamExt;
use regex::Regex;
use ruagent_core::chat::{FinishReason, ProviderState, Usage};
use ruagent_core::provider::MessageStream;
use ruagent_core::tools::{FunctionCall, Tool, ToolCall};
use ruagent_core::{Context, Error, Result};

use super::event::{Event, EventSink};
use crate::session::SharedSession;

/// Go `errStreamIdle`; found in the error chain via downcast.
#[derive(Debug, thiserror::Error)]
#[error("model stream stalled: no data received from upstream")]
pub struct StreamIdleError;

pub fn is_stream_idle_error(err: &Error) -> bool {
    matches!(err, Error::Other(e) if e.chain().any(|c| c.downcast_ref::<StreamIdleError>().is_some()))
}

/// Go `streamResult`.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct StreamResult {
    pub message_id: String,
    pub calls: Vec<ToolCall>,
    pub content: String,
    pub reasoning_content: String,
    pub thinking_signature: String,
    pub response_started: bool,
    /// True only when there are no tool calls to execute.
    pub stopped: bool,
    pub finish_reason: Option<FinishReason>,
    pub usage: Option<Usage>,
    /// The provider's raw response, when it sent one on a chunk.
    pub provider_state: Option<ProviderState>,
}

fn valid_tool_name_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"^[a-zA-Z0-9_-]{1,64}$").unwrap())
}

/// Go `sanitizeToolCallName`: keep the leading `[a-zA-Z0-9_-]+` run, cap 64.
pub fn sanitize_tool_call_name(name: &str) -> String {
    let end = name
        .find(|c: char| !(c.is_ascii_alphanumeric() || c == '_' || c == '-'))
        .unwrap_or(name.len());
    let name = &name[..end.min(64)];
    if name.is_empty() {
        "unknown_tool".into()
    } else {
        name.into()
    }
}

/// Go `canonicalToolName`.
pub fn canonical_tool_name(name: &str) -> String {
    if valid_tool_name_re().is_match(name) {
        name.into()
    } else {
        sanitize_tool_call_name(name)
    }
}

fn xml_tool_call_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"(?s)<tool_call>\s*(.*?)\s*</tool_call>").unwrap())
}

/// Go `extractXMLToolCalls`: fallback for models that emit tool calls as text.
pub fn extract_xml_tool_calls(content: &str) -> Option<(Vec<ToolCall>, String)> {
    #[derive(serde::Deserialize)]
    struct Payload {
        #[serde(default)]
        name: String,
        #[serde(default)]
        arguments: Option<Box<serde_json::value::RawValue>>,
    }
    let re = xml_tool_call_re();
    let first = re.find(content)?;
    let text_before = content[..first.start()].trim_end_matches('\n').to_string();
    let mut calls = Vec::new();
    for (i, cap) in re.captures_iter(content).enumerate() {
        let Ok(p) = serde_json::from_str::<Payload>(&cap[1]) else {
            continue;
        };
        if p.name.is_empty() {
            continue;
        }
        let args = match p.arguments.as_deref().map(|r| r.get()) {
            None | Some("null") => "{}".to_string(),
            Some(a) => a.to_string(),
        };
        calls.push(ToolCall {
            id: format!("call_{i}"),
            kind: "function".into(),
            function: FunctionCall {
                name: p.name,
                arguments: args,
            },
            ..Default::default()
        });
    }
    (!calls.is_empty()).then_some((calls, text_before))
}

fn wrap_recv_error(e: Error) -> Error {
    match e {
        Error::Cancelled => Error::Cancelled,
        Error::Other(a) => {
            let msg = format!("error receiving from stream: {a}");
            Error::Other(a.context(msg))
        }
        other => Error::Provider(format!("error receiving from stream: {other}")),
    }
}

struct State<'a> {
    agent: &'a str,
    session_id: String,
    message_id: String,
    sink: &'a EventSink,
    tool_defs: HashMap<&'a str, &'a Tool>,
    calls: Vec<ToolCall>,
    index: HashMap<String, usize>,
    emitted: HashSet<String>,
    content: String,
    reasoning: String,
    thinking_signature: String,
    usage: Option<Usage>,
    provider_state: Option<ProviderState>,
    xml_gate: bool,
    response_started: bool,
}

/// Go `toolCallIDs`.
fn tool_call_ids(calls: &[ToolCall]) -> Vec<String> {
    calls.iter().map(|c| c.id.clone()).collect()
}

impl State<'_> {
    fn retract_streamed(&self) {
        let ids: Vec<_> = self
            .calls
            .iter()
            .filter(|c| self.emitted.contains(&c.id))
            .map(|c| c.id.clone())
            .collect();
        if !ids.is_empty() {
            self.sink.emit(Event::tool_calls_retracted(ids, self.agent));
        }
    }

    fn append_content(&mut self, mut c: &str) {
        if c.is_empty() {
            return;
        }
        self.content.push_str(c);
        if self.xml_gate {
            return;
        }
        // Hide raw XML tool-call markup from the live view.
        if let Some(i) = c.find("<tool_call>") {
            self.xml_gate = true;
            c = &c[..i];
        }
        if !c.is_empty() {
            self.sink.emit(Event::agent_choice(
                self.agent,
                &self.session_id,
                c,
                &self.message_id,
            ));
        }
    }

    fn merge_tool_call(&mut self, delta: &ToolCall) {
        let idx = *self.index.entry(delta.id.clone()).or_insert_with(|| {
            self.calls.push(ToolCall {
                id: delta.id.clone(),
                kind: delta.kind.clone(),
                ..Default::default()
            });
            self.calls.len() - 1
        });
        let tc = &mut self.calls[idx];
        let learning_name = !delta.function.name.is_empty() && tc.function.name.is_empty();
        if !delta.kind.is_empty() {
            tc.kind = delta.kind.clone();
        }
        if !delta.provider_id.is_empty() {
            tc.provider_id = delta.provider_id.clone();
        }
        if !delta.function.name.is_empty() {
            tc.function.name = delta.function.name.clone();
        }
        tc.function.arguments.push_str(&delta.function.arguments);

        let args_delta = !delta.function.arguments.is_empty();
        if tc.function.name.is_empty() || !(learning_name || args_delta) {
            return;
        }
        let first = !self.emitted.contains(&delta.id);
        if !first && !args_delta {
            return;
        }
        let name = canonical_tool_name(&tc.function.name);
        let def = if first {
            self.tool_defs
                .get(name.as_str())
                .map(|t| (*t).clone())
                .unwrap_or_default()
        } else {
            Tool::default()
        };
        let partial = ToolCall {
            id: tc.id.clone(),
            kind: tc.kind.clone(),
            function: FunctionCall {
                name,
                arguments: delta.function.arguments.clone(),
            },
            ..Default::default()
        };
        self.sink
            .emit(Event::partial_tool_call(partial, def, self.agent));
        self.emitted.insert(delta.id.clone());
    }

    fn apply_xml_fallback(&mut self) {
        if !self.calls.is_empty() {
            return;
        }
        let Some((calls, before)) = extract_xml_tool_calls(&self.content) else {
            return;
        };
        tracing::debug!(
            agent = self.agent,
            tool_calls = calls.len(),
            "XML tool call fallback triggered"
        );
        self.content = before;
        self.calls = calls;
        // The raw response has no tool_use blocks for these calls; never replay it.
        self.provider_state = None;
        for tc in &mut self.calls {
            tc.function.name = canonical_tool_name(&tc.function.name);
            let def = self
                .tool_defs
                .get(tc.function.name.as_str())
                .map(|t| (*t).clone())
                .unwrap_or_default();
            self.sink
                .emit(Event::partial_tool_call(tc.clone(), def, self.agent));
        }
    }

    fn result(self, finish_reason: FinishReason) -> StreamResult {
        StreamResult {
            message_id: self.message_id,
            stopped: self.calls.is_empty(),
            calls: self.calls,
            content: self.content,
            reasoning_content: self.reasoning,
            thinking_signature: self.thinking_signature,
            response_started: self.response_started,
            finish_reason: Some(finish_reason),
            usage: self.usage,
            provider_state: self.provider_state,
        }
    }

    fn failed(&self) -> StreamResult {
        StreamResult {
            message_id: self.message_id.clone(),
            stopped: true,
            response_started: self.response_started,
            ..Default::default()
        }
    }
}

fn record_usage(sess: &SharedSession, usage: &Option<Usage>) {
    if let Some(u) = usage {
        sess.write().unwrap().set_usage(
            u.input_tokens + u.cached_input_tokens + u.cache_write_tokens,
            u.output_tokens,
        );
    }
}

/// Go `handleStream`. `idle_timeout: None` disables the stall watchdog.
/// On error the returned result is still meaningful (`stopped`, `response_started`).
pub async fn handle_stream(
    ctx: &Context,
    mut stream: MessageStream,
    agent_name: &str,
    agent_tools: &[Tool],
    sess: &SharedSession,
    sink: &EventSink,
    idle_timeout: Option<Duration>,
) -> (StreamResult, Result<()>) {
    let session_id = sess.read().unwrap().id.clone();
    let mut st = State {
        agent: agent_name,
        session_id,
        message_id: uuid::Uuid::new_v4().to_string(),
        sink,
        tool_defs: agent_tools.iter().map(|t| (t.name.as_str(), t)).collect(),
        calls: Vec::new(),
        index: HashMap::new(),
        emitted: HashSet::new(),
        content: String::new(),
        reasoning: String::new(),
        thinking_signature: String::new(),
        usage: None,
        provider_state: None,
        xml_gate: false,
        response_started: false,
    };
    let mut provider_finish: Option<FinishReason> = None;

    loop {
        let next = async {
            match idle_timeout {
                Some(d) => tokio::time::timeout(d, stream.next()).await.map_err(|_| d),
                None => Ok(stream.next().await),
            }
        };
        let item = tokio::select! {
            biased;
            _ = ctx.cancelled() => return (st.failed(), Err(Error::Cancelled)),
            r = next => r,
        };
        let resp = match item {
            Err(d) => {
                tracing::warn!(agent = agent_name, idle_timeout = ?d, "model stream stalled: no data received within idle timeout");
                st.retract_streamed();
                let err = anyhow::Error::new(StreamIdleError).context(format!(
                    "model stream stalled after {d:?} with no data: {StreamIdleError}"
                ));
                return (st.failed(), Err(Error::Other(err)));
            }
            Ok(None) => break,
            Ok(Some(Err(e))) => {
                st.retract_streamed();
                return (st.failed(), Err(wrap_recv_error(e)));
            }
            Ok(Some(Ok(r))) => r,
        };

        if resp.usage.is_some() {
            st.usage = resp.usage.clone();
        }
        let Some(choice) = resp.choices.into_iter().next() else {
            continue;
        };
        let delta = choice.delta;
        let finish = choice.finish_reason;

        if delta.provider_state.is_some() {
            st.provider_state = delta.provider_state.clone();
        }
        if !delta.tool_calls.is_empty() {
            st.response_started = true;
            for d in &delta.tool_calls {
                st.merge_tool_call(d);
            }
            if finish.is_none() {
                continue;
            }
        }
        if !delta.reasoning_content.is_empty() {
            st.response_started = true;
            sink.emit(Event::agent_choice_reasoning(
                agent_name,
                &st.session_id,
                &delta.reasoning_content,
                &st.message_id,
            ));
            st.reasoning.push_str(&delta.reasoning_content);
        }
        if !delta.thinking_signature.is_empty() {
            st.response_started = true;
            st.thinking_signature = delta.thinking_signature.clone();
        }
        if !delta.content.is_empty() {
            st.response_started = true;
            st.append_content(&delta.content);
        }

        match finish {
            Some(reason @ (FinishReason::Stop | FinishReason::Length | FinishReason::Refusal)) => {
                record_usage(sess, &st.usage);
                let mut reason = reason;
                if reason == FinishReason::Stop {
                    st.apply_xml_fallback();
                    if !st.calls.is_empty() {
                        reason = FinishReason::ToolCalls;
                    }
                } else if !st.calls.is_empty() {
                    // Refused or truncated turns must never execute their calls.
                    tracing::warn!(agent = agent_name, finish_reason = ?reason, tool_calls = st.calls.len(), "dropping tool calls from refused or truncated turn");
                    sink.emit(Event::tool_calls_retracted(
                        tool_call_ids(&st.calls),
                        agent_name,
                    ));
                    st.calls.clear();
                    // The raw response holds those tool_use blocks too.
                    st.provider_state = None;
                    st.thinking_signature.clear();
                }
                if reason == FinishReason::Refusal {
                    // A length turn keeps its state unless calls were retracted; a refusal never does.
                    st.provider_state = None;
                }
                return (st.result(reason), Ok(()));
            }
            Some(r) => provider_finish = Some(r),
            None => {}
        }
    }

    record_usage(sess, &st.usage);
    st.apply_xml_fallback();
    let has_calls = !st.calls.is_empty();
    let mut reason = provider_finish.unwrap_or(if has_calls {
        FinishReason::ToolCalls
    } else if !st.content.is_empty() {
        FinishReason::Stop
    } else {
        FinishReason::Null
    });
    match reason {
        FinishReason::ToolCalls if !has_calls => reason = FinishReason::Null,
        FinishReason::Stop if has_calls => reason = FinishReason::ToolCalls,
        _ => {}
    }
    (st.result(reason), Ok(()))
}

#[cfg(test)]
mod tests;
