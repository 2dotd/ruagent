//! Wire round-trips: JSON in Go's tag names/order must decode and re-encode
//! to the same document, and omitempty fields must disappear when zero.

use pretty_assertions::assert_eq;
use serde::de::DeserializeOwned;
use serde::Serialize;
use serde_json::{json, Value};

use super::*;

fn round_trip<T: Serialize + DeserializeOwned>(v: Value) {
    let t: T = serde_json::from_value(v.clone()).unwrap_or_else(|e| panic!("decode {v}: {e}"));
    assert_eq!(serde_json::to_value(&t).unwrap(), v);
}

fn encode<T: Serialize>(t: &T) -> Value {
    serde_json::to_value(t).unwrap()
}

#[test]
fn error_response() {
    round_trip::<ErrorResponse>(json!({"code": "unknown_session", "message": "session not found"}));
    assert_eq!(encode(&ErrorResponse { message: "x".into(), ..Default::default() }), json!({"message": "x"}));
    assert_eq!(ERR_CODE_UNKNOWN_SESSION, "unknown_session");
}

#[test]
fn agent_and_message() {
    round_trip::<Agent>(json!({"name": "root", "description": "d", "multi": true, "commands": ["a"]}));
    assert_eq!(encode(&Agent::default()), json!({"name": "", "description": "", "multi": false}));
    round_trip::<Message>(json!({"role": "user", "content": "hi"}));
}

#[test]
fn camel_case_agent_responses() {
    round_trip::<ImportAgentResponse>(json!({"originalPath": "a", "targetPath": "b", "description": "c"}));
    round_trip::<ExportAgentsResponse>(json!({"zipPath": "a", "zipFile": "b", "zipDirectory": "c", "agentsDir": "d", "createdAt": "e"}));
    round_trip::<DeleteAgentResponse>(json!({"filePath": "x"}));
    round_trip::<DeleteAgentRequest>(json!({"file_path": "x"}));
    round_trip::<PushAgentResponse>(json!({"filepath": "f", "tag": "t", "digest": "d"}));
}

#[test]
fn sessions_list_entry() {
    round_trip::<SessionsResponse>(json!({
        "id": "s1", "title": "T", "created_at": "2025-01-01T00:00:00Z", "num_messages": 3,
        "input_tokens": 10, "output_tokens": 20, "working_dir": "/w", "streaming": true
    }));
    let v = encode(&SessionsResponse::default());
    assert!(v.get("working_dir").is_none() && v.get("streaming").is_none());
}

#[test]
fn session_response_omitempty() {
    let v = json!({
        "id": "s1", "title": "T", "created_at": "2025-01-01T00:00:00Z", "tools_approved": false,
        "input_tokens": 0, "output_tokens": 0
    });
    round_trip::<SessionResponse>(v);
    round_trip::<SessionResponse>(json!({
        "id": "s1", "title": "T", "created_at": "2025-01-01T00:00:00Z", "tools_approved": true,
        "safety_policy": "balanced", "input_tokens": 1, "output_tokens": 2, "working_dir": "/w",
        "cost": 0.5, "unpriced": true
    }));
}

#[test]
fn snapshot_keeps_null_messages_and_zero_cost() {
    let v = json!({
        "id": "s1", "title": "", "created_at": "2025-01-01T00:00:00Z", "messages": null,
        "tools_approved": false, "input_tokens": 0, "output_tokens": 0, "streaming": false,
        "last_event_seq": 0, "cost": 0.0
    });
    round_trip::<SessionSnapshotResponse>(v);
    round_trip::<SessionSnapshotResponse>(json!({
        "id": "s1", "title": "t", "title_version": 2, "title_source": "manual",
        "created_at": "2025-01-01T00:00:00Z", "working_dir": "/w", "messages": [],
        "tools_approved": true, "input_tokens": 1, "output_tokens": 2, "streaming": true,
        "agent": "root", "last_event_seq": 7, "cost": 1.5, "unpriced": true
    }));
}

#[test]
fn resume_and_elicitation_requests() {
    round_trip::<ResumeSessionRequest>(json!({"confirmation": "approve-tool", "tool_name": "shell"}));
    round_trip::<ResumeSessionRequest>(json!({"confirmation": "reject", "reason": "no"}));
    round_trip::<ResumeElicitationRequest>(json!({"action": "decline", "content": null}));
    round_trip::<ResumeElicitationRequest>(json!({"action": "accept", "content": {"a": 1}, "elicitation_id": "e1"}));
}

#[test]
fn followup_queue_status_and_ready() {
    round_trip::<FollowUpResponse>(json!({"status": "duplicate", "duplicate": true}));
    round_trip::<QueueDepthResponse>(json!({"steer": {"depth": 1, "capacity": 5}, "followup": {"depth": 0, "capacity": 5}}));
    round_trip::<ReadyResponse>(json!({"ready": true, "active_sessions": 2, "store_connected": true}));
    round_trip::<ReadyResponse>(json!({"ready": false, "active_sessions": 0, "store_connected": false, "toolset_health": "degraded", "latest_error": "x"}));
    round_trip::<HealthResponse>(json!({"status": "ok", "version": "dev"}));
}

#[test]
fn title_status_and_tokens() {
    round_trip::<UpdateSessionTitleResponse>(json!({"id": "s", "title": "t"}));
    round_trip::<UpdateSessionTitleResponse>(json!({"id": "s", "title": "t", "title_version": 3, "title_source": "auto"}));
    round_trip::<SessionStatusResponse>(json!({"id": "s", "title": "t", "streaming": false, "input_tokens": 0, "output_tokens": 0, "num_messages": 0}));
    round_trip::<UpdateSessionTokensRequest>(json!({"input_tokens": 1, "output_tokens": 2}));
    round_trip::<UpdateSessionTokensRequest>(json!({"input_tokens": 1, "output_tokens": 2, "cost": 0.25}));
}

#[test]
fn summaries_batches_and_run_agent() {
    round_trip::<AddSummaryRequest>(json!({"summary": "s"}));
    round_trip::<AddSummaryRequest>(json!({"summary": "s", "tokens": 3, "first_kept_entry": 3, "cost": 0.1, "unpriced": true, "model": "m"}));
    round_trip::<BatchDeleteSessionsResponse>(json!({"deleted_count": 1, "failed_count": 1, "failed_ids": ["x"]}));
    round_trip::<BatchExportSessionsRequest>(json!({"session_ids": ["a"], "format": "zip"}));
    round_trip::<BatchExportSessionsResponse>(json!({"export_format": "json", "data_url": "data:", "session_count": 1}));
    round_trip::<RunAgentRequest>(json!({"messages": [{"role": "user", "content": "hi"}], "model": "openai/gpt"}));
    round_trip::<RunAgentRequest>(json!({"messages": []}));
    round_trip::<SteerSessionRequest>(json!({"messages": [{"role": "user", "content": "go"}]}));
}

#[test]
fn permissions_requests() {
    round_trip::<UpdateSessionPermissionsRequest>(json!({"permissions": null}));
    round_trip::<UpdateSessionSafetyPolicyRequest>(json!({"safety_policy": "strict"}));
    round_trip::<ForkSessionRequest>(json!({"user_message_index": 2}));
    round_trip::<SetSessionStarredRequest>(json!({"starred": true}));
}

#[test]
fn malformed_input_is_rejected() {
    assert!(serde_json::from_str::<SessionsResponse>(r#"{"id": 1}"#).is_err());
    assert!(serde_json::from_str::<QueueDepthResponse>("[]").is_err());
    let r: ResumeSessionRequest = serde_json::from_str("{}").unwrap();
    assert_eq!(r.confirmation, "");
}
