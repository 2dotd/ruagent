//! Go `runtime.LiveSession` (pkg/runtime/live_sessions.go:19): one row of the
//! /context team view. Only the type is ported here (for app); the local
//! runtime's lister lands with `live_sessions.go`.

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct LiveSession {
    pub session_id: String,
    pub agent_name: String,
    pub input_tokens: i64,
    pub output_tokens: i64,
    pub context_limit: i64,
    /// Marks the caller's current root session (listed even while idle).
    pub current: bool,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub compaction_model: String,
    #[serde(default, skip_serializing_if = "is_zero")]
    pub primary_context_limit: i64,
}

fn is_zero(v: &i64) -> bool {
    *v == 0
}

impl LiveSession {
    /// Go `UsedTokens`: the session's current context occupancy estimate.
    pub fn used_tokens(&self) -> i64 {
        self.input_tokens + self.output_tokens
    }

    /// Go `ShortID`: the first 8 bytes of the session ID.
    pub fn short_id(&self) -> &str {
        self.session_id.get(..8).unwrap_or(&self.session_id)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn used_tokens_and_short_id() {
        let s = LiveSession {
            session_id: "0123456789".into(),
            input_tokens: 3,
            output_tokens: 4,
            ..Default::default()
        };
        assert_eq!(s.used_tokens(), 7);
        assert_eq!(s.short_id(), "01234567");
        let short = LiveSession {
            session_id: "abc".into(),
            ..Default::default()
        };
        assert_eq!(short.short_id(), "abc");
    }

    #[test]
    fn json_tags_match_go() {
        let v = serde_json::to_value(LiveSession {
            session_id: "s".into(),
            current: true,
            ..Default::default()
        })
        .unwrap();
        assert_eq!(v["session_id"], "s");
        assert_eq!(v["current"], true);
        assert!(v.get("compaction_model").is_none());
        assert!(v.get("primary_context_limit").is_none());
    }
}
