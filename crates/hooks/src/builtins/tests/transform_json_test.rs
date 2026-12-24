//! Port of `transform_json_test.go`.

use std::sync::Arc;

use serde_json::{json, Value};

use super::support::*;
use crate::builtins::TRANSFORM_JSON;
use crate::config::{Config, Hook, MatcherConfig, HOOK_TYPE_BUILTIN};
use crate::executor::Executor;
use crate::types::{EventType, Input};

fn transform(response: Option<Value>) -> Input {
    Input {
        hook_event_name: EventType::TOOL_RESPONSE_TRANSFORM,
        tool_response: response,
        ..Default::default()
    }
}

#[tokio::test]
async fn transform_json() {
    let f = lookup(TRANSFORM_JSON);
    let cases: [(&str, &str, &str, &[&str]); 7] = [
        (
            "selected fields",
            r#"{"name":"squirtle","types":[{"slot":1,"type":{"name":"water"}}],"stats":[{"base_stat":44}],"sprites":{}}"#,
            r#"{"name":"squirtle","stats":[{"base_stat":44}],"types":[{"slot":1,"type":{"name":"water"}}]}"#,
            &["name", "types", "stats"],
        ),
        ("missing fields", r#"{"name":"squirtle"}"#, r#"{"name":"squirtle"}"#, &["name", "stats"]),
        ("no matching fields", r#"{"id":7}"#, "{}", &["name"]),
        (
            "empty values",
            r#"{"null":null,"array":[],"object":{},"string":""}"#,
            r#"{"array":[],"null":null,"object":{},"string":""}"#,
            &["null", "array", "object", "string"],
        ),
        (
            "numbers unchanged",
            r#"{"id":9007199254740993,"stat":44.0}"#,
            r#"{"id":9007199254740993,"stat":44.0}"#,
            &["id", "stat"],
        ),
        ("literal keys", r#"{"a.b":1,"other":2}"#, r#"{"a.b":1}"#, &["a.b"]),
        ("duplicate selection", r#"{"name":"squirtle"}"#, r#"{"name":"squirtle"}"#, &["name", "name"]),
    ];
    for (name, raw, want, args) in cases {
        let out = call(&f, transform(Some(json!(raw))), args)
            .await
            .unwrap_or_else(|e| panic!("{name}: {e}"))
            .unwrap_or_else(|| panic!("{name}: want output"));
        let hso = out.hook_specific_output.unwrap();
        assert_eq!(hso.hook_event_name, EventType::TOOL_RESPONSE_TRANSFORM, "{name}");
        assert_eq!(hso.updated_tool_response.as_deref(), Some(want), "{name}");
    }
}

#[tokio::test]
async fn transform_json_errors() {
    let f = lookup(TRANSFORM_JSON);
    for raw in [
        None,
        Some(json!(42)),
        Some(json!("truncated")),
        Some(json!("null")),
        Some(json!("[]")),
        Some(json!(r#""text""#)),
        Some(json!("{} {}")),
    ] {
        let res = call(&f, transform(raw.clone()), &["name"]).await;
        assert!(res.is_err(), "{raw:?}: {res:?}");
    }
}

#[tokio::test]
async fn transform_json_noop() {
    let f = lookup(TRANSFORM_JSON);
    // Go's nil-input row is not representable in Rust.
    for input in [
        Input::default(),
        Input {
            hook_event_name: EventType::POST_TOOL_USE,
            ..Default::default()
        },
        Input {
            hook_event_name: EventType::TOOL_RESPONSE_TRANSFORM,
            tool_error: true,
            ..Default::default()
        },
    ] {
        assert!(call(&f, input.clone(), &["name"]).await.unwrap().is_none(), "{input:?}");
    }
    assert!(call(&f, transform(None), &[]).await.unwrap().is_none());
}

#[tokio::test]
async fn transform_json_pipeline() {
    let hook = |args: &[&str]| Hook {
        r#type: HOOK_TYPE_BUILTIN.into(),
        command: TRANSFORM_JSON.into(),
        args: args.iter().map(|s| s.to_string()).collect(),
        ..Default::default()
    };
    let cfg = Config {
        tool_response_transform: vec![MatcherConfig {
            matcher: "pokemon_retrieve".into(),
            hooks: vec![hook(&["name", "stats"]), hook(&["name"])].into(),
            ..Default::default()
        }]
        .into(),
        ..Default::default()
    };
    let exec = Executor::with_registry(Some(&cfg), "", None, Some(Arc::new(registry())));
    let mut input = Input {
        tool_name: "pokemon_retrieve".into(),
        tool_response: Some(json!(r#"{"name":"squirtle","stats":[],"unused":true}"#)),
        ..Default::default()
    };
    let ev = EventType::TOOL_RESPONSE_TRANSFORM;
    let result = exec.dispatch(&ctx(), &ev, &mut input).await.unwrap();
    let updated: Value = serde_json::from_str(&result.updated_tool_response.unwrap()).unwrap();
    assert_eq!(updated, json!({"name": "squirtle"}));

    input.tool_name = "other".into();
    let result = exec.dispatch(&ctx(), &ev, &mut input).await.unwrap();
    assert!(result.updated_tool_response.is_none());

    input.tool_name = "pokemon_retrieve".into();
    input.tool_response = Some(json!("truncated"));
    let result = exec.dispatch(&ctx(), &ev, &mut input).await.unwrap();
    assert!(result.updated_tool_response.is_none());
    assert_eq!(input.tool_response, Some(json!("truncated")));
}
