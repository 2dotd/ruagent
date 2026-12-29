//! Shared server-test support ported from `pkg/agui/helpers_test.go`.
//!
//! This leaf stays unregistered until `agui/server.rs` lands. Everything here
//! is independent of the server itself: scripted model streams, request/event
//! wire helpers, SSE decoding and stable transcript rendering.

#![allow(dead_code)]

use std::collections::{BTreeMap, VecDeque};
use std::io::BufRead;
use std::ops::{Deref, DerefMut};
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use futures::{stream, StreamExt};
use ruagent_config::latest::CapabilitiesConfig;
use ruagent_core::chat::{
    FinishReason, Message, MessageDelta, MessageRole, MessageStreamChoice, MessageStreamResponse,
    Usage,
};
use ruagent_core::provider::{MessageStream, ModelId, Provider};
use ruagent_core::tools::{FunctionCall, Tool, ToolCall};
use ruagent_core::{Context, Error, Result};
use ruagent_runtime::agent::Agent;
use ruagent_runtime::team::Team;
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};

pub(super) const TEST_WORKSPACE_ROOT: &str = "/srv/agui-workspace";
const MAX_SSE_LINE_BYTES: usize = 1 << 20;

/// Go `mockStream`: a fixed sequence followed by EOF or one terminal error.
#[derive(Debug)]
pub(super) struct MockStream {
    responses: VecDeque<MessageStreamResponse>,
    error: Option<String>,
}

impl MockStream {
    pub(super) fn new(responses: Vec<MessageStreamResponse>, error: Option<String>) -> Self {
        Self {
            responses: responses.into(),
            error,
        }
    }

    pub(super) fn into_stream(self) -> MessageStream {
        let responses = stream::iter(
            self.responses
                .into_iter()
                .map(Ok::<MessageStreamResponse, Error>),
        );
        match self.error {
            Some(message) => responses
                .chain(stream::once(async move { Err(Error::Provider(message)) }))
                .boxed(),
            None => responses.boxed(),
        }
    }
}

/// Go `scriptedProvider`: one scripted stream per model call, with every
/// request and offered tool catalog retained for assertions.
pub(super) struct ScriptedProvider {
    streams: Mutex<VecDeque<Vec<MessageStreamResponse>>>,
    error: Mutex<Option<String>>,
    pub(super) calls: Mutex<Vec<Vec<Message>>>,
    pub(super) offered: Mutex<Vec<Vec<String>>>,
    cuts: Mutex<BTreeMap<usize, String>>,
    served: Mutex<usize>,
    capabilities: Mutex<Option<CapabilitiesConfig>>,
}

pub(super) fn script(
    streams: impl IntoIterator<Item = Vec<MessageStreamResponse>>,
) -> Arc<ScriptedProvider> {
    Arc::new(ScriptedProvider {
        streams: Mutex::new(streams.into_iter().collect()),
        error: Mutex::new(None),
        calls: Mutex::new(Vec::new()),
        offered: Mutex::new(Vec::new()),
        cuts: Mutex::new(BTreeMap::new()),
        served: Mutex::new(0),
        capabilities: Mutex::new(None),
    })
}

impl ScriptedProvider {
    /// Mirrors assigning Go's provider-level `err` field.
    pub(super) fn set_error(&self, error: impl Into<String>) {
        *self.error.lock().expect("scripted provider error lock") = Some(error.into());
    }

    pub(super) fn clear_error(&self) {
        *self.error.lock().expect("scripted provider error lock") = None;
    }

    /// Mirrors Go's `cuts[n]`: end the zero-based n-th served stream in error.
    pub(super) fn cut(&self, stream_index: usize, error: impl Into<String>) {
        self.cuts
            .lock()
            .expect("scripted provider cuts lock")
            .insert(stream_index, error.into());
    }

    /// Retained until the Provider contract grows Go's `BaseConfig` surface.
    pub(super) fn set_capabilities(&self, capabilities: CapabilitiesConfig) {
        *self
            .capabilities
            .lock()
            .expect("scripted provider capabilities lock") = Some(capabilities);
    }

    pub(super) fn capabilities(&self) -> Option<CapabilitiesConfig> {
        self.capabilities
            .lock()
            .expect("scripted provider capabilities lock")
            .clone()
    }

    /// Go `conversation`: user and assistant messages of model call `n`.
    pub(super) fn conversation(&self, n: usize) -> Vec<String> {
        self.calls.lock().expect("scripted provider calls lock")[n]
            .iter()
            .filter_map(|message| match message.role {
                MessageRole::User => Some(format!("user: {}", message.content)),
                MessageRole::Assistant => Some(format!("assistant: {}", message.content)),
                MessageRole::System | MessageRole::Tool => None,
            })
            .collect()
    }

    pub(super) fn call_count(&self) -> usize {
        self.calls
            .lock()
            .expect("scripted provider calls lock")
            .len()
    }
}

#[async_trait]
impl Provider for ScriptedProvider {
    fn id(&self) -> ModelId {
        ModelId::new("test", "mock-model")
    }

    async fn create_chat_completion_stream(
        &self,
        _ctx: &Context,
        messages: &[Message],
        offered: &[Tool],
    ) -> Result<MessageStream> {
        self.calls
            .lock()
            .expect("scripted provider calls lock")
            .push(messages.to_vec());
        self.offered
            .lock()
            .expect("scripted provider offered lock")
            .push(offered.iter().map(|tool| tool.name.clone()).collect());

        if let Some(message) = self
            .error
            .lock()
            .expect("scripted provider error lock")
            .clone()
        {
            return Err(Error::Provider(message));
        }

        let responses = self
            .streams
            .lock()
            .expect("scripted provider streams lock")
            .pop_front()
            .unwrap_or_else(stop);
        let mut served = self.served.lock().expect("scripted provider served lock");
        let stream_index = *served;
        *served += 1;
        let cut = self
            .cuts
            .lock()
            .expect("scripted provider cuts lock")
            .get(&stream_index)
            .cloned();
        Ok(MockStream::new(responses, cut).into_stream())
    }
}

pub(super) fn delta(delta: MessageDelta) -> MessageStreamResponse {
    MessageStreamResponse {
        choices: vec![MessageStreamChoice {
            index: 0,
            delta,
            finish_reason: None,
        }],
        ..Default::default()
    }
}

pub(super) fn stop() -> Vec<MessageStreamResponse> {
    vec![MessageStreamResponse {
        choices: vec![MessageStreamChoice {
            index: 0,
            delta: MessageDelta::default(),
            finish_reason: Some(FinishReason::Stop),
        }],
        usage: Some(Usage {
            input_tokens: 3,
            output_tokens: 7,
            ..Default::default()
        }),
        ..Default::default()
    }]
}

/// Go `text`: assistant content chunks followed by the standard stop chunk.
pub(super) fn text(
    chunks: impl IntoIterator<Item = impl Into<String>>,
) -> Vec<MessageStreamResponse> {
    let mut out: Vec<_> = chunks
        .into_iter()
        .map(|chunk| {
            delta(MessageDelta {
                content: chunk.into(),
                ..Default::default()
            })
        })
        .collect();
    out.extend(stop());
    out
}

/// Go `toolCall`: streams call `call-1`, with arguments split across deltas.
pub(super) fn tool_call(
    name: impl Into<String>,
    argument_chunks: impl IntoIterator<Item = impl Into<String>>,
) -> Vec<MessageStreamResponse> {
    const ID: &str = "call-1";
    let mut out = vec![delta(MessageDelta {
        tool_calls: vec![ToolCall {
            id: ID.into(),
            kind: "function".into(),
            function: FunctionCall {
                name: name.into(),
                arguments: String::new(),
            },
            ..Default::default()
        }],
        ..Default::default()
    })];
    out.extend(argument_chunks.into_iter().map(|arguments| {
        delta(MessageDelta {
            tool_calls: vec![ToolCall {
                id: ID.into(),
                function: FunctionCall {
                    arguments: arguments.into(),
                    ..Default::default()
                },
                ..Default::default()
            }],
            ..Default::default()
        })
    }));
    out.push(MessageStreamResponse {
        choices: vec![MessageStreamChoice {
            index: 0,
            delta: MessageDelta::default(),
            finish_reason: Some(FinishReason::ToolCalls),
        }],
        ..Default::default()
    });
    out
}

pub(super) fn single_agent_team(provider: Arc<ScriptedProvider>) -> Team {
    let root = Agent::builder("root", "You are a test agent")
        .with_model(provider)
        .build();
    Team::new(vec![root])
}

/// Go `userInput`: a complete AG-UI request whose history is `id:text` pairs.
pub(super) fn user_input(thread_id: &str, run_id: &str, messages: &[&str]) -> String {
    let history: Vec<Value> = messages
        .iter()
        .map(|message| {
            let (id, content) = message.split_once(':').unwrap_or((message, ""));
            json!({"id": id, "role": "user", "content": content})
        })
        .collect();
    serde_json::to_string(&json!({
        "threadId": thread_id,
        "runId": run_id,
        "state": {},
        "messages": history,
        "tools": [],
        "context": [],
        "forwardedProps": {},
    }))
    .expect("test input serializes")
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(transparent)]
pub(super) struct WireEvent(Map<String, Value>);

impl WireEvent {
    pub(super) fn kind(&self) -> String {
        go_sprint(self.get("type").unwrap_or(&Value::Null))
    }
}

impl Deref for WireEvent {
    type Target = Map<String, Value>;

    fn deref(&self) -> &Self::Target {
        &self.0
    }
}

impl DerefMut for WireEvent {
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut self.0
    }
}

/// Go `pendingToolCalls`: calls started but unanswered once a run succeeds.
pub(super) fn pending_tool_calls(events: &[WireEvent]) -> Vec<String> {
    let mut started = Vec::new();
    let mut answered = BTreeMap::new();
    for event in events {
        let id = go_sprint(event.get("toolCallId").unwrap_or(&Value::Null));
        match event.kind().as_str() {
            "TOOL_CALL_START" => started.push(id),
            "TOOL_CALL_RESULT" => {
                answered.insert(id, true);
            }
            _ => {}
        }
    }
    started
        .into_iter()
        .filter(|id| !answered.contains_key(id))
        .collect()
}

/// Go `readEvents`: decodes `data: ` SSE frames and rejects other content.
pub(super) fn read_events<R: BufRead>(
    mut reader: R,
    mut on_event: Option<&mut dyn FnMut(&WireEvent)>,
) -> std::result::Result<Vec<WireEvent>, String> {
    let mut events = Vec::new();
    let mut raw = Vec::new();
    loop {
        raw.clear();
        let read = reader
            .read_until(b'\n', &mut raw)
            .map_err(|error| error.to_string())?;
        if read == 0 {
            break;
        }
        if raw.len() > MAX_SSE_LINE_BYTES {
            return Err("SSE line exceeds 1048576 bytes".into());
        }
        while matches!(raw.last(), Some(b'\n' | b'\r')) {
            raw.pop();
        }
        if let Some(data) = raw.strip_prefix(b"data: ") {
            let event: WireEvent =
                serde_json::from_slice(data).map_err(|error| error.to_string())?;
            if let Some(callback) = on_event.as_mut() {
                callback(&event);
            }
            events.push(event);
            continue;
        }
        if !raw.is_empty() && !raw.starts_with(b"id: ") {
            return Err(format!(
                "unexpected SSE line {:?}",
                String::from_utf8_lossy(&raw)
            ));
        }
    }
    Ok(events)
}

/// Go `render`: stable comparable event lines with generated IDs aliased.
pub(super) fn render(events: &[WireEvent]) -> Vec<String> {
    let mut aliases = BTreeMap::<String, String>::new();
    let mut out = Vec::new();
    for event in events {
        let kind = event.kind();
        if kind == "CUSTOM" {
            continue;
        }
        let mut keys: Vec<_> = event
            .keys()
            .filter(|key| {
                !matches!(
                    key.as_str(),
                    "type" | "timestamp" | "protocolVersion" | "usage"
                )
            })
            .cloned()
            .collect();
        keys.sort();
        let mut line = kind;
        for key in keys {
            let mut value = go_sprint(event.get(&key).expect("event key came from the map"));
            if key == "messageId" {
                value = alias_message_id(&mut aliases, &value);
            }
            line.push(' ');
            line.push_str(&key);
            line.push('=');
            line.push_str(&value);
        }
        out.push(line);
    }
    out
}

fn alias_message_id(aliases: &mut BTreeMap<String, String>, id: &str) -> String {
    if id.ends_with("-result") {
        return id.to_string();
    }
    let (base, suffix) = id
        .strip_suffix("-reasoning")
        .map_or((id, ""), |base| (base, "-reasoning"));
    let next = aliases.len() + 1;
    let alias = aliases
        .entry(base.to_string())
        .or_insert_with(|| format!("m{next}"));
    format!("{alias}{suffix}")
}

/// Values decoded by Go's `encoding/json` and printed with `fmt.Sprint`.
fn go_sprint(value: &Value) -> String {
    match value {
        Value::Null => "<nil>".into(),
        Value::Bool(value) => value.to_string(),
        Value::Number(value) => value.to_string(),
        Value::String(value) => value.clone(),
        Value::Array(values) => format!(
            "[{}]",
            values.iter().map(go_sprint).collect::<Vec<_>>().join(" ")
        ),
        Value::Object(values) => {
            let mut entries: Vec<_> = values.iter().collect();
            entries.sort_by(|(left, _), (right, _)| left.cmp(right));
            format!(
                "map[{}]",
                entries
                    .into_iter()
                    .map(|(key, value)| format!("{key}:{}", go_sprint(value)))
                    .collect::<Vec<_>>()
                    .join(" ")
            )
        }
    }
}
