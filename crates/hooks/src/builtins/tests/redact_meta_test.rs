//! Port of `redact_meta_test.go`. `filesystem.NewEditFileMeta` is not
//! ported, so the metadata is a hand-built JSON value of the same shape
//! (path plus diff hunks carrying the secret).

use serde_json::json;

use super::redact_secrets_test::fake_github_pat;
use super::support::*;
use crate::builtins::redact_secrets::redact_secrets;
use crate::portcullis::MARKER;
use crate::types::{EventType, Input};

#[test]
fn redact_secrets_result_metadata() {
    let secret = fake_github_pat();
    let meta = json!({
        "path": "config.txt",
        "hunks": [{
            "old_start": 1, "old_lines": 2, "new_start": 1, "new_lines": 2,
            "lines": [format!(" token={secret}"), "-old", "+new"],
        }],
    });
        let input = Input {
        hook_event_name: EventType::TOOL_RESPONSE_TRANSFORM,
        tool_response: Some(json!("edited")),
        tool_result_meta: Some(meta.clone()),
        ..Default::default()
    };
    let out = redact_secrets(&ctx(), &input, &[]).unwrap().unwrap();
    let data = serde_json::to_string(&out).unwrap();
    assert!(!data.contains(&secret));
    assert!(data.contains(MARKER));
    let hso = out.hook_specific_output.unwrap();
    assert!(hso.updated_tool_response.is_none(), "clean text should not need a rewrite");
    let updated = hso.updated_tool_result_meta.expect("metadata rewrite");
    assert_eq!(
        updated["hunks"].as_array().unwrap().len(),
        meta["hunks"].as_array().unwrap().len()
    );
    let original = serde_json::to_string(&input).unwrap();
    assert!(original.contains(&secret), "redaction must not mutate caller-owned data");
}

// Go `TestRedactSecretsUnserializableResultMetadataFailsClosed` feeds a
// `chan int`; a serde_json::Value is always serializable, so the case
// cannot be constructed in Rust.

#[test]
fn redact_secrets_result_metadata_before_llm_call() {
    let secret = fake_github_pat();
    let meta = json!({"path": "config.txt", "hunks": [{"lines": [format!(" token={secret}")]}]});
    let input = Input {
        hook_event_name: EventType::BEFORE_LLM_CALL,
        messages: vec![ruagent_core::chat::Message {
            content: "edited".into(),
            tool_result_meta: Some(meta),
            ..Default::default()
        }],
        ..Default::default()
    };
    let out = redact_secrets(&ctx(), &input, &[]).unwrap().unwrap();
    let data = serde_json::to_string(&out).unwrap();
    assert!(!data.contains(&secret));
    assert!(data.contains(MARKER));
    assert_eq!(out.hook_specific_output.unwrap().updated_messages.unwrap().len(), 1);
    assert!(serde_json::to_string(&input).unwrap().contains(&secret));
}