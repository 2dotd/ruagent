//! Port of `oaistream/reasoning_replay.go`: whether stored assistant
//! reasoning is replayed as `reasoning_content` on Chat Completions requests.

use std::borrow::Cow;
use std::sync::Once;

use ruagent_core::chat::{Message, MessageRole};

use crate::config::ProviderOpts;

/// Go `ProviderOptReplayReasoning`.
pub const PROVIDER_OPT_REPLAY_REASONING: &str = "replay_reasoning";

static WARN_INVALID: Once = Once::new();

/// Go `ReplayReasoning`: defaults on; a non-boolean value turns replay off so
/// a typo cannot leave it enabled.
pub fn replay_reasoning(provider_opts: &ProviderOpts) -> bool {
    match provider_opts.get(PROVIDER_OPT_REPLAY_REASONING) {
        None => true,
        Some(serde_json::Value::Bool(b)) => *b,
        Some(value) => {
            WARN_INVALID.call_once(|| {
                tracing::warn!(%value, "Rejecting provider_opts.replay_reasoning: value is not a boolean; assistant reasoning will not be replayed");
            });
            false
        }
    }
}

/// Go `WithoutReplayedReasoning`: clears assistant reasoning, copying only
/// when something changes (the messages belong to the session).
pub fn without_replayed_reasoning(messages: &[Message]) -> Cow<'_, [Message]> {
    let needs = messages
        .iter()
        .any(|m| m.role == MessageRole::Assistant && !m.reasoning_content.is_empty());
    if !needs {
        return Cow::Borrowed(messages);
    }
    let mut out = messages.to_vec();
    for m in &mut out {
        if m.role == MessageRole::Assistant {
            m.reasoning_content.clear();
        }
    }
    Cow::Owned(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn opts(v: Option<serde_json::Value>) -> ProviderOpts {
        let mut o = ProviderOpts::new();
        if let Some(v) = v {
            o.insert(PROVIDER_OPT_REPLAY_REASONING.into(), v);
        }
        o
    }

    #[test]
    fn test_replay_reasoning() {
        assert!(replay_reasoning(&opts(None)));
        assert!(replay_reasoning(&opts(Some(json!(true)))));
        assert!(!replay_reasoning(&opts(Some(json!(false)))));
        assert!(!replay_reasoning(&opts(Some(json!("false")))));
        assert!(!replay_reasoning(&opts(Some(json!("true")))));
        assert!(!replay_reasoning(&opts(Some(json!(1)))));
    }

    #[test]
    fn test_without_replayed_reasoning() {
        let mut a = Message::assistant("answer");
        a.reasoning_content = "thinking".into();
        let mut u = Message::user("q");
        u.reasoning_content = "user reasoning kept".into();
        let msgs = vec![u.clone(), a];
        let out = without_replayed_reasoning(&msgs);
        assert!(matches!(out, Cow::Owned(_)));
        assert_eq!(out[1].reasoning_content, "");
        assert_eq!(out[1].content, "answer");
        assert_eq!(out[0], u, "only assistant reasoning is cleared");
        assert_eq!(msgs[1].reasoning_content, "thinking", "input not mutated");
    }

    #[test]
    fn without_replayed_reasoning_borrows_when_nothing_to_clear() {
        let msgs = vec![Message::user("q"), Message::assistant("a")];
        assert!(matches!(
            without_replayed_reasoning(&msgs),
            Cow::Borrowed(_)
        ));
    }
}
