//! Port of docker-agent `pkg/attachment/redact.go`: replaces attachment
//! content in diagnostics so provider request logs never carry binary
//! payloads, envelope bodies, or tool-call arguments.

use std::sync::RwLock;

use ruagent_core::{chat::Message, Context};
use serde_json::Value;

/// Port of Go `Redacted`: the replacement marker.
pub const REDACTED: &str = "[redacted]";

/// Go `plainTextKey{}`: context marker for requests that may carry
/// attachment text outside any envelope. Private like Go's key type;
/// presence in the context means "marked".
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct PlainText;

/// Port of Go `WithPlainText`: marks the context for model requests that may
/// carry attachment text outside any envelope, such as a model hook's
/// rendered prompt.
pub fn with_plain_text(ctx: &Context) -> Context {
    ctx.with_value(PlainText)
}

/// Port of Go `RedactRequest`: returns a provider request built from
/// `messages`, as JSON, for logging — with its binary attachment payloads
/// redacted, or omitted whole when the context is marked by
/// [`with_plain_text`] or the messages hold a text document.
pub fn redact_request(ctx: &Context, data: &[u8], messages: &[Message]) -> Vec<u8> {
    if ctx.value::<PlainText>().is_some() || has_text_document(messages) {
        return REDACTED.as_bytes().to_vec();
    }
    redact_payloads(data)
}

/// Port of Go `hasTextDocument`: reports whether `messages` carry document
/// text. Its envelope delimiters can't locate the body: a body may hold a
/// delimiter the envelope failed to defuse.
pub(super) fn has_text_document(messages: &[Message]) -> bool {
    messages.iter().any(|m| {
        m.multi_content.iter().any(|part| {
            part.document
                .as_ref()
                .is_some_and(|d| !d.source.inline_text.is_empty())
        })
    })
}

/// Port of Go `Redaction`: application data that request logs keep out, as
/// they keep attachments out — the bodies of `<Envelope>\n…\n</Envelope>`
/// envelopes, and the arguments of calls to `Tools`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Redaction {
    pub envelope: String,
    pub tools: Vec<String>,
}

static REDACTIONS: RwLock<Vec<Redaction>> = RwLock::new(Vec::new());

/// Port of Go `RegisterRedaction`: adds `r` to what [`redact_payloads`]
/// replaces.
pub fn register_redaction(r: Redaction) {
    REDACTIONS
        .write()
        .unwrap_or_else(|e| e.into_inner())
        .push(r);
}

/// Go `registered()`: snapshot under the read lock. The registry is tiny
/// (a handful of entries process-wide) and read on every redaction, so the
/// clone is cheaper than threading a guard through the recursion.
fn registered() -> Vec<Redaction> {
    REDACTIONS.read().unwrap_or_else(|e| e.into_inner()).clone()
}

/// Port of Go `RedactPayloads`: returns a provider request, as JSON, with
/// the content of its binary attachments replaced, for logging: data URIs,
/// base64 sources, input audio, and what [`register_redaction`] added. The
/// request sent to the model is unchanged.
pub fn redact_payloads(data: &[u8]) -> Vec<u8> {
    if !contains(data, b"data:")
        && !contains(data, b"\"base64\"")
        && !contains(data, b"\"input_audio\"")
        && !registered().iter().any(|r| mentions(data, r))
    {
        return data.to_vec();
    }
    // Go decodes a single value with `json.Decoder`; trailing bytes after
    // the first value are ignored, so the stream iterator mirrors that.
    let mut value: Value = match serde_json::Deserializer::from_slice(data)
        .into_iter::<Value>()
        .next()
    {
        Some(Ok(v)) => v,
        _ => return Vec::from(b"<invalid JSON>"),
    };
    redact_value(&mut value);
    serde_json::to_vec(&value).unwrap_or_else(|_| Vec::from(b"<invalid JSON>"))
}

/// Port of Go `mentions`: reports whether `data` may hold what `r` redacts.
/// Names are matched unquoted: encoders may escape `<`.
pub(super) fn mentions(data: &[u8], r: &Redaction) -> bool {
    if !r.envelope.is_empty() && contains(data, r.envelope.as_bytes()) {
        return true;
    }
    r.tools.iter().any(|name| contains(data, name.as_bytes()))
}

/// Byte-substring test mirroring Go `bytes.Contains` (an empty needle is
/// contained in everything, matching Go).
fn contains(haystack: &[u8], needle: &[u8]) -> bool {
    needle.is_empty() || haystack.windows(needle.len()).any(|w| w == needle)
}

/// Port of Go `redactsArguments`: reports whether calls to the tool `name`
/// are redacted.
pub(super) fn redacts_arguments(name: &str) -> bool {
    registered()
        .iter()
        .any(|r| r.tools.iter().any(|t| t == name))
}

/// Port of Go `redactValue`: recursive in-place redaction of a decoded JSON
/// value.
fn redact_value(value: &mut Value) {
    match value {
        Value::Object(map) => {
            // A tool call: {"name", "arguments"} (OpenAI) or {"name", "input"}
            // (Anthropic). A tool definition has neither.
            if let Some(name) = map.get("name").and_then(Value::as_str) {
                if redacts_arguments(name) {
                    for key in ["arguments", "input"] {
                        if map.contains_key(key) {
                            map.insert(key.to_string(), Value::String(REDACTED.to_string()));
                        }
                    }
                }
            }
            if map.get("data").is_some_and(Value::is_string)
                && map.get("type").and_then(Value::as_str) == Some("base64")
            {
                map.insert("data".to_string(), Value::String(REDACTED.to_string()));
            }
            if let Some(audio) = map.get_mut("input_audio").and_then(Value::as_object_mut) {
                if audio.get("data").is_some_and(Value::is_string) {
                    audio.insert("data".to_string(), Value::String(REDACTED.to_string()));
                }
            }
            // Snapshot the keys: recursion mutates the same map.
            for key in map.keys().cloned().collect::<Vec<String>>() {
                if let Some(field) = map.get_mut(&key) {
                    redact_value(field);
                }
            }
        }
        Value::Array(arr) => {
            for field in arr.iter_mut() {
                redact_value(field);
            }
        }
        Value::String(s) => {
            let redacted = redact_string(s);
            *value = Value::String(redacted);
        }
        _ => {}
    }
}

/// Port of Go `redactString`: redacts data URIs and registered envelope
/// bodies inside a single JSON string.
pub(super) fn redact_string(s: &str) -> String {
    if s.len() >= "data:".len() && s[..5].eq_ignore_ascii_case("data:") {
        // Go `strings.Cut` on the first comma; everything after it is
        // dropped (payload). The no-comma branch writes the literal "data:"
        // prefix, not the original casing — kept byte-identical.
        return match s.split_once(',') {
            None => format!("data:{REDACTED}"),
            Some((header, _)) => format!("{header},{REDACTED}"),
        };
    }
    let mut s = s.to_string();
    for r in registered() {
        if !r.envelope.is_empty() {
            s = redact_envelope(&s, &r.envelope);
        }
    }
    s
}

/// Port of Go `redactEnvelope`: replaces the bodies of the `<tag>` envelopes
/// of `s`. Note the remainder resumes *at* the closing delimiter (Go
/// `s = s[body+end:]`), so the closing tag itself survives.
pub(super) fn redact_envelope(s: &str, tag: &str) -> String {
    let open = format!("<{tag}>\n");
    let closing = format!("\n</{tag}>");
    let mut b = String::new();
    let mut rest = s;
    while let Some(start) = rest.find(&open) {
        let body_start = start + open.len();
        let after_open = &rest[body_start..];
        let Some(end) = after_open.find(&closing) else {
            break;
        };
        b.push_str(&rest[..body_start]);
        b.push_str(REDACTED);
        rest = &after_open[end..];
    }
    b.push_str(rest);
    b
}
