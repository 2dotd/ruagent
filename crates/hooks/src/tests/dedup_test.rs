//! Port of `pkg/hooks/dedup_test.go`.

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;

use ruagent_config::latest::{EvaluatorPolicy, RoutingPolicy};
use serde_json::{json, Map};

use super::helpers::*;
use crate::config::{
    Config, Hook, MatcherConfig, HOOK_TYPE_BUILTIN, HOOK_TYPE_COMMAND, HOOK_TYPE_MODEL,
};
use crate::executor::Executor;
use crate::handler::env_from_context;
use crate::model_handler::{new_model_factory, SHAPE_PRE_TOOL_USE_DECISION};
use crate::types::{Decision, EventType, HookSpecificOutput, Input, Output};

fn session_start(hooks: Vec<Hook>) -> Config {
    config_with_hooks(&EventType::SESSION_START, hooks)
}

fn env(pairs: &[(&str, &str)]) -> BTreeMap<String, String> {
    pairs.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect()
}

fn args(a: &[&str]) -> Vec<String> {
    a.iter().map(|s| s.to_string()).collect()
}

#[tokio::test(start_paused = true)]
async fn executor_dedups_identical_definitions() {
    let calls = Arc::new(AtomicUsize::new(0));
    let c = calls.clone();
    let registry = registry_with("count", move |_, _, _| {
        c.fetch_add(1, Ordering::SeqCst);
        Ok(None)
    });
    let cfg = session_start(vec![
        // The next two are structurally identical and must collapse.
        builtin("count", &["a"]),
        builtin("count", &["a"]),
        // Same name, different Args -> distinct invocation.
        builtin("count", &["b"]),
        // No-args version -> also distinct from both above.
        builtin("count", &[]),
    ]);
    let t = tempfile::tempdir().unwrap();
    Executor::with_registry(Some(&cfg), t.path().to_str().unwrap(), None, Some(registry))
        .dispatch(
            &ctx(),
            &EventType::SESSION_START,
            &mut Input {
                session_id: "s".into(),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    assert_eq!(calls.load(Ordering::SeqCst), 3);
}

#[test]
fn hook_identity_includes_every_field() {
    let base = Hook {
        name: "hook".into(),
        r#type: HOOK_TYPE_MODEL.into(),
        command: "command".into(),
        args: args(&["arg"]),
        timeout: 5,
        env: env(&[("PROFILE", "first")]),
        working_dir: "first".into(),
        on_error: "warn".into(),
        model: "test/first".into(),
        prompt: "first".into(),
        schema: "first".into(),
        ..Default::default()
    };
    // Go checks coverage by reflection; this exhaustive destructuring stops
    // compiling when a field is added, forcing the table below to grow.
    let Hook {
        name: _,
        r#type: _,
        evaluator: _,
        evaluator_policy: _,
        routing_policy: _,
        command: _,
        args: _,
        timeout: _,
        env: _,
        working_dir: _,
        on_error: _,
        strict_output: _,
        model: _,
        prompt: _,
        system_prompt: _,
        schema: _,
        auto_injected: _,
    } = &base;
    type Change = fn(&mut Hook);
    let changes: Vec<(&str, Change)> = vec![
        ("Evaluator", |h| h.evaluator = "other".into()),
        ("EvaluatorPolicy", |h| {
            h.evaluator_policy = Some(EvaluatorPolicy {
                fallback: "ask".into(),
                ..Default::default()
            })
        }),
        ("RoutingPolicy", |h| {
            h.routing_policy = Some(RoutingPolicy {
                min_probability: 0.5,
                ..Default::default()
            })
        }),
        ("Name", |h| h.name = "other".into()),
        ("Type", |h| h.r#type = HOOK_TYPE_COMMAND.into()),
        ("Command", |h| h.command = "other".into()),
        ("Args", |h| h.args = vec!["other".into()]),
        ("Timeout", |h| h.timeout = 10),
        ("Env", |h| h.env = [("PROFILE".to_string(), "other".to_string())].into()),
        ("WorkingDir", |h| h.working_dir = "other".into()),
        ("OnError", |h| h.on_error = "block".into()),
        ("Model", |h| h.model = "test/other".into()),
        ("Prompt", |h| h.prompt = "other".into()),
        ("SystemPrompt", |h| h.system_prompt = "other".into()),
        ("Schema", |h| h.schema = "other".into()),
        ("StrictOutput", |h| h.strict_output = true),
        // Internal marker for runtime-synthesized hooks; no YAML entry can
        // reproduce it, so it must be part of the dedup identity.
        ("AutoInjected", |h| h.auto_injected = true),
    ];
    assert_eq!(changes.len(), 17);
    for (name, change) in changes {
        let mut other = base.clone();
        change(&mut other);
        let cfg = session_start(vec![base.clone(), other.clone(), base.clone(), other.clone()]);
        let exec = Executor::new(Some(&cfg), "", None);
        assert_eq!(
            exec.hooks_for(&EventType::SESSION_START, ""),
            vec![base.clone(), other],
            "{name}"
        );
    }
}

#[test]
fn hook_identity_collections_and_boundaries() {
    let h = |command: &str, a: &[&str], e: &[(&str, &str)]| Hook {
        command: command.into(),
        args: args(a),
        env: env(e),
        ..Default::default()
    };
    let cases: Vec<(&str, Hook, Hook, bool)> = vec![
        (
            // Rust has no nil/empty distinction for Vec/BTreeMap.
            "nil and empty collections",
            builtin("count", &[]),
            Hook {
                args: Vec::new(),
                env: BTreeMap::new(),
                ..builtin("count", &[])
            },
            true,
        ),
        (
            "equal collection contents",
            h("", &["a", "b"], &[("a", "1"), ("b", "2")]),
            h("", &["a", "b"], &[("b", "2"), ("a", "1")]),
            true,
        ),
        ("argument order", h("", &["a", "b"], &[]), h("", &["b", "a"], &[]), false),
        ("empty argument", Hook::default(), h("", &[""], &[]), false),
        (
            "empty environment value",
            Hook::default(),
            h("", &[], &[("PROFILE", "")]),
            false,
        ),
        ("argument separator", h("", &["a\0b"], &[]), h("", &["a", "b"], &[]), false),
        ("command separator", h("a\0b", &[], &[]), h("a", &["b"], &[]), false),
        (
            "explicit timeout",
            Hook::default(),
            Hook {
                timeout: 60,
                ..Default::default()
            },
            false,
        ),
        (
            "explicit error policy",
            Hook::default(),
            Hook {
                on_error: "warn".into(),
                ..Default::default()
            },
            false,
        ),
    ];
    for (name, first, second, duplicates) in cases {
        let cfg = session_start(vec![first.clone(), second.clone()]);
        let exec = Executor::new(Some(&cfg), "", None);
        let mut want = vec![first];
        if !duplicates {
            want.push(second);
        }
        assert_eq!(exec.hooks_for(&EventType::SESSION_START, ""), want, "{name}");
    }
}

#[tokio::test(start_paused = true)]
async fn executor_dedup_is_per_dispatch_and_keeps_first_match() {
    let first = builtin("append", &["-first"]);
    let second = builtin("append", &["-second"]);
    let registry = registry_with("append", |_, input, args| {
        let cmd = input.tool_input["cmd"].as_str().unwrap();
        let mut patch = Map::new();
        patch.insert("cmd".into(), json!(format!("{cmd}{}", args[0])));
        Ok(Some(Output {
            hook_specific_output: Some(HookSpecificOutput {
                updated_input: Some(patch),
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
        pre_tool_use: vec![
            matcher("other", vec![second.clone()]),
            matcher("shell", vec![first.clone()]),
            matcher("*", vec![second.clone(), first.clone()]),
        ]
        .into(),
        session_start: vec![first.clone()].into(),
        ..Default::default()
    };
    let exec = Executor::with_registry(Some(&cfg), "", None, Some(registry));
    assert_eq!(exec.hooks_for(&EventType::SESSION_START, ""), vec![first.clone()]);
    assert_eq!(
        exec.hooks_for(&EventType::PRE_TOOL_USE, "other"),
        vec![second.clone(), first.clone()]
    );
    for i in 0..2 {
        let mut tool_input = Map::new();
        tool_input.insert("cmd".into(), json!("original"));
        let mut input = Input {
            tool_name: "shell".into(),
            tool_input,
            ..Default::default()
        };
        let r = exec
            .dispatch(&ctx(), &EventType::PRE_TOOL_USE, &mut input)
            .await
            .unwrap();
        let modified = r.modified_input.unwrap_or_default();
        assert_eq!(modified["cmd"], "original-first-second", "dispatch {i}");
    }
}

#[tokio::test]
async fn executor_runs_distinct_command_environments() {
    let (first_dir, second_dir) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let command = emit_context_env_pwd_cmd(&["HOOK_PROFILE"]);
    let hook = |dir: &tempfile::TempDir, profile: &str| Hook {
        r#type: HOOK_TYPE_COMMAND.into(),
        command: command.clone(),
        working_dir: dir.path().to_str().unwrap().into(),
        env: env(&[("HOOK_PROFILE", profile)]),
        ..Default::default()
    };
    let cfg = session_start(vec![hook(&first_dir, "first"), hook(&second_dir, "second")]);
    let r = Executor::new(Some(&cfg), "", None)
        .dispatch(&ctx(), &EventType::SESSION_START, &mut Input::default())
        .await
        .unwrap();
    assert!(r.additional_context.contains("first:"), "{r:?}");
    assert!(r.additional_context.contains("second:"), "{r:?}");
}

#[tokio::test(start_paused = true)]
async fn executor_runs_distinct_builtin_environments() {
    let registry = registry_with("env", |ctx, _, _| {
        Ok(env_from_context(ctx)
            .unwrap_or_default()
            .into_iter()
            .find(|e| e.starts_with("HOOK_PROFILE="))
            .and_then(|e| Output::additional_context(EventType::SESSION_START, e)))
    });
    let first = Hook {
        r#type: HOOK_TYPE_BUILTIN.into(),
        command: "env".into(),
        env: env(&[("HOOK_PROFILE", "first")]),
        ..Default::default()
    };
    let mut second = first.clone();
    second.env.insert("HOOK_PROFILE".into(), "second".into());
    let cfg = session_start(vec![first, second]);
    let r = Executor::with_registry(Some(&cfg), "", None, Some(registry))
        .dispatch(&ctx(), &EventType::SESSION_START, &mut Input::default())
        .await
        .unwrap();
    assert_eq!(r.additional_context, "HOOK_PROFILE=first\nHOOK_PROFILE=second");
}

#[tokio::test(start_paused = true)]
async fn executor_runs_distinct_model_hooks() {
    let model = |m: &str, prompt: &str, schema: &str| Hook {
        r#type: HOOK_TYPE_MODEL.into(),
        model: m.into(),
        prompt: prompt.into(),
        schema: schema.into(),
        ..Default::default()
    };
    for (name, first) in [
        ("prompt", model("test/judge", "first", SHAPE_PRE_TOOL_USE_DECISION)),
        ("model", model("test/other", "second", SHAPE_PRE_TOOL_USE_DECISION)),
        ("schema", model("test/judge", "second", "")),
    ] {
        let second = model("test/judge", "second", SHAPE_PRE_TOOL_USE_DECISION);
        let client = FakeClient::replying(r#"{"decision":"deny","reason":"policy"}"#);
        let registry = crate::handler::Registry::new();
        registry.register(HOOK_TYPE_MODEL, new_model_factory(Some(client.clone())));
        let cfg = Config {
            pre_tool_use: vec![MatcherConfig {
                hooks: vec![first, second.clone(), second].into(),
                ..Default::default()
            }]
            .into(),
            ..Default::default()
        };
        let r = Executor::with_registry(Some(&cfg), "", None, Some(Arc::new(registry)))
            .dispatch(&ctx(), &EventType::PRE_TOOL_USE, &mut Input::default())
            .await
            .unwrap();
        let seen = client.seen();
        assert_eq!(seen.calls, 2, "{name}");
        assert_eq!(seen.model, "test/judge", "{name}");
        assert_eq!(seen.user, "second", "{name}");
        assert!(!r.allowed, "{name}: {r:?}");
        assert_eq!(r.decision, Decision::DENY, "{name}");
    }
}
