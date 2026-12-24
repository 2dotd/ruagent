//! `pkg/chat/provider_message.go` helpers the providers read
//! (`VisibleContentHash`, `AttachProviderState`, `ReplayableProviderState`,
//! `HasOwnRawContent`, `ActiveToolLoopStart`). They belong to `pkg/chat`, but
//! `crates/core` is frozen for this agent; see docs/port/model.md Deviations.

use ruagent_core::chat::{Message, MessagePart, MessageRole, ProviderState, PROVIDER_STATE_VERSION};
use serde::Serialize;
use sha2::{Digest, Sha256};

#[derive(Serialize)]
struct VisibleToolCall<'a> {
    id: &'a str,
    name: &'a str,
    arguments: &'a str,
}

/// Field order and `null` for empty slices follow the Go struct encoding.
#[derive(Serialize)]
struct Visible<'a> {
    content: &'a str,
    reasoning_content: &'a str,
    thinking_signature: &'a str,
    multi_content: Option<&'a [MessagePart]>,
    tool_calls: Option<Vec<VisibleToolCall<'a>>>,
}

/// Go `Message.VisibleContentHash`: fingerprints the fields hooks and users can rewrite.
pub fn visible_content_hash(m: &Message) -> String {
    let visible = Visible {
        content: &m.content,
        reasoning_content: &m.reasoning_content,
        thinking_signature: &m.thinking_signature,
        multi_content: (!m.multi_content.is_empty()).then_some(m.multi_content.as_slice()),
        tool_calls: (!m.tool_calls.is_empty()).then(|| {
            m.tool_calls
                .iter()
                .map(|tc| VisibleToolCall {
                    id: &tc.id,
                    name: &tc.function.name,
                    arguments: &tc.function.arguments,
                })
                .collect()
        }),
    };
    match serde_json::to_vec(&visible) {
        Ok(data) => hex::encode(Sha256::digest(data)),
        Err(_) => String::new(),
    }
}

/// Go `Message.AttachProviderState`: stamps the state with the current hash.
pub fn attach_provider_state(m: &mut Message, state: Option<ProviderState>) {
    m.provider_state = state.map(|mut s| {
        s.content_hash = visible_content_hash(m);
        s
    });
}

/// Go `Message.ReplayableProviderState`: the state when recorded by
/// `provider` and the visible message is unchanged since ingestion.
pub fn replayable_provider_state<'a>(m: &'a Message, provider: &str) -> Option<&'a ProviderState> {
    let s = m.provider_state.as_ref()?;
    (s.provider == provider
        && s.version <= PROVIDER_STATE_VERSION
        && !s.content_hash.is_empty()
        && s.content_hash == visible_content_hash(m))
    .then_some(s)
}

/// Go `Message.HasOwnRawContent`: at least one raw block from `provider`.
pub fn has_own_raw_content(m: &Message, provider: &str) -> bool {
    m.provider_state
        .as_ref()
        .is_some_and(|s| s.provider == provider && s.content.as_array().is_some_and(|a| !a.is_empty()))
}

/// Go `ActiveToolLoopStart`: the index after the last user message.
pub fn active_tool_loop_start(messages: &[Message]) -> usize {
    messages
        .iter()
        .rposition(|m| m.role == MessageRole::User)
        .map_or(0, |i| i + 1)
}

#[cfg(test)]
mod tests {
    use super::*;
    use ruagent_core::tools::ToolCall;
    use serde_json::json;

    #[test]
    fn replayable_only_while_visible_fields_are_unchanged() {
        let mut m = Message::assistant("hi");
        attach_provider_state(
            &mut m,
            Some(ProviderState {
                provider: "anthropic".into(),
                content: json!([{"type": "text", "text": "hi"}]),
                ..Default::default()
            }),
        );
        assert!(replayable_provider_state(&m, "anthropic").is_some());
        assert!(replayable_provider_state(&m, "openai").is_none());
        assert!(has_own_raw_content(&m, "anthropic"));
        m.content = "edited".into();
        assert!(replayable_provider_state(&m, "anthropic").is_none());
        assert!(has_own_raw_content(&m, "anthropic"), "raw content survives edits");
    }

    #[test]
    fn newer_version_and_empty_hash_are_not_replayed() {
        let mut m = Message::assistant("x");
        m.provider_state = Some(ProviderState {
            provider: "anthropic".into(),
            content: json!([]),
            ..Default::default()
        });
        assert!(replayable_provider_state(&m, "anthropic").is_none(), "no hash");
        assert!(!has_own_raw_content(&m, "anthropic"), "empty content");
        attach_provider_state(
            &mut m,
            Some(ProviderState {
                provider: "anthropic".into(),
                version: PROVIDER_STATE_VERSION + 1,
                content: json!([{}]),
                ..Default::default()
            }),
        );
        assert!(replayable_provider_state(&m, "anthropic").is_none());
    }

    #[test]
    fn hash_covers_tool_calls() {
        let mut a = Message::assistant("");
        a.tool_calls = vec![ToolCall::function("c1", "t", "{}")];
        let mut b = a.clone();
        b.tool_calls[0].function.arguments = r#"{"x":1}"#.into();
        assert_ne!(visible_content_hash(&a), visible_content_hash(&b));
    }

    #[test]
    fn test_active_tool_loop_start() {
        assert_eq!(active_tool_loop_start(&[]), 0);
        let msgs = [
            Message::system("s"),
            Message::user("u"),
            Message::assistant("a"),
            Message::tool_result("c", "r", false),
        ];
        assert_eq!(active_tool_loop_start(&msgs), 2);
        assert_eq!(active_tool_loop_start(&msgs[..1]), 0);
    }
}
