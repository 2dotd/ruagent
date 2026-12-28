//! Port of `pkg/tools/builtin/random/random_test.go`.

use ruagent_core::context::Context;
use ruagent_core::schema::schema_to_map;
use ruagent_core::tools::{FunctionCall, NoopRuntime, ToolCall};

use super::*;

/// Go `TestRandomIntBounds`.
#[tokio::test]
async fn test_random_int_bounds() {
    let cases: [(&str, i64, i64); 13] = [
        ("dice", 1, 6),
        ("negative", -20, -10),
        ("mixed", -10, 10),
        ("zero", 0, 0),
        ("equal positive", 42, 42),
        ("equal negative", -42, -42),
        ("minimum singleton", i64::MIN, i64::MIN),
        ("maximum singleton", i64::MAX, i64::MAX),
        ("near minimum", i64::MIN, i64::MIN + 1),
        ("near maximum", i64::MAX - 1, i64::MAX),
        ("large positive", 0, i64::MAX),
        ("large negative", i64::MIN, 0),
        ("full range", i64::MIN, i64::MAX),
    ];

    for (name, min, max) in cases {
        for _ in 0..100 {
            let result = call_tool(Args {
                min: Some(min),
                max: Some(max),
            });
            assert!(!result.is_error, "{name}");
            let value: i64 = result.output.parse().expect("output parses as int64");
            assert!(value >= min, "{name}: {value} < {min}");
            assert!(value <= max, "{name}: {value} > {max}");
        }
    }
}

async fn call_handler(args: &str) -> (Option<ruagent_core::tools::ToolCallResult>, Option<ruagent_core::Error>) {
    let all_tools = RandomToolSet::new().tools(&Context::background()).await.unwrap();
    assert_eq!(all_tools.len(), 1);
    let call = ToolCall {
        function: FunctionCall {
            name: TOOL_NAME_RANDOM_INT.into(),
            arguments: args.into(),
        },
        ..Default::default()
    };
    match all_tools[0]
        .handler
        .as_ref()
        .unwrap()
        .call(&Context::background(), &call, &NoopRuntime)
        .await
    {
        Ok(result) => (Some(result), None),
        Err(e) => (None, Some(e)),
    }
}

/// Go `TestRandomIntHandler`.
#[tokio::test]
async fn test_random_int_handler() {
    let cases: [(&str, &str, &str, bool); 10] = [
        ("equal bounds", r#"{"min":42,"max":42}"#, "42", false),
        ("explicit zero bounds", r#"{"min":0,"max":0}"#, "0", false),
        (
            "reversed bounds",
            r#"{"min":6,"max":1}"#,
            "min must be less than or equal to max",
            true,
        ),
        (
            "reversed extreme bounds",
            r#"{"min":9223372036854775807,"max":-9223372036854775808}"#,
            "min must be less than or equal to max",
            true,
        ),
        (
            "missing min",
            r#"{"max":6}"#,
            "min and max are required",
            true,
        ),
        (
            "missing max",
            r#"{"min":1}"#,
            "min and max are required",
            true,
        ),
        (
            "missing both",
            "{}",
            "min and max are required",
            true,
        ),
        ("empty arguments", "", "min and max are required", true),
        (
            "null min",
            r#"{"min":null,"max":6}"#,
            "min and max are required",
            true,
        ),
        (
            "null max",
            r#"{"min":1,"max":null}"#,
            "min and max are required",
            true,
        ),
    ];

    for (name, args, want, is_error) in cases {
        let (result, err) = call_handler(args).await;
        assert!(err.is_none(), "{name}: {err:?}");
        let result = result.expect("result");
        assert_eq!(result.is_error, is_error, "{name}");
        assert_eq!(result.output, want, "{name}");
    }
}

/// Go `TestRandomIntRejectsInvalidJSON`.
#[tokio::test]
async fn test_random_int_rejects_invalid_json() {
    for args in [
        r#"{"min":1.5,"max":6}"#,
        r#"{"min":1,"max":6.5}"#,
        r#"{"min":-9223372036854775809,"max":0}"#,
        r#"{"min":0,"max":9223372036854775808}"#,
        r#"{"min":"one","max":6}"#,
        r#"{"min":1,"max":"#,
    ] {
        let (result, err) = call_handler(args).await;
        assert!(result.is_none(), "{args}: expected no result");
        assert!(err.is_some(), "{args}: expected an error");
    }
}

/// Go `TestRandomIntToolDefinition`.
#[tokio::test]
async fn test_random_int_tool_definition() {
    let ts = RandomToolSet::create().unwrap();
    let all_tools = ts.tools(&Context::background()).await.unwrap();
    assert_eq!(all_tools.len(), 1);
    let tool = &all_tools[0];
    assert_eq!(tool.name, TOOL_NAME_RANDOM_INT);
    assert_eq!(tool.category, "random");
    assert_eq!(tool.annotations.read_only_hint, Some(true));
    assert!(tool.allow_repeated_calls);
    assert!(tool.handler.is_some());

    let params = schema_to_map(&tool.parameters).unwrap();
    assert_eq!(params["type"], json!("object"));
    let mut required: Vec<String> = params["required"]
        .as_array()
        .unwrap()
        .iter()
        .map(|v| v.as_str().unwrap().to_string())
        .collect();
    required.sort();
    assert_eq!(required, vec!["max".to_string(), "min".to_string()]);
    let props = params["properties"].as_object().unwrap();
    // Go's SchemaToMap strips "null" from required fields' types
    // (stripNullFromRequiredTypes), so the wire shape is plain "integer".
    for name in ["min", "max"] {
        let prop = props[name].as_object().unwrap();
        assert_eq!(prop["type"], json!("integer"), "{name}");
    }

    let output = schema_to_map(&tool.output_schema).unwrap();
    assert_eq!(output["type"], json!("integer"));
}
