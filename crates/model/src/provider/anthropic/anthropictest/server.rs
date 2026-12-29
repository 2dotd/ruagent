//! Port of `anthropictest/server.go`.

use std::sync::{Arc, Mutex};

use serde_json::{json, Map, Value};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::task::JoinHandle;

/// Go `Request`: one captured request.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Request {
    pub path: String,
    pub betas: Vec<String>,
    /// Empty when the body is not a JSON object (Go leaves the map nil).
    pub body: Map<String, Value>,
    pub raw: String,
}

#[derive(Default)]
struct State {
    requests: Vec<Request>,
    replies: Vec<String>,
}

/// Go `Server`: answers each request with the next scripted SSE reply; the
/// last reply repeats.
pub struct Server {
    url: String,
    state: Arc<Mutex<State>>,
    task: JoinHandle<()>,
}

impl Server {
    /// Go `NewServer`.
    pub async fn new<I, S>(replies: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: Into<String>,
    {
        let listener = TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind anthropictest server");
        let url = format!("http://{}", listener.local_addr().expect("local addr"));
        let state = Arc::new(Mutex::new(State {
            requests: Vec::new(),
            replies: replies.into_iter().map(Into::into).collect(),
        }));
        let shared = state.clone();
        let task = tokio::spawn(async move {
            while let Ok((conn, _)) = listener.accept().await {
                tokio::spawn(serve(conn, shared.clone()));
            }
        });
        Self { url, state, task }
    }

    /// Go `URL`.
    pub fn url(&self) -> &str {
        &self.url
    }

    /// Go `Requests`: a copy of the requests received so far.
    pub fn requests(&self) -> Vec<Request> {
        self.state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .requests
            .clone()
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        self.task.abort();
    }
}

async fn serve(mut conn: TcpStream, state: Arc<Mutex<State>>) {
    let Some((head, body)) = read_request(&mut conn).await else {
        return;
    };
    let mut lines = head.split("\r\n");
    let path = lines
        .next()
        .and_then(|l| l.split(' ').nth(1))
        .map(|target| target.split('?').next().unwrap_or(target).to_owned())
        .unwrap_or_default();
    let mut betas = Vec::new();
    for line in lines {
        if let Some((name, value)) = line.split_once(':') {
            if name.trim().eq_ignore_ascii_case("anthropic-beta") {
                betas.extend(value.split(',').map(|b| b.trim().to_owned()));
            }
        }
    }
    let raw = String::from_utf8_lossy(&body).into_owned();
    let request = Request {
        path,
        betas,
        body: serde_json::from_str(&raw).unwrap_or_default(),
        raw,
    };
    let reply = {
        let mut state = state.lock().unwrap_or_else(|e| e.into_inner());
        state.requests.push(request);
        let n = state.replies.len();
        if n == 0 {
            String::new()
        } else {
            state.replies[state.requests.len().min(n) - 1].clone()
        }
    };
    let response = format!(
        "HTTP/1.1 200 OK\r\ncontent-type: text/event-stream\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{reply}",
        reply.len()
    );
    let _ = conn.write_all(response.as_bytes()).await;
    let _ = conn.shutdown().await;
}

/// Reads the request head and its `Content-Length` body.
async fn read_request(conn: &mut TcpStream) -> Option<(String, Vec<u8>)> {
    let mut buf = Vec::new();
    let mut chunk = [0u8; 8192];
    let head_end = loop {
        if let Some(i) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
            break i;
        }
        let n = conn.read(&mut chunk).await.ok()?;
        if n == 0 {
            return None;
        }
        buf.extend_from_slice(&chunk[..n]);
    };
    let head = String::from_utf8_lossy(&buf[..head_end]).into_owned();
    let length = head
        .split("\r\n")
        .filter_map(|l| l.split_once(':'))
        .find(|(name, _)| name.trim().eq_ignore_ascii_case("content-length"))
        .and_then(|(_, v)| v.trim().parse::<usize>().ok())
        .unwrap_or(0);
    let mut body = buf[head_end + 4..].to_vec();
    while body.len() < length {
        let n = conn.read(&mut chunk).await.ok()?;
        if n == 0 {
            break;
        }
        body.extend_from_slice(&chunk[..n]);
    }
    body.truncate(length);
    Some((head, body))
}

/// Go `TextReply`: a plain text answer reporting `input_tokens`.
pub fn text_reply(id: &str, text: &str, input_tokens: i64) -> String {
    body(&[
        message_start(id, "claude-test", input_tokens),
        event(
            "content_block_start",
            json!({"index": 0, "content_block": {"type": "text", "text": ""}}),
        ),
        event(
            "content_block_delta",
            json!({"index": 0, "delta": {"type": "text_delta", "text": text}}),
        ),
        event("content_block_stop", json!({"index": 0})),
        message_delta("end_turn", json!({"output_tokens": 7})),
        event("message_stop", Value::Null),
    ])
}

/// Go `ThinkingTextReply`: signed thinking followed by a text answer.
pub fn thinking_text_reply(
    id: &str,
    thinking: &str,
    signature: &str,
    text: &str,
    input_tokens: i64,
) -> String {
    body(&[
        message_start(id, "claude-test", input_tokens),
        event(
            "content_block_start",
            json!({"index": 0, "content_block": {"type": "thinking", "thinking": "", "signature": ""}}),
        ),
        event(
            "content_block_delta",
            json!({"index": 0, "delta": {"type": "thinking_delta", "thinking": thinking}}),
        ),
        event(
            "content_block_delta",
            json!({"index": 0, "delta": {"type": "signature_delta", "signature": signature}}),
        ),
        event("content_block_stop", json!({"index": 0})),
        event(
            "content_block_start",
            json!({"index": 1, "content_block": {"type": "text", "text": ""}}),
        ),
        event(
            "content_block_delta",
            json!({"index": 1, "delta": {"type": "text_delta", "text": text}}),
        ),
        event("content_block_stop", json!({"index": 1})),
        message_delta("end_turn", json!({"output_tokens": 7})),
        event("message_stop", Value::Null),
    ])
}

/// Go `CompactionReply`: a signed native compaction block. Each iteration is
/// an `[input, output]` token pair billed on its own.
pub fn compaction_reply(
    id: &str,
    summary: &str,
    signature: &str,
    iterations: &[[i64; 2]],
) -> String {
    let usage: Vec<Value> = iterations
        .iter()
        .map(|it| json!({"type": "compaction", "input_tokens": it[0], "output_tokens": it[1]}))
        .collect();
    body(&[
        message_start(id, "claude-test", 0),
        event(
            "content_block_start",
            json!({"index": 0, "content_block": {"type": "compaction", "content": null, "encrypted_content": "", "signature": null}}),
        ),
        event(
            "content_block_delta",
            json!({"index": 0, "delta": {"type": "compaction_delta", "content": summary, "encrypted_content": format!("enc-{id}")}}),
        ),
        event(
            "content_block_delta",
            json!({"index": 0, "delta": {"type": "signature_delta", "signature": signature}}),
        ),
        event("content_block_stop", json!({"index": 0})),
        message_delta(
            "compaction",
            json!({"input_tokens": 0, "output_tokens": 0, "iterations": usage}),
        ),
        event("message_stop", Value::Null),
    ])
}

/// Go `FallbackBeforeOutputReply`: `from` declined before any output, in
/// `category`: `message_start` already names `to`, the marker comes first,
/// and the declined attempt reports no output tokens.
pub fn fallback_before_output_reply(
    id: &str,
    from: &str,
    to: &str,
    category: &str,
    text: &str,
) -> String {
    let mut events = vec![message_start(id, to, 0)];
    events.extend(fallback_block(0, from, to, category));
    events.extend(text_block(1, text));
    let mut declined = iteration("message", from);
    declined["output_tokens"] = json!(0);
    events.push(message_delta(
        "end_turn",
        json!({"input_tokens": 0, "output_tokens": 7, "iterations": [declined, iteration("fallback_message", to)]}),
    ));
    events.push(event("message_stop", Value::Null));
    body(&events)
}

/// Go `FallbackMidOutputReply`: `from` declined mid-output, after its signed
/// thinking, the text `before` and a complete client tool call `tool_id`;
/// `to` continues with the text `after`.
pub fn fallback_mid_output_reply(
    id: &str,
    from: &str,
    to: &str,
    before: &str,
    after: &str,
    tool_id: &str,
) -> String {
    let mut events = vec![
        message_start(id, from, 0),
        event(
            "content_block_start",
            json!({"index": 0, "content_block": {"type": "thinking", "thinking": "", "signature": ""}}),
        ),
        event(
            "content_block_delta",
            json!({"index": 0, "delta": {"type": "thinking_delta", "thinking": "declined plan"}}),
        ),
        event(
            "content_block_delta",
            json!({"index": 0, "delta": {"type": "signature_delta", "signature": "sig-declined"}}),
        ),
        event("content_block_stop", json!({"index": 0})),
    ];
    events.extend(text_block(1, before));
    events.extend([
        event(
            "content_block_start",
            json!({"index": 2, "content_block": {"type": "tool_use", "id": tool_id, "name": "record", "input": {}}}),
        ),
        event(
            "content_block_delta",
            json!({"index": 2, "delta": {"type": "input_json_delta", "partial_json": "{}"}}),
        ),
        event("content_block_stop", json!({"index": 2})),
    ]);
    events.extend(fallback_block(3, from, to, "cyber"));
    events.extend(text_block(4, after));
    events.push(message_delta("end_turn", fallback_usage(from, to)));
    events.push(event("message_stop", Value::Null));
    body(&events)
}

/// Go `FallbackChainReply`: a turn handed down a chain of models; each
/// writes a short text, then declines to the next, which ends the turn.
pub fn fallback_chain_reply(id: &str, models: &[&str]) -> String {
    let mut events = vec![message_start(id, models[0], 0)];
    let mut iterations = Vec::new();
    let mut index = 0;
    for (i, model) in models.iter().enumerate() {
        events.extend(text_block(index, &format!("from {model}")));
        index += 1;
        if i == models.len() - 1 {
            iterations.push(iteration("fallback_message", model));
            break;
        }
        iterations.push(iteration("message", model));
        events.extend(fallback_block(index, model, models[i + 1], "cyber"));
        index += 1;
    }
    events.push(message_delta(
        "end_turn",
        json!({"input_tokens": 0, "output_tokens": 7, "iterations": iterations}),
    ));
    events.push(event("message_stop", Value::Null));
    body(&events)
}

/// Go `StickyReply`: sticky routing sent the turn straight to the fallback
/// model; no marker, only the model and a `fallback_message` iteration.
pub fn sticky_reply(id: &str, to: &str, text: &str) -> String {
    let mut events = vec![message_start(id, to, 0)];
    events.extend(text_block(0, text));
    events.push(message_delta(
        "end_turn",
        json!({"input_tokens": 0, "output_tokens": 7, "iterations": [iteration("fallback_message", to)]}),
    ));
    events.push(event("message_stop", Value::Null));
    body(&events)
}

/// Go `fallbackBlock`: a block start and stop with no deltas.
pub(super) fn fallback_block(index: usize, from: &str, to: &str, category: &str) -> [Sse; 2] {
    [
        event(
            "content_block_start",
            json!({"index": index, "content_block": {
                "type": "fallback", "from": {"model": from}, "to": {"model": to},
                "trigger": {"type": "refusal", "category": refusal_category(category)},
            }}),
        ),
        event("content_block_stop", json!({"index": index})),
    ]
}

pub(super) fn text_block(index: usize, text: &str) -> [Sse; 3] {
    [
        event(
            "content_block_start",
            json!({"index": index, "content_block": {"type": "text", "text": ""}}),
        ),
        event(
            "content_block_delta",
            json!({"index": index, "delta": {"type": "text_delta", "text": text}}),
        ),
        event("content_block_stop", json!({"index": index})),
    ]
}

fn fallback_usage(from: &str, to: &str) -> Value {
    json!({
        "input_tokens": 0, "output_tokens": 7,
        "iterations": [iteration("message", from), iteration("fallback_message", to)],
    })
}

fn iteration(kind: &str, model: &str) -> Value {
    json!({"type": kind, "model": model, "input_tokens": 10, "output_tokens": 7, "cache_read_input_tokens": 3, "cache_creation_input_tokens": 4})
}

/// Go `sse`.
pub(super) struct Sse {
    name: String,
    data: Value,
}

/// Go `event`: `data` (an object, or null for `{}`) gains `"type": name`.
pub(super) fn event(name: &str, data: Value) -> Sse {
    let mut data = match data {
        Value::Object(m) => m,
        _ => Map::new(),
    };
    data.insert("type".into(), Value::String(name.into()));
    Sse {
        name: name.into(),
        data: Value::Object(data),
    }
}

pub(super) fn message_start(id: &str, model: &str, input_tokens: i64) -> Sse {
    event(
        "message_start",
        json!({"message": {
            "id": id, "type": "message", "role": "assistant", "model": model, "content": [],
            "usage": {"input_tokens": input_tokens, "output_tokens": 0},
        }}),
    )
}

pub(super) fn message_delta(stop_reason: &str, usage: Value) -> Sse {
    event(
        "message_delta",
        json!({"delta": {"stop_reason": stop_reason}, "usage": usage}),
    )
}

pub(super) fn body(events: &[Sse]) -> String {
    let mut out = String::new();
    for e in events {
        out.push_str("event: ");
        out.push_str(&e.name);
        out.push_str("\ndata: ");
        go_marshal(&e.data, &mut out);
        out.push_str("\n\n");
    }
    out
}

/// Go `json.Marshal` of a `map[string]any` tree: sorted keys, HTML-safe
/// string escaping, so the fixture bytes match Go's.
fn go_marshal(v: &Value, out: &mut String) {
    match v {
        Value::Object(m) => {
            let mut keys: Vec<&String> = m.keys().collect();
            keys.sort();
            out.push('{');
            for (i, k) in keys.into_iter().enumerate() {
                if i > 0 {
                    out.push(',');
                }
                go_string(k, out);
                out.push(':');
                go_marshal(&m[k], out);
            }
            out.push('}');
        }
        Value::Array(a) => {
            out.push('[');
            for (i, item) in a.iter().enumerate() {
                if i > 0 {
                    out.push(',');
                }
                go_marshal(item, out);
            }
            out.push(']');
        }
        Value::String(s) => go_string(s, out),
        other => out.push_str(&other.to_string()),
    }
}

fn go_string(s: &str, out: &mut String) {
    out.push('"');
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            '<' | '>' | '&' | '\u{2028}' | '\u{2029}' | '\u{0}'..='\u{1f}' => {
                out.push_str(&format!("\\u{:04x}", c as u32))
            }
            _ => out.push(c),
        }
    }
    out.push('"');
}

/// Go `refusalCategory`: the empty category is an explicit JSON null.
pub(super) fn refusal_category(category: &str) -> Value {
    if category.is_empty() {
        Value::Null
    } else {
        Value::String(category.into())
    }
}
