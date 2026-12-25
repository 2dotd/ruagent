//! Port of `pkg/hooks/tool_phases_test.go`.

use std::collections::HashMap;
use std::sync::Arc;

use serde_json::{json, Map, Value};

use super::helpers::*;
use super::pipeline_test::{pipeline_test_executor, FnHandler, HandlerFn};
use crate::config::{Config, Hook, MatcherConfig};
use crate::executor::Executor;
use crate::handler::{Handler, HandlerEnv, HandlerResult, Registry};
use crate::types::{Decision, EventType, HookSpecificOutput, Input, Output};

/// Go `failingHandlerRegistry`: a registry whose `fail` hook type reports
/// the given outcome (`err` wins, as the executor drops results on error).
pub(super) fn failing_handler_registry(res: HandlerResult, err: Option<&'static str>) -> Arc<Registry> {
    let registry = Registry::new();
    registry.register(
        "fail",
        Arc::new(move |_: &HandlerEnv, _: &Hook| {
            let res = res.clone();
            let f: HandlerFn = Arc::new(move |_: &[u8]| match err {
                Some(e) => Err(anyhow::anyhow!("{e}")),
                None => Ok(res.clone()),
            });
            Ok(Box::new(FnHandler(f)) as Box<dyn Handler>)
        }),
    );
    Arc::new(registry)
}

fn obj(v: Value) -> Map<String, Value> {
    match v {
        Value::Object(m) => m,
        other => panic!("not an object: {other}"),
    }
}

fn fail_hook(on_error: &str) -> Hook {
    Hook {
        r#type: "fail".into(),
        command: "fail".into(),
        on_error: on_error.into(),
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

#[tokio::test]
async fn tool_input_transform_composes_patches_and_keeps_input_event_name() {
    let registry = registry_with("append", |_, input, args| {
        assert_eq!(input.hook_event_name, EventType::TOOL_INPUT_TRANSFORM);
        let cmd = input.tool_input["cmd"].as_str().unwrap();
        Ok(Some(Output {
            hook_specific_output: Some(HookSpecificOutput {
                updated_input: Some(obj(json!({ "cmd": format!("{cmd}{}", args[0]) }))),
                ..Default::default()
            }),
            ..Default::default()
        }))
    });
    let matcher = |m: &str, hooks: Vec<Hook>| MatcherConfig {
        matcher: m.into(),
        hooks: hooks.into(),
        ..Default::default()
    };
    let cfg = Config {
        tool_input_transform: vec![
            matcher("other", vec![cmd_hook("exit 2")]),
            matcher(
                "shell",
                vec![
                    cmd_hook(r#"echo '{"hook_specific_output":{"updated_input":{"cmd":"ls"}}}'"#),
                    builtin("append", &[" -l"]),
                ],
            ),
            matcher("*", vec![builtin("append", &[" -h"])]),
        ]
        .into(),
        ..Default::default()
    };
    let dir = tempfile::tempdir().unwrap();
    let exec = Executor::with_registry(Some(&cfg), dir.path().to_str().unwrap(), None, Some(registry));
    let original = obj(json!({"cmd": "original", "cwd": "work"}));
    let mut input = Input {
        tool_name: "shell".into(),
        tool_input: original.clone(),
        ..Default::default()
    };

    let r = exec
        .dispatch(&ctx(), &EventType::TOOL_INPUT_TRANSFORM, &mut input)
        .await
        .unwrap();
    assert!(r.allowed, "{r:?}");
    assert!(r.decision.is_empty(), "transform never carries a verdict");
    assert_eq!(r.modified_input, Some(obj(json!({"cmd": "ls -l -h", "cwd": "work"}))));
    assert_eq!(input.tool_input["cmd"], "original", "caller's input is not mutated");
}

// Transform failures follow on_error (default warn); exit-code semantics
// are unchanged from every other event.
#[tokio::test]
async fn tool_input_transform_failure_policy() {
    for (name, result, err, on_error, allowed, exit_code) in [
        ("error default warn", HandlerResult::default(), Some("boom"), "", true, 0),
        ("error ignore", HandlerResult::default(), Some("boom"), "ignore", true, 0),
        ("error block", HandlerResult::default(), Some("boom"), "block", false, -1),
        ("exit 1", exit(1, ""), None, "", true, 0),
        ("exit 2", exit(2, "nope"), None, "", false, 2),
    ] {
        let (exec, _dir) = pipeline_test_executor(
            &EventType::TOOL_INPUT_TRANSFORM,
            vec![
                cmd_hook(r#"echo '{"hook_specific_output":{"updated_input":{"cmd":"first"}}}'"#),
                fail_hook(on_error),
            ],
            failing_handler_registry(result, err),
        );
        let mut input = Input {
            tool_input: obj(json!({"cmd": "original"})),
            ..Default::default()
        };
        let r = exec
            .dispatch(&ctx(), &EventType::TOOL_INPUT_TRANSFORM, &mut input)
            .await
            .unwrap();
        assert_eq!(r.allowed, allowed, "{name}: {r:?}");
        assert_eq!(r.exit_code, exit_code, "{name}");
        assert_eq!(
            r.modified_input.as_ref().map(|m| m["cmd"].clone()),
            Some(json!("first")),
            "{name}: earlier rewrite survives the failure"
        );
        if on_error == "block" {
            assert!(
                r.message.contains("tool_input_transform hook failed to execute"),
                "{name}: {}",
                r.message
            );
        }
    }
}

fn guard(decision: &str, reason: &str, meta: &str) -> Hook {
    builtin("verdict", &[decision, reason, meta])
}

fn verdict_registry() -> Arc<Registry> {
    registry_with("verdict", |_, input, args| {
        assert_eq!(input.hook_event_name, EventType::TOOL_GUARD);
        assert_eq!(
            input.tool_input["cmd"], "original",
            "guards see the same input; no pipeline"
        );
        let metadata = (!args[2].is_empty()).then(|| {
            HashMap::from([
                (format!("from_{}", args[0]), args[2].clone()),
                ("shared".to_string(), args[2].clone()),
            ])
        });
        Ok(Some(Output {
            hook_specific_output: Some(HookSpecificOutput {
                permission_decision: Decision::new(args[0].clone()),
                permission_decision_reason: args[1].clone(),
                metadata,
                updated_input: Some(obj(json!({ "cmd": format!("rewritten by {}", args[0]) }))),
                ..Default::default()
            }),
            ..Default::default()
        }))
    })
}

fn guard_input() -> Input {
    Input {
        tool_name: "shell".into(),
        tool_input: obj(json!({"cmd": "original"})),
        ..Default::default()
    }
}

#[tokio::test(start_paused = true)]
async fn tool_guard_aggregates_most_restrictive_verdict() {
    let cases = [
        (
            "allow is advisory",
            vec![guard("allow", "fine", "")],
            Decision::ALLOW,
            "fine",
            true,
        ),
        (
            "ask beats allow and keeps Allowed",
            vec![guard("allow", "fine", ""), guard("ask", "unsure", "")],
            Decision::ASK,
            "unsure",
            true,
        ),
        (
            "deny beats ask and denies",
            vec![
                guard("ask", "unsure", ""),
                guard("deny", "destructive", ""),
                guard("allow", "fine", ""),
            ],
            Decision::DENY,
            "destructive",
            false,
        ),
    ];
    for (name, hooks, verdict, reason, allowed) in cases {
        let (exec, _dir) = pipeline_test_executor(&EventType::TOOL_GUARD, hooks, verdict_registry());
        let r = exec
            .dispatch(&ctx(), &EventType::TOOL_GUARD, &mut guard_input())
            .await
            .unwrap();
        assert_eq!(r.decision, verdict, "{name}");
        assert_eq!(r.decision_reason, reason, "{name}");
        assert_eq!(r.allowed, allowed, "{name}");
        assert!(!r.permission_allowed, "{name}: guard allow never auto-approves");
        assert!(r.modified_input.is_none(), "{name}: guards cannot rewrite input");
        if verdict == Decision::DENY {
            assert!(r.message.contains("destructive"), "{name}: {}", r.message);
        }
    }

    // metadata merges last wins
    let (exec, _dir) = pipeline_test_executor(
        &EventType::TOOL_GUARD,
        vec![guard("ask", "a", "one"), guard("allow", "b", "two")],
        verdict_registry(),
    );
    let r = exec
        .dispatch(&ctx(), &EventType::TOOL_GUARD, &mut guard_input())
        .await
        .unwrap();
    let want: HashMap<String, String> = [("from_ask", "one"), ("from_allow", "two"), ("shared", "two")]
        .into_iter()
        .map(|(k, v)| (k.to_string(), v.to_string()))
        .collect();
    assert_eq!(r.metadata, Some(want));
}

// Guard failures, including unexpected exit codes, fail closed regardless of on_error.
#[tokio::test]
async fn tool_guard_fails_closed() {
    for (name, result, err, on_error, allowed, exit_code) in [
        ("error default", HandlerResult::default(), Some("boom"), "", false, -1),
        (
            "error ignore still denies",
            HandlerResult::default(),
            Some("boom"),
            "ignore",
            false,
            -1,
        ),
        ("canceled", HandlerResult::default(), Some("context canceled"), "", false, -1),
        ("exit 1", exit(1, ""), None, "", false, -1),
        ("exit 2", exit(2, "nope"), None, "", false, 2),
    ] {
        let (exec, _dir) = pipeline_test_executor(
            &EventType::TOOL_GUARD,
            vec![
                cmd_hook(
                    r#"echo '{"hook_specific_output":{"permission_decision":"allow","permission_decision_reason":"fine"}}'"#,
                ),
                fail_hook(on_error),
            ],
            failing_handler_registry(result, err),
        );
        let mut input = Input {
            tool_name: "shell".into(),
            ..Default::default()
        };
        let r = exec.dispatch(&ctx(), &EventType::TOOL_GUARD, &mut input).await.unwrap();
        assert_eq!(r.allowed, allowed, "{name}");
        assert_eq!(r.exit_code, exit_code, "{name}");
        assert_eq!(r.decision, Decision::ALLOW, "{name}: other hooks' verdicts still aggregate");
        if err.is_some() {
            assert!(
                r.message.contains("tool_guard hook failed to execute"),
                "{name}: {}",
                r.message
            );
        }
    }
}

// Go TestDispatchSerializationFailureBlocksPreApprovalEvents: skipped, it
// needs a non-serializable tool input (a Go chan); serde_json::Value always
// serializes, so the serialization-failure branch is unreachable from tests.
