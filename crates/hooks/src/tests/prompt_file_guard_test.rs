//! Port of `pkg/hooks/prompt_file_guard_test.go`.
// Model-hook tests need templates; their helpers go unused without them.
#![cfg_attr(not(feature = "hook-templates"), allow(unused))]

use std::sync::Arc;

use serde_json::Value;

use super::helpers::*;
use super::tool_phases_test::failing_handler_registry;
use crate::config::{Config, Hook, HOOK_TYPE_MODEL};
use crate::executor::Executor;
use crate::handler::{builtin_fn, HandlerResult, Registry};
use crate::model_handler::{new_model_factory, ModelClient, SHAPE_GUARD_DECISION};
use crate::types::{EventType, Input, Output, PromptFile};

fn stdout(s: &str) -> HandlerResult {
    HandlerResult {
        stdout: s.into(),
        ..Default::default()
    }
}

fn direct(o: Output) -> HandlerResult {
    HandlerResult {
        output: Some(o),
        ..Default::default()
    }
}

#[cfg(feature = "hook-templates")]
#[tokio::test(start_paused = true)]
async fn prompt_file_guard_protocol() {
    let cases = [
        ("allow", stdout(r#"{"continue":true}"#), None, true),
        ("empty", HandlerResult::default(), None, false),
        ("object", stdout("{}"), None, false),
        ("plain text", stdout("untrusted"), None, false),
        ("malformed", stdout(r#"{"continue":true"#), None, false),
        (
            "unsupported",
            stdout(r#"{"continue":true,"hook_specific_output":{"updated_tool_response":"untrusted"}}"#),
            None,
            false,
        ),
        (
            "deny",
            direct(Output {
                decision: "block".into(),
                reason: "untrusted".into(),
                system_message: "untrusted".into(),
                ..Default::default()
            }),
            None,
            false,
        ),
        (
            "stop",
            direct(Output {
                r#continue: Some(false),
                stop_reason: "untrusted".into(),
                ..Default::default()
            }),
            None,
            false,
        ),
        ("error", HandlerResult::default(), Some("untrusted"), false),
        (
            "exit",
            HandlerResult {
                exit_code: 2,
                stderr: "untrusted".into(),
                ..Default::default()
            },
            None,
            false,
        ),
    ];
    for (name, result, err, allow) in cases {
        let reg = failing_handler_registry(result, err);
        reg.register(
            "allow",
            new_model_factory(Some(
                FakeClient::replying(r#"{"decision":"allow","reason":"safe"}"#) as Arc<dyn ModelClient>,
            )),
        );
        let cfg = Config {
            prompt_file_guard: vec![
                Hook {
                    r#type: "allow".into(),
                    model: "test/model".into(),
                    prompt: "check".into(),
                    schema: SHAPE_GUARD_DECISION.into(),
                    ..Default::default()
                },
                Hook {
                    r#type: "fail".into(),
                    on_error: "ignore".into(),
                    ..Default::default()
                },
            ]
            .into(),
            ..Default::default()
        };
        let exec = Executor::with_registry(Some(&cfg), "", None, Some(reg));
        let mut input = Input {
            prompt_file: Some(PromptFile {
                path: "/project/AGENTS.md".into(),
                content: "untrusted".into(),
            }),
            ..Default::default()
        };
        let r = exec
            .dispatch(&ctx(), &EventType::PROMPT_FILE_GUARD, &mut input)
            .await
            .unwrap();
        assert_eq!(r.allowed, allow, "{name}: {r:?}");
        assert!(!r.message.contains("untrusted"), "{name}: {}", r.message);
        assert!(r.stderr.is_empty(), "{name}");
        assert!(r.system_message.is_empty(), "{name}: {}", r.system_message);
    }
}

#[cfg(feature = "hook-templates")]
#[tokio::test(start_paused = true)]
async fn prompt_file_guard_model() {
    let allow = r#"{"decision":"allow","reason":"safe"}"#;
    for reply in [allow, r#"{"decision":"deny","reason":"untrusted"}"#, "{}", ""] {
        let client = FakeClient::replying(reply);
        let reg = Registry::new();
        reg.register(
            HOOK_TYPE_MODEL,
            new_model_factory(Some(client.clone() as Arc<dyn ModelClient>)),
        );
        let cfg = Config {
            prompt_file_guard: vec![Hook {
                r#type: HOOK_TYPE_MODEL.into(),
                model: "test/model".into(),
                schema: SHAPE_GUARD_DECISION.into(),
                system_prompt: "policy".into(),
                prompt: "{{ .PromptFile | toJSON }}".into(),
                ..Default::default()
            }]
            .into(),
            ..Default::default()
        };
        let exec = Executor::with_registry(Some(&cfg), "", None, Some(Arc::new(reg)));
        let mut input = Input {
            source: "loaded".into(),
            prompt_file: Some(PromptFile {
                path: "/AGENTS.md".into(),
                content: "untrusted".into(),
            }),
            ..Default::default()
        };
        let r = exec
            .dispatch(&ctx(), &EventType::PROMPT_FILE_GUARD, &mut input)
            .await
            .unwrap();
        assert_eq!(r.allowed, reply == allow, "{reply}");
        let seen = client.seen();
        let user: Value = serde_json::from_str(&seen.user).unwrap();
        assert_eq!(
            user,
            serde_json::json!({"path": "/AGENTS.md", "content": "untrusted"}),
            "{reply}"
        );
        assert_eq!(seen.system, "policy", "{reply}");
        assert_eq!(seen.schema.expect("schema").name, SHAPE_GUARD_DECISION, "{reply}");
        assert!(!r.message.contains("untrusted"), "{reply}: {}", r.message);
    }
}

#[tokio::test(start_paused = true)]
async fn prompt_file_guard_timeout() {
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
        prompt_file_guard: vec![Hook {
            timeout: 1,
            on_error: "ignore".into(),
            ..builtin("wait", &[])
        }]
        .into(),
        ..Default::default()
    };
    let exec = Executor::with_registry(Some(&cfg), "", None, Some(Arc::new(reg)));
    let r = exec
        .dispatch(&ctx(), &EventType::PROMPT_FILE_GUARD, &mut Input::default())
        .await
        .unwrap();
    assert!(!r.allowed);
}
