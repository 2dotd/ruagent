//! Port of `pkg/evaluation/termination.go`.

use chrono::DateTime;
use ruagent_core::chat::{Message as ChatMessage, MessageRole};
use ruagent_runtime::session::{Message, Termination, TERMINATION_REASON_BUDGET_EXCEEDED};
use serde_json::Value;

use super::save::parse_event_timestamp;
use super::types::Event;

/// Rune bounds for text copied out of raw container events.
pub(crate) const MAX_TERMINATION_FIELD_RUNES: usize = 256;
pub(crate) const MAX_TERMINATION_MESSAGE_RUNES: usize = 4096;

/// Go `sanitizeEventText`: drops control characters other than newline and
/// tab, trims surrounding whitespace and caps the result at `max_runes`.
/// (Rust strings are valid UTF-8 already; invalid input is handled where
/// bytes are decoded.)
pub(crate) fn sanitize_event_text(s: &str, max_runes: usize) -> String {
    let cleaned: String = s
        .chars()
        .filter(|&c| c == '\n' || c == '\t' || !c.is_control())
        .collect();
    let trimmed = cleaned.trim();
    match trimmed.char_indices().nth(max_runes) {
        Some((i, _)) => trimmed[..i].trim_end().to_string(),
        None => trimmed.to_string(),
    }
}

/// Go `strings.ToValidUTF8(s, "")` for raw bytes.
#[cfg(test)]
pub(crate) fn to_valid_utf8(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len());
    for chunk in bytes.utf8_chunks() {
        out.push_str(chunk.valid());
    }
    out
}

/// Go `terminationFromEvent`: the allow-listed termination for a raw
/// `budget_exceeded` event. Absent, non-string or empty fields are omitted.
pub(crate) fn termination_from_event(event: &Event) -> Termination {
    let field = |key: &str, max: usize| match event.get(key) {
        Some(Value::String(v)) => sanitize_event_text(v, max),
        _ => String::new(),
    };
    Termination {
        reason: TERMINATION_REASON_BUDGET_EXCEEDED.to_string(),
        budget: field("budget", MAX_TERMINATION_FIELD_RUNES),
        limit: field("limit", MAX_TERMINATION_FIELD_RUNES),
        used: field("used", MAX_TERMINATION_FIELD_RUNES),
        max: field("max", MAX_TERMINATION_FIELD_RUNES),
        config_path: field("config_path", MAX_TERMINATION_FIELD_RUNES),
        message: field("message", MAX_TERMINATION_MESSAGE_RUNES),
    }
}

/// Go `budgetStopMessageFromEvent`: a safe copy (agent, role, content,
/// timestamp) of the assistant stop message under `stop_message`.
pub(crate) fn budget_stop_message_from_event(event: &Event) -> Option<Message> {
    let payload = event.get("stop_message")?.as_object()?;
    let inner = payload.get("message")?.as_object()?;
    if inner.get("role").and_then(Value::as_str) != Some("assistant") {
        return None;
    }
    let content = inner.get("content").and_then(Value::as_str).unwrap_or("");
    let content = sanitize_event_text(content, MAX_TERMINATION_MESSAGE_RUNES);
    if content.is_empty() {
        return None;
    }
    let agent_name = payload
        .get("agent_name")
        .and_then(Value::as_str)
        .unwrap_or("");
    let mut created_at = inner
        .get("created_at")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    if DateTime::parse_from_rfc3339(&created_at).is_err() {
        created_at = parse_event_timestamp(event);
    }
    Some(Message {
        agent_name: sanitize_event_text(agent_name, MAX_TERMINATION_FIELD_RUNES),
        message: ChatMessage {
            role: MessageRole::Assistant,
            content,
            created_at,
            ..Default::default()
        },
        ..Default::default()
    })
}

/// Go `terminationTracker`: deduplicates budget stops seen while replaying.
#[derive(Default)]
pub(crate) struct TerminationTracker {
    seen: Vec<Termination>,
}

impl TerminationTracker {
    /// Returns the marker and optional stop message, or `(None, None)` when
    /// the same marker was already observed.
    pub(crate) fn observe_budget_exceeded(
        &mut self,
        event: &Event,
    ) -> (Option<Termination>, Option<Message>) {
        let term = termination_from_event(event);
        if self.seen.contains(&term) {
            return (None, None);
        }
        self.seen.push(term.clone());
        (Some(term), budget_stop_message_from_event(event))
    }
}

/// Go `terminationTranscriptMarker`.
pub(crate) fn termination_transcript_marker(t: &Termination) -> String {
    let mut b = format!("[Run terminated: {}", t.reason);
    if !t.config_path.is_empty() {
        b.push_str(" at ");
        b.push_str(&t.config_path);
    }
    if !t.used.is_empty() && !t.max.is_empty() {
        b.push_str(&format!(" (used {} of {})", t.used, t.max));
    }
    b.push(']');
    b
}
