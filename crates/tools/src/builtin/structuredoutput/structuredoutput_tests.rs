//! Port of `pkg/tools/builtin/structuredoutput/structuredoutput_test.go`
//! (7 test functions).
//!
//! Deviations from Go:
//! - `t.Run` subtests stay loops inside one test function (matching the Go
//!   table loops).
//! - `assert.JSONEq` → parse both sides and compare `serde_json::Value`s
//!   (semantic equality).
//! - Go's `def.Handler(ctx, call, NopRuntime)` → the handler's
//!   [`ToolHandler::call`] seam with `&NoopRuntime`.
//! - `New(nil)` ports as `new(None)` (the port takes an `Option`).

use super::*;
use pretty_assertions::assert_eq;
use ruagent_core::tools::NoopRuntime;
use serde_json::json;

/// `StructuredOutput.schema` is a `BTreeMap`; the Go tests build plain
/// `map[string]any` literals, so the port converts `json!` values.
fn schema_map(value: Value) -> std::collections::BTreeMap<String, Value> {
    serde_json::from_value(value).unwrap()
}

/// Go `personConfig`.
fn person_config() -> StructuredOutput {
    StructuredOutput {
        name: "person_info".into(),
        description: "Information about a person".into(),
        mode: "tool".into(),
        schema: serde_json::from_str(
            r#"{
                "type": "object",
                "properties": {
                    "name": {"type": "string"},
                    "age": {"type": "integer"}
                },
                "required": ["name", "age"],
                "additionalProperties": false
            }"#,
        )
        .unwrap(),
        ..Default::default()
    }
}

/// Go `TestNew_RejectsNilAndBadSchema`.
#[test]
fn new_rejects_nil_and_bad_schema() {
    let err = OutputTool::new(None).unwrap_err();
    assert!(!err.is_empty());

    let broken = StructuredOutput {
        name: "broken".into(),
        schema: schema_map(json!({"type": 42})),
        ..Default::default()
    };
    let err = OutputTool::new(Some(&broken)).unwrap_err();
    assert!(err.contains("schema"), "{err}");
}

/// Go `TestNew_OnlyLocalRefsAllowed`: pins the security contract — anything
/// but a same-document fragment (network, filesystem or cross-document
/// access) must be rejected before compilation ever sees the schema.
#[test]
fn new_only_local_refs_allowed() {
    let schema_with_ref = |ref_val: Value| {
        json!({
            "type": "object",
            "properties": {
                "a": {"$ref": ref_val},
            },
        })
    };

    let cases: Vec<(&str, Value, &str)> = vec![
        (
            "http ref rejected",
            json!("http://127.0.0.1:1/schema.json"),
            "non-local $ref",
        ),
        (
            "file ref rejected",
            json!("file:///etc/passwd"),
            "non-local $ref",
        ),
        (
            "relative document ref rejected",
            json!("other.json#"),
            "non-local $ref",
        ),
        (
            "non-string ref rejected",
            json!(42),
            "$ref must be a string",
        ),
    ];

    for (name, ref_val, want_err) in cases {
        let cfg = StructuredOutput {
            name: "refs".into(),
            schema: schema_map(schema_with_ref(ref_val)),
            ..Default::default()
        };
        let err = OutputTool::new(Some(&cfg)).unwrap_err();
        assert!(err.contains(want_err), "{name}: {err}");
    }
}

/// Go `TestNew_LocalRefIsAcceptedAndResolved`: same-document fragments stay
/// usable — a `#/$defs/...` ref compiles and enforces the referenced
/// subschema, including when nested inside arrays (allOf).
#[test]
fn new_local_ref_is_accepted_and_resolved() {
    let cfg = StructuredOutput {
        name: "local_refs".into(),
        schema: schema_map(json!({
            "type": "object",
            "$defs": {"answer": {"type": "string"}},
            "properties": {
                "answer": {
                    "allOf": [{"$ref": "#/$defs/answer"}],
                },
            },
            "required": ["answer"],
        })),
        ..Default::default()
    };
    let ot = OutputTool::new(Some(&cfg)).unwrap();

    let got = ot.validate(r#"{"answer":"hi"}"#).unwrap();
    assert_eq!(
        serde_json::from_str::<Value>(&got).unwrap(),
        json!({"answer":"hi"})
    );

    let err = ot.validate(r#"{"answer":42}"#).unwrap_err();
    assert!(err.contains("local_refs"), "{err}");
}

/// Go `TestNew_SchemaDrafts`.
#[test]
fn new_schema_drafts() {
    let cases: Vec<(&str, &str, &str)> = vec![
        ("no $schema", "", ""),
        ("draft-07", "http://json-schema.org/draft-07/schema#", ""),
        (
            "draft 2020-12",
            "https://json-schema.org/draft/2020-12/schema",
            "",
        ),
        (
            "draft-04 rejected at load",
            "http://json-schema.org/draft-04/schema#",
            "unsupported $schema",
        ),
    ];

    for (name, schema_uri, want_err) in cases {
        let mut schema = json!({
            "type": "object",
            "definitions": {"n": {"type": "integer"}},
            "properties": {"n": {"$ref": "#/definitions/n"}},
            "required": ["n"],
            "additionalProperties": false,
        });
        if !schema_uri.is_empty() {
            schema["$schema"] = json!(schema_uri);
        }
        let cfg = StructuredOutput {
            name: "drafts".into(),
            schema: schema_map(schema),
            ..Default::default()
        };
        let ot = match OutputTool::new(Some(&cfg)) {
            Ok(ot) => ot,
            Err(e) => {
                assert!(!want_err.is_empty(), "{name}: {e}");
                assert!(e.contains(want_err), "{name}: {e}");
                continue;
            }
        };
        assert!(want_err.is_empty(), "{name}: unexpected error");

        ot.validate(r#"{"n":1}"#).unwrap();
        let err = ot.validate(r#"{"n":1.5}"#).unwrap_err();
        assert!(err.contains("drafts"), "{name}: {err}");
        let err = ot.validate(r#"{"n":1,"x":2}"#).unwrap_err();
        assert!(err.contains("drafts"), "{name}: {err}");
    }
}

/// Go `TestDefinition_UsesConfiguredSchemaAsParameters`.
#[test]
fn definition_uses_configured_schema_as_parameters() {
    let cfg = person_config();
    let ot = Arc::new(OutputTool::new(Some(&cfg)).unwrap());

    let def = ot.definition();
    assert_eq!(def.name, TOOL_NAME);
    assert_eq!(def.category, "structured_output");
    assert!(def.description.contains(&cfg.name));
    assert!(def.description.contains(&cfg.description));
    assert!(def.handler.is_some());

    // Parameters must be exactly the configured schema object.
    assert_eq!(def.parameters, serde_json::to_value(&cfg.schema).unwrap());
}

/// Go `TestValidate`.
#[test]
fn validate() {
    let cfg = person_config();
    let ot = OutputTool::new(Some(&cfg)).unwrap();

    let cases: Vec<(&str, &str, Option<&str>, Option<&str>)> = vec![
        (
            "valid compacted",
            r#"{"name":"Ada","age":36}"#,
            Some(r#"{"name":"Ada","age":36}"#),
            None,
        ),
        (
            "valid is canonicalized",
            "{\n  \"name\": \"Ada\",\n  \"age\": 36\n}",
            Some(r#"{"name":"Ada","age":36}"#),
            None,
        ),
        (
            "empty arguments fail required",
            "",
            None,
            Some("person_info"),
        ),
        (
            "invalid JSON",
            r#"{"name": "Ada","#,
            None,
            Some("not valid JSON"),
        ),
        (
            "schema violation names the field",
            r#"{"name":"Ada","age":"old"}"#,
            None,
            Some("age"),
        ),
        (
            "additional property rejected",
            r#"{"name":"Ada","age":36,"extra":true}"#,
            None,
            Some("person_info"),
        ),
    ];

    for (name, input, want, want_err) in cases {
        match ot.validate(input) {
            Ok(got) => {
                assert!(want_err.is_none(), "{name}: unexpected error row");
                let want = want.unwrap_or_else(|| panic!("{name}: no expected output"));
                assert_eq!(got, want);
            }
            Err(e) => {
                let want_err = want_err.unwrap_or_else(|| panic!("{name}: unexpected error {e}"));
                assert!(e.contains(want_err), "{name}: {e}");
            }
        }
    }
}

/// Go `TestHandler_ReturnsErrorResultInsteadOfError`.
#[tokio::test]
async fn handler_returns_error_result_instead_of_error() {
    let cfg = person_config();
    let ot = Arc::new(OutputTool::new(Some(&cfg)).unwrap());
    let def = ot.definition();
    let handler = def.handler.clone().unwrap();

    let call = ToolCall {
        id: "call_1".into(),
        function: ruagent_core::tools::FunctionCall {
            name: TOOL_NAME.into(),
            arguments: r#"{"name":"Ada"}"#.into(),
        },
        ..Default::default()
    };
    let res = handler
        .call(&Context::background(), &call, &NoopRuntime)
        .await
        .unwrap();
    assert!(res.is_error);
    assert!(
        res.output.contains("Structured output rejected"),
        "{}",
        res.output
    );
    assert!(res.output.contains(TOOL_NAME), "{}", res.output);

    let call = ToolCall {
        id: "call_2".into(),
        function: ruagent_core::tools::FunctionCall {
            name: TOOL_NAME.into(),
            arguments: " {\"name\":\"Ada\", \"age\": 36} ".into(),
        },
        ..Default::default()
    };
    let res = handler
        .call(&Context::background(), &call, &NoopRuntime)
        .await
        .unwrap();
    assert!(!res.is_error, "{}", res.output);
    assert_eq!(
        serde_json::from_str::<Value>(&res.output).unwrap(),
        json!({"name":"Ada","age":36})
    );
    // Handler output must be compacted (no whitespace outside strings).
    let reparsed =
        serde_json::to_string(&serde_json::from_str::<Value>(&res.output).unwrap()).unwrap();
    assert_eq!(reparsed, res.output, "handler output must be compacted");
}
