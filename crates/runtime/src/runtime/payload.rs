//! Port of docker-agent `pkg/runtime/payload.go`: the typed wire inputs to
//! a backend's team load and session creation.
//!
//! Boolean fields intentionally have no `skip_serializing_if`: Go's
//! `omitempty` on a bool makes an explicit `false` wire-indistinguishable
//! from "unset", so a future server-side default flip would silently change
//! the semantics for clients that omitted the field on purpose. Always
//! serialising the boolean keeps the sender's choice authoritative.
//!
//! Go's `json:"-"` fields (`LoadTeamRequest.Source`/`RunConfig`,
//! `CreateSessionRequest.SafetyExplicit`/`GlobalPermissions`) have no wire
//! form yet (and no Rust counterpart type for `config.Source`/
//! `config.RuntimeConfig`/`permissions.Checker`), so they are omitted here;
//! the `non_serializable_fields_excluded` tests pin the absence so a future
//! edit that adds a tag without designing a wire shape gets caught.

use serde::{Deserialize, Serialize};

use crate::session::safety::SafetyPolicy;

/// Go `runtime.LoadTeamRequest`.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct LoadTeamRequest {
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub model_overrides: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub prompt_files: Vec<String>,
}

/// Go `runtime.CreateSessionRequest`.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct CreateSessionRequest {
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub agent_name: String,
    /// Legacy `--yolo` signal. New callers should prefer `safety_policy`;
    /// option setters keep both in sync.
    pub tools_approved: bool,
    /// User-owned per-session safety preference; empty (Go `""`, Rust
    /// [`SafetyPolicy::Legacy`]) falls back to the `tools_approved`-derived
    /// default or the author-declared config defaults.
    #[serde(default, skip_serializing_if = "SafetyPolicy::is_legacy")]
    pub safety_policy: SafetyPolicy,
    pub hide_tool_results: bool,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub session_db: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub resume_session_id: String,
    pub snapshots_enabled: bool,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub working_dir: String,
}

#[cfg(test)]
mod tests {
    use super::*;

    // Go TestLoadTeamRequest_RoundTrip (payload_test.go).
    #[test]
    fn load_team_request_round_trip() {
        let in_ = LoadTeamRequest {
            model_overrides: vec![
                "openai/gpt-4o".into(),
                "anthropic/claude-3-5-sonnet-20240620".into(),
            ],
            prompt_files: vec!["prompts/role.md".into(), "prompts/tone.md".into()],
        };
        let data = serde_json::to_string(&in_).unwrap();
        let out: LoadTeamRequest = serde_json::from_str(&data).unwrap();
        assert_eq!(in_.model_overrides, out.model_overrides);
        assert_eq!(in_.prompt_files, out.prompt_files);
    }

    // Go TestLoadTeamRequest_OmitsEmptyFields (payload_test.go).
    #[test]
    fn load_team_request_omits_empty_fields() {
        let data = serde_json::to_string(&LoadTeamRequest::default()).unwrap();
        assert_eq!(data, "{}");
    }

    // Go TestLoadTeamRequest_NonSerializableFieldsExcluded (payload_test.go):
    // Source and RunConfig are intentionally json:"-" because they have no
    // wire form yet; this pins that contract.
    #[test]
    fn load_team_request_non_serializable_fields_excluded() {
        let data = serde_json::to_string(&LoadTeamRequest {
            model_overrides: vec!["x".into()],
            ..Default::default()
        })
        .unwrap();
        assert!(!data.contains("source"));
        assert!(!data.contains("run_config"));
    }

    // Go TestCreateSessionRequest_RoundTrip (payload_test.go).
    #[test]
    fn create_session_request_round_trip() {
        let in_ = CreateSessionRequest {
            agent_name: "main".into(),
            tools_approved: true,
            hide_tool_results: true,
            session_db: "/tmp/sessions.db".into(),
            resume_session_id: "01HF8...".into(),
            snapshots_enabled: true,
            working_dir: "/tmp/work".into(),
            ..Default::default()
        };
        let data = serde_json::to_string(&in_).unwrap();
        let out: CreateSessionRequest = serde_json::from_str(&data).unwrap();
        assert_eq!(in_, out);
    }

    // Go TestCreateSessionRequest_OmitsEmptyFields (payload_test.go):
    // booleans are always serialized (no `omitempty`) so an explicit
    // `false` survives the wire round-trip; the omitempty strings still
    // drop out of the empty case.
    #[test]
    fn create_session_request_omits_empty_fields() {
        let data = serde_json::to_string(&CreateSessionRequest::default()).unwrap();
        assert_eq!(
            data,
            r#"{"tools_approved":false,"hide_tool_results":false,"snapshots_enabled":false}"#
        );
    }

    // Go TestCreateSessionRequest_PreservesExplicitFalseOnTheWire
    // (payload_test.go): pins the contract that `omitempty` on booleans is
    // intentionally absent — a client sending an explicit `false` must
    // reach the server as `false`, not as the field's absence.
    #[test]
    fn create_session_request_preserves_explicit_false_on_the_wire() {
        let in_ = CreateSessionRequest {
            agent_name: "main".into(),
            ..Default::default()
        };
        let data = serde_json::to_string(&in_).unwrap();
        assert!(data.contains(r#""tools_approved":false"#), "{data}");
        assert!(data.contains(r#""hide_tool_results":false"#), "{data}");
        assert!(data.contains(r#""snapshots_enabled":false"#), "{data}");
    }

    // Go TestCreateSessionRequest_NonSerializableFieldsExcluded
    // (payload_test.go): GlobalPermissions has no wire form yet.
    #[test]
    fn create_session_request_non_serializable_fields_excluded() {
        let data = serde_json::to_string(&CreateSessionRequest {
            agent_name: "x".into(),
            ..Default::default()
        })
        .unwrap();
        assert!(!data.contains("global_permissions"));
    }

    // Extra: pins the safety_policy wire shape — Go json tags
    // `safety_policy,omitempty` on a string type, so the mode serializes
    // as Go's exact strings and Legacy (Go `""`) is omitted.
    #[test]
    fn safety_policy_wire_uses_go_strings_and_omits_legacy() {
        let mut req = CreateSessionRequest::default();
        let data = serde_json::to_string(&req).unwrap();
        assert!(!data.contains("safety_policy"), "{data}");
        for (policy, wire) in [
            (SafetyPolicy::Strict, "strict"),
            (SafetyPolicy::Balanced, "balanced"),
            (SafetyPolicy::Restricted, "restricted"),
            (SafetyPolicy::Autonomous, "autonomous"),
        ] {
            req.safety_policy = policy;
            let data = serde_json::to_string(&req).unwrap();
            assert!(
                data.contains(&format!(r#""safety_policy":"{wire}""#)),
                "{data}"
            );
            let out: CreateSessionRequest = serde_json::from_str(&data).unwrap();
            assert_eq!(out.safety_policy, policy);
        }
    }
}
