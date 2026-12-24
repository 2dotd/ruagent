//! Port of `pkg/hooks/tool_documents_json_test.go`.

use ruagent_core::tools::DocumentContent;
use serde_json::json;

use crate::executor::{aggregate, rewritten_input, HookRun};
use crate::protocol::parse_stdout_json;
use crate::types::{EventType, HookSpecificOutput, Input, Output};

/// Go TestToolDocumentsJSONRoundTripDistinguishesNilFromEmpty: `None` leaves
/// attachments unchanged and is omitted; `Some(vec![])` removes them all and
/// must survive marshaling, parsing, the pipeline and aggregation.
#[test]
fn tool_documents_json_round_trip_distinguishes_nil_from_empty() {
    let encoded = serde_json::to_string(&Output {
        hook_specific_output: Some(HookSpecificOutput::default()),
        ..Default::default()
    })
    .unwrap();
    assert!(!encoded.contains("updated_tool_documents"), "{encoded}");

    let encoded = serde_json::to_value(Output {
        hook_specific_output: Some(HookSpecificOutput {
            updated_tool_documents: Some(Vec::new()),
            ..Default::default()
        }),
        ..Default::default()
    })
    .unwrap();
    assert_eq!(encoded, json!({"hook_specific_output": {"updated_tool_documents": []}}));

    let omitted: Output = serde_json::from_str(r#"{"hook_specific_output":{}}"#).unwrap();
    let omitted = omitted.hook_specific_output.expect("hook_specific_output");
    assert!(omitted.updated_tool_documents.is_none());

    let cleared = parse_stdout_json(r#"{"hook_specific_output":{"updated_tool_documents":[]}}"#, false)
        .unwrap()
        .expect("output");
    let hso = cleared.hook_specific_output.clone().expect("hook_specific_output");
    assert_eq!(hso.updated_tool_documents, Some(Vec::new()));

    let input = Input {
        tool_documents: vec![DocumentContent {
            name: "notes.md".into(),
            text: "hello".into(),
            ..Default::default()
        }],
        ..Default::default()
    };
    let rewritten = rewritten_input(&input, &EventType::TOOL_RESPONSE_TRANSFORM, &hso).expect("changed");
    assert!(rewritten.tool_documents.is_empty());

    let result = aggregate(&[HookRun::output(cleared)], &EventType::TOOL_RESPONSE_TRANSFORM);
    assert_eq!(
        result.updated_tool_documents,
        Some(Vec::new()),
        "an explicit clear must not be conflated with nil"
    );
}
