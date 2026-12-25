//! Port of `pkg/hooks/result_meta_test.go` and `result_meta_null_test.go`.

use serde_json::{json, Value};

use super::helpers::*;
use crate::executor::{aggregate, rewritten_input, Executor, HookRun};
use crate::protocol::parse_stdout_json;
use crate::types::{EventType, HookSpecificOutput, Input, Output};

#[tokio::test(start_paused = true)]
async fn pipeline_result_metadata_composes_independently_of_text() {
    let registry = registry_with("metadata", |_, _, _| {
        Ok(Some(Output {
            hook_specific_output: Some(HookSpecificOutput {
                updated_tool_result_meta: Some(json!({"context": "redacted"})),
                ..Default::default()
            }),
            ..Default::default()
        }))
    });
    register(&registry, "text", |_, input, _| {
        assert_eq!(input.tool_result_meta, Some(json!({"context": "redacted"})));
        Ok(Some(Output {
            hook_specific_output: Some(HookSpecificOutput {
                updated_tool_response: Some("rewritten".into()),
                ..Default::default()
            }),
            ..Default::default()
        }))
    });
    let cfg = config_with_hooks(
        &EventType::TOOL_RESPONSE_TRANSFORM,
        vec![builtin("metadata", &[]), builtin("text", &[])],
    );
    let dir = tempfile::tempdir().unwrap();
    let exec = Executor::with_registry(Some(&cfg), dir.path().to_str().unwrap(), None, Some(registry));
    let mut input = Input {
        tool_response: Some(json!("original")),
        tool_result_meta: Some(json!({"context": "secret"})),
        ..Default::default()
    };
    let r = exec
        .dispatch(&ctx(), &EventType::TOOL_RESPONSE_TRANSFORM, &mut input)
        .await
        .unwrap();
    assert_eq!(r.updated_tool_result_meta, Some(json!({"context": "redacted"})));
    assert_eq!(r.updated_tool_response.as_deref(), Some("rewritten"));
    assert_eq!(input.tool_result_meta, Some(json!({"context": "secret"})));
}

#[test]
fn parse_stdout_json_metadata_presence() {
    for strict in [false, true] {
        for (name, output, expected, present) in [
            ("omitted", r#"{"hook_specific_output":{}}"#, "", false),
            (
                "null",
                r#"{"hook_specific_output":{"updated_tool_result_meta":null}}"#,
                "null",
                true,
            ),
            (
                "object",
                r#"{"hook_specific_output":{"updated_tool_result_meta":{"safe":true}}}"#,
                r#"{"safe":true}"#,
                true,
            ),
        ] {
            let label = format!("{name}/{}", if strict { "strict" } else { "lenient" });
            let out = parse_stdout_json(output, strict).unwrap().unwrap();
            let hso = out.hook_specific_output.clone().unwrap();
            let meta = hso.updated_tool_result_meta.clone();
            assert_eq!(meta.is_some(), present, "{label}");
            let raw = meta.as_ref().map(|m| m.to_string()).unwrap_or_default();
            assert_eq!(raw, expected, "{label}");

            let input = Input {
                tool_result_meta: Some(json!({"secret": "original"})),
                ..Default::default()
            };
            let rewritten = rewritten_input(&input, &EventType::TOOL_RESPONSE_TRANSFORM, &hso);
            assert_eq!(rewritten.is_some(), present, "{label}");
            let result = aggregate(&[HookRun::output(out)], &EventType::TOOL_RESPONSE_TRANSFORM);
            assert_eq!(result.updated_tool_result_meta, meta, "{label}");
            let rewritten_meta = rewritten.map_or(input.tool_result_meta.clone(), |r| r.tool_result_meta);
            // Go keeps RawMessage("null") on the rewritten input; Rust clears to
            // None, which serializes the same way for the next hook (omitted).
            let want = match meta {
                Some(Value::Null) => None,
                Some(m) => Some(m),
                None => input.tool_result_meta.clone(),
            };
            assert_eq!(rewritten_meta, want, "{label}");
        }
    }
}
