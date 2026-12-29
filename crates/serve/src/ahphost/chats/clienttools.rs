//! Port of `pkg/ahphost/chats/clienttools.go`.

use std::{
    collections::{HashMap, HashSet},
    sync::{Arc, Mutex},
};

use async_trait::async_trait;
use base64::Engine;
use ruagent_core::tools::{
    DocumentContent, MediaContent, Tool, ToolAnnotations, ToolCall, ToolCallResult, ToolHandler,
    ToolRuntime,
};
use ruagent_core::Context;
use tokio::sync::{mpsc, Mutex as TokioMutex};

use super::state::lock;
use crate::ahphost::translate;
use crate::ahphost::types::{
    ChatState, ChatToolCallConfirmedAction, ResponsePart, SessionActiveClient, ToolCallContributor,
    ToolCallResult as AhpToolCallResult, ToolCallRunningState, ToolCallState, ToolResultContent,
};

/// Go `clientCalls`: hands results that clients send to the tool calls
/// waiting for them. Either may come first.
#[derive(Default)]
pub(crate) struct ClientCalls {
    mu: Mutex<ClientCallsInner>,
}

#[derive(Default)]
struct ClientCallsInner {
    calls: HashMap<String, Arc<ClientCall>>,
    /// active are the clients of the session; a call of any other fails.
    active: HashSet<String>,
}

/// Go `clientCall`: a buffered result slot of one.
struct ClientCall {
    /// client runs the call; empty until the call waits.
    client: Mutex<String>,
    tx: mpsc::Sender<ToolCallResult>,
    rx: TokioMutex<mpsc::Receiver<ToolCallResult>>,
}

/// Go `declinedResult`: the result of a call its client declined to run.
pub(crate) fn declined_result(a: &ChatToolCallConfirmedAction) -> ToolCallResult {
    let reason = a
        .reason_message
        .as_ref()
        .map(|m| m.as_text().to_string())
        .filter(|t| !t.is_empty())
        .unwrap_or_else(|| "the client declined to run this tool".to_string());
    ToolCallResult {
        output: reason,
        is_error: true,
        ..ToolCallResult::default()
    }
}

fn client_left() -> ToolCallResult {
    ToolCallResult {
        output: "the client that runs this tool left the session".to_string(),
        is_error: true,
        ..ToolCallResult::default()
    }
}

impl ClientCallsInner {
    /// Go `callLocked`: the call with id, creating it.
    fn call(&mut self, id: &str) -> Arc<ClientCall> {
        self.calls
            .entry(id.to_string())
            .or_insert_with(|| {
                let (tx, rx) = mpsc::channel(1);
                Arc::new(ClientCall {
                    client: Mutex::new(String::new()),
                    tx,
                    rx: TokioMutex::new(rx),
                })
            })
            .clone()
    }
}

impl ClientCalls {
    pub(crate) fn deliver(&self, id: &str, result: ToolCallResult) {
        let _ = lock(&self.mu).call(id).tx.try_send(result);
    }

    /// Go `setActive`: sets the session's clients, and fails the waiting
    /// calls of those that left — they will not complete them.
    pub(crate) fn set_active(&self, clients: &[SessionActiveClient]) {
        let mut inner = lock(&self.mu);
        inner.active = clients.iter().map(|c| c.client_id.clone()).collect();
        for call in inner.calls.values() {
            let client = lock(&call.client).clone();
            if client.is_empty() || inner.active.contains(&client) {
                continue;
            }
            let _ = call.tx.try_send(client_left());
        }
    }

    fn forget(&self, id: &str) {
        lock(&self.mu).calls.remove(id);
    }

    /// Go `await`: waits for the result of a call that client runs.
    pub(crate) async fn wait(
        &self,
        ctx: &Context,
        id: &str,
        client: &str,
    ) -> ruagent_core::Result<ToolCallResult> {
        let result = self.wait_inner(ctx, id, client).await;
        self.forget(id);
        result
    }

    async fn wait_inner(
        &self,
        ctx: &Context,
        id: &str,
        client: &str,
    ) -> ruagent_core::Result<ToolCallResult> {
        let (call, active) = {
            let mut inner = lock(&self.mu);
            let call = inner.call(id);
            let active = inner.active.contains(client);
            if active {
                *lock(&call.client) = client.to_string();
            }
            (call, active)
        };
        if !active {
            // The client may have completed the call before it left.
            let mut rx = call.rx.lock().await;
            return Ok(rx.try_recv().unwrap_or_else(|_| client_left()));
        }
        let mut rx = call.rx.lock().await;
        tokio::select! {
            result = rx.recv() => Ok(result.unwrap_or_else(client_left)),
            _ = ctx.cancelled() => Err(ruagent_core::Error::Cancelled),
        }
    }
}

/// The handler of a client tool: its calls wait for the client's result.
struct ClientToolHandler {
    calls: Arc<ClientCalls>,
    client_id: String,
}

#[async_trait]
impl ToolHandler for ClientToolHandler {
    async fn call(
        &self,
        ctx: &Context,
        call: &ToolCall,
        _rt: &dyn ToolRuntime,
    ) -> ruagent_core::Result<ToolCallResult> {
        self.calls.wait(ctx, &call.id, &self.client_id).await
    }
}

/// Go `clientToolList`: turns the tools a session's active clients declare
/// into client tools of the agent, whose calls wait for the clients'
/// results. A name the agent or an earlier client has keeps its first tool.
pub(crate) fn client_tool_list(
    clients: &[SessionActiveClient],
    calls: &Arc<ClientCalls>,
) -> Vec<Tool> {
    let mut list = Vec::new();
    let mut taken = HashSet::new();
    for client in clients {
        for def in &client.tools {
            if !taken.insert(def.name.clone()) {
                continue;
            }
            let mut t = Tool {
                name: def.name.clone(),
                category: translate::client_tool_category(&client.client_id),
                handler: Some(Arc::new(ClientToolHandler {
                    calls: calls.clone(),
                    client_id: client.client_id.clone(),
                })),
                ..Tool::default()
            };
            if let Some(d) = &def.description {
                t.description = d.clone();
            }
            if let Some(schema) = &def.input_schema {
                t.parameters = schema.clone();
            }
            if t.parameters.is_null() {
                t.parameters = serde_json::json!({"type": "object", "properties": {}});
            }
            if let Some(annotations) = &def.annotations {
                if let Ok(raw) = serde_json::to_value(annotations) {
                    if let Ok(a) = serde_json::from_value::<ToolAnnotations>(raw) {
                        t.annotations = a;
                    }
                }
            }
            list.push(t);
        }
    }
    list
}

/// Go `toolResult`: turns a client's result into the agent's. Its content
/// maps as the MCP client maps the content of MCP results, which it
/// mirrors.
pub(crate) fn tool_result(r: &AhpToolCallResult) -> ToolCallResult {
    let mut result = ToolCallResult {
        is_error: !r.success,
        ..ToolCallResult::default()
    };
    let mut texts = Vec::new();
    for c in &r.content {
        match c {
            ToolResultContent::Text(v) => texts.push(v.text.clone()),
            ToolResultContent::Resource(v) => texts.push(v.uri.clone()),
            ToolResultContent::EmbeddedResource(v) => {
                let ct = v.content_type.as_str();
                if ct.starts_with("image/") || ct == "application/pdf" {
                    result.documents.push(DocumentContent {
                        name: resource_name(ct),
                        mime_type: ct.to_string(),
                        data: v.data.clone(),
                        ..DocumentContent::default()
                    });
                } else if ct.starts_with("text/") {
                    let Ok(text) = base64::engine::general_purpose::STANDARD.decode(&v.data) else {
                        continue;
                    };
                    result.documents.push(DocumentContent {
                        name: resource_name(ct),
                        mime_type: ct.to_string(),
                        text: String::from_utf8_lossy(&text).into_owned(),
                        ..DocumentContent::default()
                    });
                } else if ct.starts_with("audio/") {
                    result.audios.push(MediaContent {
                        data: v.data.clone(),
                        mime_type: ct.to_string(),
                    });
                } else {
                    texts.push(format!(
                        "[embedded resource ({ct}, {} base64 bytes)]",
                        v.data.len()
                    ));
                }
            }
            _ => {}
        }
    }
    let joined = texts.join("\n");
    result.output = if joined.is_empty() {
        r.past_tense_message.as_text().to_string()
    } else {
        joined
    };
    if !r.structured_content.is_empty() {
        result.structured_content = serde_json::to_value(&r.structured_content).ok();
    }
    result
}

/// Go `resourceName`: names embedded content, which has no name of its own.
/// Go asks `mime.ExtensionsByType`; the port knows the common types only.
fn resource_name(content_type: &str) -> String {
    let base = content_type.split(';').next().unwrap_or("").trim();
    let ext = match base {
        "image/png" => ".png",
        "image/gif" => ".gif",
        "image/jpeg" => ".jfif",
        "image/webp" => ".webp",
        "image/svg+xml" => ".svg",
        "application/pdf" => ".pdf",
        "text/plain" => ".txt",
        "text/html" => ".htm",
        "text/css" => ".css",
        "text/csv" => ".csv",
        "text/markdown" => ".md",
        "audio/mpeg" => ".mp3",
        "audio/wav" => ".wav",
        _ => return "resource".to_string(),
    };
    format!("resource{ext}")
}

/// Go `clientToolCall`: finds a running call a client runs.
pub(crate) fn client_tool_call<'a>(
    chat: &'a ChatState,
    turn_id: &str,
    tool_call_id: &str,
) -> Result<&'a ToolCallRunningState, String> {
    let Some(turn) = chat.active_turn.as_ref().filter(|t| t.id == turn_id) else {
        return Err("no such active turn".to_string());
    };
    for part in &turn.response_parts {
        if let ResponsePart::ToolCall(tc) = part {
            if let ToolCallState::Running(running) = &tc.tool_call {
                if running.tool_call_id == tool_call_id {
                    return Ok(running);
                }
            }
        }
    }
    Err("the tool call is not running".to_string())
}

/// Go `runBy`: reports whether a running call is the client's to run.
pub(crate) fn run_by(call: &ToolCallRunningState, client_id: &str) -> bool {
    matches!(&call.contributor, Some(ToolCallContributor::Client(c)) if c.client_id == client_id)
}
