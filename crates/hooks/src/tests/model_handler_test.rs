//! Port of `pkg/hooks/model_handler_test.go` and `model_prompt_off_test.go`.
// Most tests build a handler, which needs templates.
#![cfg_attr(not(feature = "hook-templates"), allow(unused))]

use std::sync::Arc;

use ruagent_config::latest::StructuredOutput;
use serde_json::json;

use super::helpers::*;
use crate::config::{Hook, HOOK_TYPE_MODEL};
use crate::handler::{HandlerEnv, HandlerResult};
use crate::model_handler::{
    lookup_schema, lookup_shape, new_model_factory, pre_tool_use_decision_shape, register_response_schema,
    register_response_shape, ModelClient, SHAPE_PRE_TOOL_USE_DECISION,
};
use crate::types::{Decision, EventType, Input, Output};

fn model_hook(prompt: &str) -> Hook {
    Hook {
        r#type: HOOK_TYPE_MODEL.into(),
        model: "openai/gpt-4o-mini".into(),
        prompt: prompt.into(),
        ..Default::default()
    }
}

fn client_of(c: &Arc<FakeClient>) -> Option<Arc<dyn ModelClient>> {
    Some(c.clone() as Arc<dyn ModelClient>)
}

/// Go `runModelHook`: build via the factory, run once.
async fn run_model_hook(
    client: Option<Arc<dyn ModelClient>>,
    hook: &Hook,
    input: &Input,
) -> anyhow::Result<HandlerResult> {
    let handler = new_model_factory(client)(&HandlerEnv::default(), hook)?;
    handler.run(&ctx(), &input.to_json().unwrap()).await
}

fn event_input(event: EventType) -> Input {
    Input {
        hook_event_name: event,
        ..Default::default()
    }
}

fn factory_err(hook: &Hook) -> String {
    match new_model_factory(client_of(&FakeClient::replying("")))(&HandlerEnv::default(), hook) {
        Ok(_) => panic!("expected a factory error"),
        Err(e) => format!("{e:#}"),
    }
}

#[test]
fn new_model_factory_rejects_missing_fields() {
    let missing_model = Hook {
        model: String::new(),
        ..model_hook("hi")
    };
    let missing_prompt = model_hook("");
    for (name, hook, want) in [
        ("missing model", missing_model, "non-empty model"),
        ("missing prompt", missing_prompt, "non-empty prompt"),
    ] {
        let err = factory_err(&hook);
        assert!(err.contains(want), "{name}: {err}");
    }
}

#[cfg(feature = "hook-templates")]
#[test]
fn new_model_factory_rejects_bad_template() {
    let err = factory_err(&model_hook("{{ .ToolName "));
    assert!(err.contains("parse prompt template"), "{err}");
}

#[test]
fn new_model_factory_rejects_unknown_schema() {
    let err = factory_err(&Hook {
        schema: "no_such_shape".into(),
        ..model_hook("hi")
    });
    assert!(err.contains("unknown schema"), "{err}");
}

#[cfg(feature = "hook-templates")]
#[tokio::test]
async fn model_handler_renders_prompt_and_forwards_context() {
    let client = FakeClient::replying("Be careful with /etc.");
    let input = Input {
        hook_event_name: EventType::TURN_START,
        tool_name: "shell".into(),
        tool_input: json!({"cmd": "ls"}).as_object().unwrap().clone(),
        ..Default::default()
    };
    let res = run_model_hook(
        client_of(&client),
        &model_hook("Tool: {{ .ToolName }}\nArgs: {{ .ToolInput | toJSON }}"),
        &input,
    )
    .await
    .unwrap();
    let hso = res.output.unwrap().hook_specific_output.unwrap();
    assert_eq!(
        hso.hook_event_name,
        EventType::TURN_START,
        "default shape must echo the input event so the executor routes the context correctly"
    );
    assert_eq!(hso.additional_context, "Be careful with /etc.");

    let seen = client.seen();
    assert_eq!(seen.model, "openai/gpt-4o-mini");
    assert!(seen.user.contains("Tool: shell"), "{}", seen.user);
    assert!(seen.user.contains(r#""cmd":"ls""#), "{}", seen.user);
    assert!(
        seen.schema.is_none(),
        "default (free-form) shape must NOT request structured output"
    );
}

#[cfg(feature = "hook-templates")]
#[tokio::test]
async fn model_handler_forwards_structured_output_schema() {
    let client = FakeClient::replying(r#"{"decision":"allow","reason":"safe"}"#);
    let input = Input {
        tool_name: "shell".into(),
        ..event_input(EventType::PRE_TOOL_USE)
    };
    let hook = Hook {
        schema: SHAPE_PRE_TOOL_USE_DECISION.into(),
        ..model_hook("Judge: {{ .ToolName }}")
    };
    run_model_hook(client_of(&client), &hook, &input).await.unwrap();
    let schema = client
        .seen()
        .schema
        .expect("named schema must be forwarded to the ModelClient");
    assert_eq!(schema.name, "pre_tool_use_decision");
    assert!(schema.strict);
}

#[cfg(feature = "hook-templates")]
#[tokio::test]
async fn model_handler_propagates_client_errors() {
    let err = run_model_hook(
        client_of(&FakeClient::failing("rate limit")),
        &model_hook("hi"),
        &event_input(EventType::TURN_START),
    )
    .await
    .unwrap_err();
    assert!(format!("{err:#}").contains("rate limit"), "{err:#}");
}

#[test]
fn pre_tool_use_decision_shape_table() {
    let cases = [
        ("clean allow", r#"{"decision":"allow","reason":"safe"}"#, Some(Decision::ALLOW)),
        ("clean deny", r#"{"decision":"deny","reason":"rm -rf"}"#, Some(Decision::DENY)),
        ("clean ask", r#"{"decision":"ask","reason":"unclear"}"#, Some(Decision::ASK)),
        ("uppercase ALLOW", r#"{"decision":"ALLOW","reason":"x"}"#, Some(Decision::ALLOW)),
        (
            "json in fence",
            "```json\n{\"decision\":\"ask\",\"reason\":\"x\"}\n```",
            Some(Decision::ASK),
        ),
        (
            "json with prose",
            "Sure!\n{\"decision\":\"deny\",\"reason\":\"x\"}\nhope this helps",
            Some(Decision::DENY),
        ),
        ("empty", "", None),
        ("no json", "I refuse to answer.", None),
        ("bad decision", r#"{"decision":"maybe","reason":"x"}"#, None),
        ("not json", "{decision: allow}", None),
    ];
    let input = event_input(EventType::PRE_TOOL_USE);
    for (name, raw, want) in cases {
        let got = pre_tool_use_decision_shape(raw, Some(&input));
        let Some(verdict) = want else {
            assert!(got.is_err(), "{name}: the executor relies on this error to fail closed");
            continue;
        };
        let out = got.unwrap().expect(name);
        let hso = out.hook_specific_output.as_ref().expect(name);
        assert_eq!(hso.hook_event_name, EventType::PRE_TOOL_USE, "{name}");
        assert_eq!(hso.permission_decision, verdict, "{name}");
        assert!(
            !hso.permission_decision_reason.is_empty(),
            "{name}: shape must always populate a reason (default 'no reason provided')"
        );
        assert!(
            out.system_message.contains(verdict.as_str()),
            "{name}: system_message must surface the verdict to the UI"
        );
    }
}

#[test]
fn pre_tool_use_decision_shape_is_registered() {
    assert!(
        lookup_shape(SHAPE_PRE_TOOL_USE_DECISION).is_some(),
        "{SHAPE_PRE_TOOL_USE_DECISION:?} must be auto-registered"
    );
    let schema = lookup_schema(SHAPE_PRE_TOOL_USE_DECISION)
        .expect("well-known shape must have a paired structured-output schema");
    assert!(schema.strict);
}

#[test]
fn lookup_shape_default() {
    assert!(lookup_shape("").is_some());
    assert!(
        lookup_schema("").is_none(),
        "default shape must NOT request structured output"
    );
}

#[test]
fn register_response_shape_rejects_bad_input() {
    assert!(register_response_shape("", Arc::new(|_, _| Ok(None))).is_err());
    // Go also rejects a nil shape; a Rust ResponseShape cannot be null.
    assert!(register_response_schema(
        "",
        Some(StructuredOutput {
            name: "x".into(),
            ..Default::default()
        })
    )
    .is_err());
}

#[cfg(feature = "hook-templates")]
#[tokio::test]
async fn register_response_shape_round_trip() {
    const NAME: &str = "test_round_trip_shape";
    register_response_shape(
        NAME,
        Arc::new(|raw: &str, input: Option<&Input>| {
            let event = input.map(|i| i.hook_event_name.clone()).unwrap_or_default();
            Ok(Output::additional_context(event, format!("shape saw: {raw}")))
        }),
    )
    .unwrap();
    register_response_schema(
        NAME,
        Some(StructuredOutput {
            name: NAME.into(),
            strict: true,
            ..Default::default()
        }),
    )
    .unwrap();

    let client = FakeClient::replying("hello");
    let hook = Hook {
        schema: NAME.into(),
        ..model_hook("hi")
    };
    let res = run_model_hook(client_of(&client), &hook, &event_input(EventType::TURN_START))
        .await
        .unwrap();
    let hso = res.output.unwrap().hook_specific_output.unwrap();
    assert_eq!(hso.additional_context, "shape saw: hello");
    let schema = client
        .seen()
        .schema
        .expect("registered schema must be threaded to the ModelClient");
    assert_eq!(schema.name, NAME);
}

#[cfg(feature = "hook-templates")]
#[tokio::test]
async fn nil_model_client_fails_at_first_dispatch() {
    let err = run_model_hook(None, &model_hook("hi"), &event_input(EventType::TURN_START))
        .await
        .unwrap_err();
    assert!(format!("{err:#}").contains("no ModelClient configured"), "{err:#}");
}

#[cfg(feature = "hook-templates")]
#[tokio::test]
async fn prompt_template_truncate_helper() {
    let client = FakeClient::replying("ok");
    let input = Input {
        cwd: "a".repeat(50),
        ..event_input(EventType::TURN_START)
    };
    run_model_hook(client_of(&client), &model_hook("cwd: {{ truncate 16 .Cwd }}"), &input)
        .await
        .unwrap();
    let user = client.seen().user;
    assert!(user.contains("cwd: aaaaaaaaaaaaaaaa\u{2026}"), "{user}");
}

/// Go `model_prompt_off_test.go` (build tag docker_agent_no_hook_templates).
#[cfg(not(feature = "hook-templates"))]
#[test]
fn model_hook_templates_disabled() {
    let err = match new_model_factory(None)(
        &HandlerEnv::default(),
        &Hook {
            model: "openai/gpt-4o".into(),
            ..model_hook("hi")
        },
    ) {
        Ok(_) => panic!("expected ERR_HOOK_TEMPLATES_DISABLED"),
        Err(e) => format!("{e:#}"),
    };
    assert!(err.contains(crate::config::ERR_HOOK_TEMPLATES_DISABLED), "{err}");
}
