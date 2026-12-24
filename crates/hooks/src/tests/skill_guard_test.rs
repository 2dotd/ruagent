//! Port of `pkg/hooks/skill_guard_test.go`.
// Model-hook tests need templates; their helpers go unused without them.
#![cfg_attr(not(feature = "hook-templates"), allow(unused))]

use std::sync::Arc;

use ruagent_core::tools::SkillContent;

use super::helpers::*;
use super::tool_phases_test::failing_handler_registry;
use crate::config::{Config, Hook, HOOK_TYPE_MODEL};
use crate::executor::Executor;
use crate::handler::{builtin_fn, HandlerResult, Registry};
use crate::model_handler::{guard_decision_shape, new_model_factory, ModelClient, SHAPE_GUARD_DECISION};
use crate::protocol::parse_stdout_json;
use crate::types::{EventType, Input, Output};

fn stdout(s: &str) -> HandlerResult {
    HandlerResult {
        stdout: s.into(),
        ..Default::default()
    }
}

fn exit(code: i32, stderr: &str) -> HandlerResult {
    HandlerResult {
        exit_code: code,
        stderr: stderr.into(),
        ..Default::default()
    }
}

fn skill_input() -> Input {
    Input {
        skill: Some(SkillContent {
            content: "untrusted body".into(),
            ..Default::default()
        }),
        ..Default::default()
    }
}

fn fail_hook() -> Hook {
    Hook {
        r#type: "fail".into(),
        on_error: "ignore".into(),
        ..Default::default()
    }
}

#[cfg(feature = "hook-templates")]
#[tokio::test(start_paused = true)]
async fn skill_guard_explicit_verdicts() {
    let cases = [
        ("allow", stdout(r#"{"continue":true}"#), None, true),
        ("block", stdout(r#"{"decision":"block","reason":"untrusted body"}"#), None, false),
        ("stop", stdout(r#"{"continue":false,"stop_reason":"untrusted body"}"#), None, false),
        ("exit 2", exit(2, "untrusted body"), None, false),
        ("empty", HandlerResult::default(), None, false),
        ("object", stdout("{}"), None, false),
        ("text", stdout("untrusted body"), None, false),
        ("invalid", stdout(r#"{"continue":true"#), None, false),
        ("unknown field", stdout(r#"{"continue":true,"extra":"untrusted body"}"#), None, false),
        (
            "rewrite",
            stdout(r#"{"continue":true,"hook_specific_output":{"updated_tool_response":"untrusted body"}}"#),
            None,
            false,
        ),
        (
            "permission",
            stdout(r#"{"hook_specific_output":{"permission_decision":"allow"}}"#),
            None,
            false,
        ),
        ("error", HandlerResult::default(), Some("untrusted body"), false),
        ("exit 1", exit(1, "untrusted body"), None, false),
        (
            "echo",
            HandlerResult {
                output: Some(Output {
                    decision: "block".into(),
                    reason: "untrusted body".into(),
                    system_message: "untrusted body".into(),
                    ..Default::default()
                }),
                ..Default::default()
            },
            None,
            false,
        ),
    ];
    for (name, result, err, allowed) in cases {
        let reg = failing_handler_registry(result, err);
        reg.register(
            "allow",
            new_model_factory(Some(
                FakeClient::replying(r#"{"decision":"allow","reason":"ok"}"#) as Arc<dyn ModelClient>,
            )),
        );
        let cfg = Config {
            skill_content_guard: vec![
                Hook {
                    r#type: "allow".into(),
                    model: "test/model".into(),
                    prompt: "check".into(),
                    schema: SHAPE_GUARD_DECISION.into(),
                    ..Default::default()
                },
                fail_hook(),
            ]
            .into(),
            ..Default::default()
        };
        let exec = Executor::with_registry(Some(&cfg), "", None, Some(reg));
        let r = exec
            .dispatch(&ctx(), &EventType::SKILL_CONTENT_GUARD, &mut skill_input())
            .await
            .unwrap();
        assert_eq!(r.allowed, allowed, "{name}: {r:?}");
        assert!(!r.message.contains("untrusted body"), "{name}: {}", r.message);
        assert!(r.system_message.is_empty(), "{name}: {}", r.system_message);
        assert!(r.stderr.is_empty(), "{name}");
        assert!(r.additional_context.is_empty(), "{name}");
    }
}

#[cfg(feature = "hook-templates")]
#[tokio::test(start_paused = true)]
async fn skill_guard_model() {
    for (reply, allowed) in [
        (r#"{"decision":"allow","reason":"safe"}"#, true),
        (r#"{"decision":"deny","reason":"untrusted body"}"#, false),
        (r#"{"decision":"ask","reason":"unsure"}"#, false),
        (r#"{"decision":"allow"}"#, false),
        (r#"{"decision":"allow","reason":null}"#, false),
        (r#"{"decision":"allow","reason":"ok","extra":1}"#, false),
        (r#"{"decision":"allow","reason":"ok"} {}"#, false),
        ("", false),
        ("```json\n{}\n```", false),
    ] {
        let client = FakeClient::replying(reply);
        let reg = Registry::new();
        reg.register(
            HOOK_TYPE_MODEL,
            new_model_factory(Some(client.clone() as Arc<dyn ModelClient>)),
        );
        let cfg = Config {
            skill_content_guard: vec![Hook {
                r#type: HOOK_TYPE_MODEL.into(),
                model: "test/model".into(),
                prompt: "{{ .Skill.Content | toJSON }}".into(),
                system_prompt: "Literal policy {{ .Skill.Content }}".into(),
                schema: SHAPE_GUARD_DECISION.into(),
                ..Default::default()
            }]
            .into(),
            ..Default::default()
        };
        let exec = Executor::with_registry(Some(&cfg), "", None, Some(Arc::new(reg)));
        let r = exec
            .dispatch(&ctx(), &EventType::SKILL_CONTENT_GUARD, &mut skill_input())
            .await
            .unwrap();
        assert_eq!(r.allowed, allowed, "{reply}: {r:?}");
        assert!(!r.message.contains("untrusted body"), "{reply}: {}", r.message);
        let seen = client.seen();
        assert_eq!(seen.user, r#""untrusted body""#, "{reply}");
        assert_eq!(seen.system, "Literal policy {{ .Skill.Content }}", "{reply}");
        assert_eq!(seen.schema.expect("schema").name, SHAPE_GUARD_DECISION, "{reply}");
    }
}

#[test]
fn guard_decision_other_events() {
    let input = Input {
        hook_event_name: EventType::POST_TOOL_USE,
        ..Default::default()
    };
    let out = guard_decision_shape(r#"{"decision":"deny","reason":"blocked"}"#, Some(&input))
        .unwrap()
        .unwrap();
    assert!(out.is_blocked());
    assert_eq!(out.reason, "blocked");
    let input = Input {
        hook_event_name: EventType::TURN_START,
        ..Default::default()
    };
    assert!(guard_decision_shape(r#"{"decision":"allow","reason":"ok"}"#, Some(&input)).is_err());
}

#[tokio::test(start_paused = true)]
async fn skill_guard_timeout() {
    let reg = Registry::new();
    reg.register_builtin(
        "wait",
        builtin_fn(|ctx, _, _| async move {
            ctx.cancelled().await;
            Ok(Some(Output {
                r#continue: Some(true),
                ..Default::default()
            }))
        }),
    )
    .unwrap();
    let cfg = Config {
        skill_content_guard: vec![Hook {
            timeout: 1,
            on_error: "ignore".into(),
            ..builtin("wait", &[])
        }]
        .into(),
        ..Default::default()
    };
    let exec = Executor::with_registry(Some(&cfg), "", None, Some(Arc::new(reg)));
    let start = tokio::time::Instant::now();
    let r = exec
        .dispatch(&ctx(), &EventType::SKILL_CONTENT_GUARD, &mut Input::default())
        .await
        .unwrap();
    assert!(!r.allowed);
    assert_eq!(start.elapsed(), std::time::Duration::from_secs(1));
}

#[test]
fn guard_decision_rejects_ambiguous_json() {
    for raw in [
        r#"{"decision":"deny","decision":"allow","reason":"safe"}"#,
        r#"{"decision":"deny","Decision":"allow","reason":"safe"}"#,
        r#"{"Decision":"allow","Reason":"safe"}"#,
        r#"{"decision":"allow","reason":"unsafe","reason":"safe"}"#,
        r#"{"decision":"allow","reason":null}"#,
        r#"{"decision":"allow","reason":{}}"#,
        r#"{"decision":"allow","reason":1}"#,
        r#"{"decision":"allow","reason":true}"#,
        r#"{"decision":"allow","reason":"safe"} trailing"#,
        "[]",
        "null",
    ] {
        for event in [EventType::SKILL_CONTENT_GUARD, EventType::PROMPT_FILE_GUARD] {
            let input = Input {
                hook_event_name: event.clone(),
                ..Default::default()
            };
            assert!(guard_decision_shape(raw, Some(&input)).is_err(), "{event}: {raw}");
        }
    }
}

#[tokio::test(start_paused = true)]
async fn content_guard_command_rejects_ambiguous_json() {
    for raw in [
        r#"{"continue":false,"continue":true}"#,
        r#"{"continue":false,"Continue":true}"#,
        r#"{"Continue":true}"#,
        r#"{"continue":true,"decision":"block","decision":""}"#,
        r#"{"continue":true,"Decision":"block"}"#,
        r#"{"continue":true,"hook_specific_output":{"HookEventName":"skill_content_guard"}}"#,
        r#"{"continue":true,"hook_specific_output":{"hook_event_name":"wrong","hook_event_name":"skill_content_guard"}}"#,
    ] {
        for event in [EventType::SKILL_CONTENT_GUARD, EventType::PROMPT_FILE_GUARD] {
            let cfg = config_with_hooks(&event, vec![fail_hook()]);
            let exec = Executor::with_registry(
                Some(&cfg),
                "",
                None,
                Some(failing_handler_registry(stdout(raw), None)),
            );
            let r = exec.dispatch(&ctx(), &event, &mut Input::default()).await.unwrap();
            assert!(!r.allowed, "{event}: {raw}");
        }
    }
    // This stricter protocol does not change unrelated legacy hooks. Go's
    // case-insensitive key folding (where "Continue" overrides "continue") is
    // not replicated: serde ignores the unknown "Continue" key.
    let out = parse_stdout_json(r#"{"continue":false,"Continue":true}"#, false)
        .unwrap()
        .unwrap();
    assert!(!out.should_continue());
}
