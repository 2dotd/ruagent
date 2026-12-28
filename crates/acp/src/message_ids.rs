//! Port of docker-agent `pkg/acp/message_ids.go`.
//!
//! Derives opaque UUIDv8 display IDs for streamed message chunks without
//! exposing session or storage identifiers ([`message_display_id`]), stamps
//! them onto the three chunk-carrying [`SessionUpdate`] variants
//! ([`with_message_id`], [`identified_text`]), and caches per-turn anonymous
//! logical IDs ([`LiveMessages`]).

use std::collections::HashMap;

use sha2::{Digest, Sha256};
use uuid::Uuid;

use crate::sdk::types_gen::SessionUpdate;

/// Domain-separation tag of the display-ID hash key (message_ids.go:13).
const MESSAGE_ID_DOMAIN: &str = "docker-agent/acp-message/v1";

/// Go `json.Marshal` string encoding with HTML escaping on (the
/// `encoding/json` default): `"`/`\` escaped, `\n`/`\r`/`\t` short forms,
/// remaining control characters as `\u00xx` (lower-case hex), `<`, `>`, `&`
/// as `\u003c`, `\u003e`, `\u0026`, and U+2028/U+2029 as `\u2028`/`\u2029`.
///
/// Deviation: Go replaces invalid UTF-8 bytes with U+FFFD before hashing;
/// Rust [`str`] is always valid UTF-8, so the case cannot arise.
fn go_json_string(out: &mut String, s: &str) {
    out.push('"');
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            '<' => out.push_str("\\u003c"),
            '>' => out.push_str("\\u003e"),
            '&' => out.push_str("\\u0026"),
            '\u{2028}' => out.push_str("\\u2028"),
            '\u{2029}' => out.push_str("\\u2029"),
            c if (c as u32) < 0x20 => {
                out.push_str(&format!("\\u{:04x}", c as u32));
            }
            c => out.push(c),
        }
    }
    out.push('"');
}

/// Go `messageDisplayID` (message_ids.go:12-20): derive an opaque UUIDv8
/// display ID without exposing session or storage identifiers. The hash key
/// is the JSON array `[domain, owner, logical, channel]`; the first 16 digest
/// bytes become the UUID, stamped to version 8 (RFC 9562) and the reserved
/// variant.
pub fn message_display_id(owner: &str, logical: &str, channel: &str) -> String {
    let mut key = String::with_capacity(64 + owner.len() + logical.len() + channel.len());
    key.push('[');
    go_json_string(&mut key, MESSAGE_ID_DOMAIN);
    key.push(',');
    go_json_string(&mut key, owner);
    key.push(',');
    go_json_string(&mut key, logical);
    key.push(',');
    go_json_string(&mut key, channel);
    key.push(']');
    let hash = Sha256::digest(key.as_bytes());
    let mut bytes = [0u8; 16];
    bytes.copy_from_slice(&hash[..16]);
    bytes[6] = bytes[6] & 0x0f | 0x80;
    bytes[8] = bytes[8] & 0x3f | 0x80;
    Uuid::from_bytes(bytes).to_string()
}

/// Go `withMessageID` (message_ids.go:22-32): stamp `id` onto the message-ID
/// field of the three chunk variants; every other update passes through
/// unchanged.
pub fn with_message_id(update: SessionUpdate, id: &str) -> SessionUpdate {
    match update {
        SessionUpdate::UserMessageChunk(mut chunk) => {
            chunk.message_id = Some(id.to_string());
            SessionUpdate::UserMessageChunk(chunk)
        }
        SessionUpdate::AgentMessageChunk(mut chunk) => {
            chunk.message_id = Some(id.to_string());
            SessionUpdate::AgentMessageChunk(chunk)
        }
        SessionUpdate::AgentThoughtChunk(mut chunk) => {
            chunk.message_id = Some(id.to_string());
            SessionUpdate::AgentThoughtChunk(chunk)
        }
        other => other,
    }
}

/// Go `identifiedText` (message_ids.go:34-36): wrap a text→update builder so
/// every produced update carries `id`.
pub fn identified_text(
    id: &str,
    update: impl Fn(String) -> SessionUpdate,
) -> impl Fn(String) -> SessionUpdate {
    let id = id.to_string();
    move |text| with_message_id(update(text), &id)
}

/// Go `liveMessages` (message_ids.go:38-62): per-turn cache mapping
/// `(owner, agent, channel)` → anonymous logical ID. The Go zero value works
/// as-is (the map is allocated lazily); [`LiveMessages::default`] is the
/// equivalent.
#[derive(Default)]
pub struct LiveMessages {
    anonymous: HashMap<(String, String, String), String>,
}

impl LiveMessages {
    /// Go `new(liveMessages)`.
    pub fn new() -> Self {
        Self::default()
    }

    /// Go `(*liveMessages).id` (message_ids.go:44-57): reuse the cached
    /// anonymous logical ID for `(owner, agent, channel)`, minting a UUIDv4
    /// on first use; a non-empty `logical` is used directly.
    pub fn id(&mut self, owner: &str, agent: &str, logical: &str, channel: &str) -> String {
        let mut logical = logical.to_string();
        if logical.is_empty() {
            let key = (owner.to_string(), agent.to_string(), channel.to_string());
            match self.anonymous.get(&key) {
                Some(cached) if !cached.is_empty() => logical = cached.clone(),
                _ => {
                    logical = Uuid::new_v4().to_string();
                    self.anonymous.insert(key, logical.clone());
                }
            }
        }
        message_display_id(owner, &logical, channel)
    }

    /// Go `(*liveMessages).finish` (message_ids.go:59-62): drop the cached
    /// anonymous IDs of the two streaming channels.
    pub fn finish(&mut self, owner: &str, agent: &str) {
        self.anonymous
            .remove(&(owner.to_string(), agent.to_string(), "content".to_string()));
        self.anonymous
            .remove(&(owner.to_string(), agent.to_string(), "thought".to_string()));
    }
}

#[cfg(test)]
#[path = "message_ids_tests.rs"]
mod message_ids_tests;
