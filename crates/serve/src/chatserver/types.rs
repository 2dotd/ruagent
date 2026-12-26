//! Port of `pkg/chatserver/types.go` (docker-agent, read-only): the
//! OpenAI-compatible request/response types for `/v1/chat/completions` and
//! `/v1/models`.
//!
//! Like Go, the types are hand-rolled rather than borrowed from an OpenAI
//! SDK: SDK response structs serialise every field and would produce noisy
//! responses full of empty audio/tool_call/refusal placeholders.

use serde::{Deserialize, Deserializer, Serialize, Serializer};

/// Serde `skip_serializing_if` predicate: skip `false` bools. Written as a
/// named fn (rather than `std::ops::Not::not`) so the `&T` signature serde
/// expects is unambiguous.
fn is_false(v: &bool) -> bool {
    !v
}

/// Go `chatserver.ChatCompletionRequest`: the body of a
/// `/v1/chat/completions` call. Every field commonly sent by OpenAI clients
/// is declared so they are accepted without surprise; whether each field is
/// *acted on* is documented inline.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ChatCompletionRequest {
    /// Go `json:"model"`: a missing field decodes to the empty string —
    /// Go's unmarshal never fails on absent fields, so serde must not
    /// either (the `RejectsConcurrentSameConversation` Go test posts a
    /// body without `model`).
    #[serde(default)]
    pub model: String,
    pub messages: Vec<ChatCompletionMessage>,
    #[serde(default, skip_serializing_if = "is_false")]
    pub stream: bool,
    #[serde(default)]
    pub stream_options: ChatCompletionStreamOptions,

    /// Temperature is parsed and range-checked but not yet plumbed through
    /// to the runtime/model layer (no per-request override exists today).
    /// Set on the agent's YAML configuration to control sampling.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub temperature: Option<f64>,
    /// TopP is parsed and range-checked but not yet plumbed through.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub top_p: Option<f64>,
    /// MaxTokens is the maximum number of tokens the model may generate in
    /// the response. Parsed and validated; runtime plumbing is tracked for
    /// a follow-up.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_tokens: Option<i64>,
    /// Stop is one or more substrings that, if produced, end generation.
    /// Accepted as either a single string or an array of strings, matching
    /// the OpenAI schema. Validated; not yet enforced.
    #[serde(default, skip_serializing_if = "is_empty_stop")]
    pub stop: StopSequences,
}

/// Serde `skip_serializing_if` predicate for [`StopSequences`]: the field
/// is a newtype over `Vec`, not a `Vec` itself, so `Vec::is_empty` doesn't
/// apply.
fn is_empty_stop(v: &StopSequences) -> bool {
    v.0.is_empty()
}

/// Go `chatserver.StopSequences`: a JSON-flexible field that accepts either
/// a single string or an array of strings. OpenAI's API uses both shapes
/// interchangeably; clients in the wild send both.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct StopSequences(pub Vec<String>);

impl<'de> Deserialize<'de> for StopSequences {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let raw = serde_json::Value::deserialize(d)?;
        Ok(match raw {
            serde_json::Value::Null => StopSequences(Vec::new()),
            serde_json::Value::String(one) => StopSequences(vec![one]),
            serde_json::Value::Array(many) => {
                let mut out = Vec::with_capacity(many.len());
                for item in many {
                    match item {
                        serde_json::Value::String(s) => out.push(s),
                        other => {
                            return Err(serde::de::Error::custom(format!(
                                "stop must be a string or array of strings, got {other}"
                            )))
                        }
                    }
                }
                StopSequences(out)
            }
            other => {
                return Err(serde::de::Error::custom(format!(
                    "stop must be a string or array of strings, got {other}"
                )))
            }
        })
    }
}

/// Go `chatserver.ChatCompletionMessage`: a single message in the
/// conversation.
///
/// On the wire OpenAI accepts message content in two shapes: either a plain
/// string (`"content": "hello"`) or an array of typed parts. Both shapes are
/// accepted on the request side; the response always uses the string form
/// for text-only content and the parts form when images or other non-text
/// content are present. The custom (de)serialisation below preserves that
/// union.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct ChatCompletionMessage {
    pub role: String,
    /// Text content of the message. Populated whether the wire format used
    /// a string or a parts array (the parts' text values are joined with
    /// single spaces, as in Go).
    pub content: String,
    /// Original typed parts when the wire format used an array. Empty
    /// when the wire format was a plain string.
    pub parts: Vec<ContentPart>,

    // No `#[serde(...)]` attributes here: this type has hand-written
    // Serialize/Deserialize impls (the content union), and the wire-shape
    // skipping lives on `JsonMessageEnvelope`'s derived impl below.
    pub name: String,
    pub tool_call_id: String,
    pub tool_calls: Vec<ToolCallReference>,
}

/// Go `chatserver.ContentPart`: one entry in OpenAI's typed-parts array.
/// Today the server understands `text` and `image_url` parts; unknown types
/// are preserved in the request payload but ignored when building the
/// session, so future part types degrade gracefully.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct ContentPart {
    #[serde(rename = "type")]
    pub kind: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub text: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub image_url: Option<ContentImageURL>,
}

/// Go `chatserver.ContentImageURL`: carries an image part. URL may be a
/// regular http(s) URL or a data URL (`data:image/png;base64,...`).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct ContentImageURL {
    pub url: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub detail: String,
}

/// Wire envelope for [`ChatCompletionMessage`], mirroring Go's
/// `jsonMessageEnvelope`: exists so the union-shape decoding for `content`
/// runs without duplicating every other field.
#[derive(Debug, Serialize, Deserialize)]
struct JsonMessageEnvelope {
    role: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    content: Option<serde_json::Value>,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    name: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    tool_call_id: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    tool_calls: Vec<ToolCallReference>,
}

impl<'de> Deserialize<'de> for ChatCompletionMessage {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let env = JsonMessageEnvelope::deserialize(d)?;
        let mut m = ChatCompletionMessage {
            role: env.role,
            name: env.name,
            tool_call_id: env.tool_call_id,
            tool_calls: env.tool_calls,
            ..Default::default()
        };
        match env.content {
            None => {}
            Some(serde_json::Value::Null) => {}
            Some(serde_json::Value::String(s)) => m.content = s,
            Some(value) => {
                let parts: Vec<ContentPart> = serde_json::from_value(value).map_err(|e| {
                    serde::de::Error::custom(format!(
                        "content must be a string or array of parts: {e}"
                    ))
                })?;
                // Pre-compute the flat text so callers that don't care about
                // images can keep using `content` (Go joins text parts with
                // a single space).
                let mut buf = String::new();
                for p in &parts {
                    if p.kind == "text" {
                        if !buf.is_empty() {
                            buf.push(' ');
                        }
                        buf.push_str(&p.text);
                    }
                }
                m.content = buf;
                m.parts = parts;
            }
        }
        Ok(m)
    }
}

impl Serialize for ChatCompletionMessage {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        let mut env = JsonMessageEnvelope {
            role: self.role.clone(),
            content: None,
            name: self.name.clone(),
            tool_call_id: self.tool_call_id.clone(),
            tool_calls: self.tool_calls.clone(),
        };
        if !self.parts.is_empty() {
            env.content =
                Some(serde_json::to_value(&self.parts).map_err(serde::ser::Error::custom)?);
        } else if !self.content.is_empty() {
            env.content = Some(serde_json::Value::String(self.content.clone()));
        }
        env.serialize(s)
    }
}

/// Go `chatserver.ToolCallReference`: mirrors OpenAI's `tool_calls` entry.
/// The server fills it in on the *response* side so clients can introspect
/// what tools the agent invoked. Tools are still executed server-side; this
/// is purely informational.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct ToolCallReference {
    /// Index is the position of the tool call in the assistant message. In
    /// streaming mode multiple chunks targeting the same Index are
    /// concatenated by the client.
    #[serde(default, skip_serializing_if = "is_zero_usize")]
    pub index: usize,
    /// ID matches what is later echoed back as tool_call_id on `tool` role
    /// messages — useful when correlating tool calls with their results.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub id: String,
    /// Type is always "function" today; OpenAI reserves the field for
    /// future expansion. Named `kind` because `type` is a Rust keyword;
    /// the wire name must stay `"type"` (Go `json:"type,omitempty"`).
    #[serde(
        default,
        rename = "type",
        skip_serializing_if = "String::is_empty"
    )]
    pub kind: String,
    /// Function carries the tool's name and JSON-encoded arguments.
    pub function: ToolCallFunction,
}

fn is_zero_usize(v: &usize) -> bool {
    *v == 0
}

/// Go `chatserver.ToolCallFunction`: mirrors OpenAI's nested tool function
/// descriptor.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct ToolCallFunction {
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub name: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub arguments: String,
}

/// Go `chatserver.ChatCompletionResponse`: the non-streaming response body.
#[derive(Debug, Clone, Serialize)]
pub struct ChatCompletionResponse {
    pub id: String,
    pub object: &'static str,
    pub created: i64,
    pub model: String,
    pub choices: Vec<ChatCompletionChoice>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub usage: Option<ChatCompletionUsage>,
}

#[derive(Debug, Clone, Serialize)]
pub struct ChatCompletionChoice {
    pub index: usize,
    pub message: ChatCompletionMessage,
    pub finish_reason: String,
}

/// Go `chatserver.ChatCompletionUsage`: approximate token counts.
/// Best-effort: when the underlying provider doesn't report usage the field
/// is omitted entirely (see the handler).
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct ChatCompletionUsage {
    pub prompt_tokens: i64,
    pub completion_tokens: i64,
    pub total_tokens: i64,
}

/// Go `chatserver.ChatCompletionStreamResponse`: one SSE chunk emitted when
/// the client requests `stream: true`.
#[derive(Debug, Clone, Serialize)]
pub struct ChatCompletionStreamResponse {
    pub id: String,
    pub object: &'static str,
    pub created: i64,
    pub model: String,
    pub choices: Vec<ChatCompletionStreamChoice>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub usage: Option<ChatCompletionUsage>,
}

#[derive(Debug, Clone, Serialize)]
pub struct ChatCompletionStreamChoice {
    pub index: usize,
    pub delta: ChatCompletionStreamDelta,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub finish_reason: String,
}

/// Go `chatserver.ChatCompletionStreamOptions`: the subset of OpenAI's
/// stream_options object currently supported.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ChatCompletionStreamOptions {
    #[serde(default, skip_serializing_if = "is_false")]
    pub include_usage: bool,
}

#[derive(Debug, Clone, Default, Serialize)]
pub struct ChatCompletionStreamDelta {
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub role: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub content: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tool_calls: Vec<ToolCallReference>,
}

/// Go `chatserver.ModelsResponse`: the body returned by `/v1/models`. Each
/// agent in the team is exposed as one entry.
#[derive(Debug, Clone, Serialize)]
pub struct ModelsResponse {
    pub object: &'static str,
    pub data: Vec<Model>,
}

/// Rust stand-in for `openai.Model` (openai-go v3). Go reuses the SDK type
/// for `/v1/models` because it round-trips cleanly with stdlib json; the
/// wire shape is reproduced field-for-field here (verified empirically
/// against openai-go v3.111.0: the typed `Object` field marshals to
/// `"model"` even from its zero value, and the zero `ShutdownDate` renders
/// as Go's zero-time RFC3339 string).
#[derive(Debug, Clone, Serialize)]
pub struct Model {
    pub id: String,
    pub created: i64,
    pub object: &'static str,
    pub owned_by: &'static str,
    /// Go marshals the zero `time.Time` as `"0001-01-01T00:00:00Z"`; the
    /// field has no `omitempty`, so the server always emits it.
    pub shutdown_date: &'static str,
}

impl Model {
    /// Go: `openai.Model{ID: name, OwnedBy: "docker-agent"}`.
    pub fn new(id: impl Into<String>) -> Self {
        Self {
            id: id.into(),
            created: 0,
            object: "model",
            owned_by: "docker-agent",
            shutdown_date: "0001-01-01T00:00:00Z",
        }
    }
}

/// Go `chatserver.ErrorResponse`: the OpenAI-style error envelope returned
/// on 4xx/5xx.
#[derive(Debug, Clone, Serialize)]
pub struct ErrorResponse {
    pub error: ErrorDetail,
}

#[derive(Debug, Clone, Serialize)]
pub struct ErrorDetail {
    pub message: String,
    #[serde(rename = "type")]
    pub kind: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub code: String,
}

impl ErrorDetail {
    pub fn new(message: impl Into<String>, kind: impl Into<String>) -> Self {
        Self {
            message: message.into(),
            kind: kind.into(),
            code: String::new(),
        }
    }
}

impl ErrorResponse {
    pub fn new(message: impl Into<String>, kind: impl Into<String>) -> Self {
        Self {
            error: ErrorDetail::new(message, kind),
        }
    }
}

/// Go `chatserver.errTypeFor`: OpenAI error-envelope type for an HTTP
/// status. 5xx and above are server errors; everything else is a client
/// error.
pub fn err_type_for(status: u16) -> &'static str {
    if status >= 500 {
        "internal_error"
    } else {
        "invalid_request_error"
    }
}

/// Go `chatserver.newChatID`: a fresh OpenAI-style chat completion id.
pub fn new_chat_id() -> String {
    format!("chatcmpl-{}", uuid::Uuid::new_v4())
}

/// Go `chatserver.validateSamplingParams`: range-checks the OpenAI sampling
/// fields. Even when they are not yet plumbed all the way through to the
/// model, validating up front lets clients learn about typos / out-of-range
/// values immediately instead of getting an opaque provider error several
/// seconds later.
pub fn validate_sampling_params(req: &ChatCompletionRequest) -> Result<(), String> {
    if let Some(t) = req.temperature {
        if t.is_nan() || !(0.0..=2.0).contains(&t) {
            return Err(format!(
                "temperature must be in [0, 2], got {}",
                go_float(t)
            ));
        }
    }
    if let Some(p) = req.top_p {
        if p.is_nan() || p <= 0.0 || p > 1.0 {
            return Err(format!("top_p must be in (0, 1], got {}", go_float(p)));
        }
    }
    if let Some(m) = req.max_tokens {
        if m <= 0 {
            return Err(format!("max_tokens must be > 0, got {m}"));
        }
    }
    if req.stop.0.iter().any(|s| s.is_empty()) {
        return Err("stop sequences must not be empty strings".into());
    }
    Ok(())
}

/// Go's `%g` verb: shortest representation that round-trips, no trailing
/// zero padding (e.g. `2` not `2.0`, `0.7` not `0.70`).
fn go_float(v: f64) -> String {
    if v.is_nan() {
        return "NaN".into();
    }
    if v.is_infinite() {
        return if v > 0.0 {
            "+Inf".into()
        } else {
            "-Inf".into()
        };
    }
    let mut s = format!("{v}");
    // Rust's Display for f64 already prints the shortest round-trip form;
    // Go's %g switches to exponent notation for very large/small values.
    // Mirror that switch so error text matches for extreme inputs.
    let abs: f64 = v.abs();
    if abs != 0.0 && !(1e-4..1e21).contains(&abs) {
        s = format!("{:e}", v);
        // Go prints e.g. 1e+21; Rust prints 1e21. Normalise.
        if let Some((mantissa, exp)) = s.split_once('e') {
            let exp: i32 = exp.parse().unwrap();
            s = if exp >= 0 {
                format!("{mantissa}e+{exp}")
            } else {
                format!("{mantissa}e{exp}")
            };
        }
    }
    s
}
