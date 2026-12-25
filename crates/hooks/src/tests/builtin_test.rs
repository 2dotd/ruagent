//! Port of `pkg/hooks/builtin_test.go`.

use std::sync::{Arc, Mutex};

use super::helpers::*;
use crate::config::{Config, Hook, MatcherConfig, HOOK_TYPE_BUILTIN};
use crate::executor::Executor;
use crate::handler::{builtin_fn, env_from_context, Registry};
use crate::types::{EventType, HookResult, Input, Output};

fn tool_input() -> Input {
    Input {
        session_id: "test-session".into(),
        tool_name: "shell".into(),
        tool_use_id: "test-id".into(),
        ..Default::default()
    }
}

fn pre_tool_builtin(name: &str) -> Config {
    Config {
        pre_tool_use: vec![MatcherConfig {
            matcher: "*".into(),
            hooks: vec![Hook {
                r#type: HOOK_TYPE_BUILTIN.into(),
                command: name.into(),
                timeout: 5,
                ..Default::default()
            }]
            .into(),
            ..Default::default()
        }]
        .into(),
        ..Default::default()
    }
}

async fn dispatch_pre_tool(cfg: &Config, registry: Arc<Registry>) -> HookResult {
    let t = tempfile::tempdir().unwrap();
    Executor::with_registry(Some(cfg), t.path().to_str().unwrap(), None, Some(registry))
        .dispatch(&ctx(), &EventType::PRE_TOOL_USE, &mut tool_input())
        .await
        .unwrap()
}

async fn dispatch_session_start(
    hook: Hook,
    base_dir: &str,
    env: Option<Vec<String>>,
    registry: Arc<Registry>,
    mut input: Input,
) {
    let cfg = config_with_flat_hook(&EventType::SESSION_START, hook);
    Executor::with_registry(Some(&cfg), base_dir, env, Some(registry))
        .dispatch(&ctx(), &EventType::SESSION_START, &mut input)
        .await
        .unwrap();
}

fn session(id: &str) -> Input {
    Input {
        session_id: id.into(),
        ..Default::default()
    }
}

#[test]
fn register_builtin_validation() {
    let registry = Registry::new();
    assert!(registry
        .register_builtin("", builtin_fn(|_, _, _| async { Ok(None) }))
        .is_err());
    // Go also rejects a nil function; a Rust BuiltinFunc cannot be null.
    registry
        .register_builtin("echo", builtin_fn(|_, _, _| async { Ok(Some(Output::default())) }))
        .unwrap();
    assert!(registry.lookup_builtin("echo").is_some());
    assert!(registry.lookup_builtin("never-registered").is_none());
}

#[tokio::test(start_paused = true)]
async fn executor_dispatches_builtin_hook() {
    let seen = Arc::new(Mutex::new(None::<String>));
    let s = seen.clone();
    let registry = registry_with("deny", move |_, input, _| {
        *s.lock().unwrap() = Some(input.tool_name.clone());
        Ok(Some(Output {
            decision: "block".into(),
            reason: "denied by builtin hook".into(),
            ..Default::default()
        }))
    });
    let r = dispatch_pre_tool(&pre_tool_builtin("deny"), registry).await;
    assert_eq!(seen.lock().unwrap().as_deref(), Some("shell"), "builtin must be called");
    assert!(!r.allowed);
    assert!(r.message.contains("denied by builtin hook"), "{r:?}");
}

#[tokio::test(start_paused = true)]
async fn builtin_hook_unknown_name_is_rejected() {
    let r = dispatch_pre_tool(&pre_tool_builtin("never-registered"), Arc::new(Registry::new())).await;
    assert!(!r.allowed);
    assert!(r.message.contains("no builtin hook registered"), "{r:?}");
}

#[tokio::test(start_paused = true)]
async fn builtin_hook_empty_name_is_rejected() {
    let r = dispatch_pre_tool(&pre_tool_builtin(""), Arc::new(Registry::new())).await;
    assert!(!r.allowed);
    assert!(r.message.contains("builtin hook requires a name"), "{r:?}");
}

#[tokio::test(start_paused = true)]
async fn builtin_hook_honors_working_dir() {
    let base = tempfile::tempdir().unwrap();
    std::fs::create_dir(base.path().join("scripts")).unwrap();
    let seen = Arc::new(Mutex::new(String::new()));
    let s = seen.clone();
    let registry = registry_with("capture-cwd", move |_, input, _| {
        *s.lock().unwrap() = input.cwd.clone();
        Ok(None)
    });
    let mut hook = builtin("capture-cwd", &[]);
    hook.working_dir = "scripts".into();
    dispatch_session_start(hook, base.path().to_str().unwrap(), None, registry, session("s")).await;
    assert_eq!(
        *seen.lock().unwrap(),
        base.path().join("scripts").to_string_lossy()
    );
}

#[tokio::test(start_paused = true)]
async fn builtin_hook_without_working_dir_keeps_input_cwd() {
    let base = tempfile::tempdir().unwrap();
    let seen = Arc::new(Mutex::new(String::new()));
    let s = seen.clone();
    let registry = registry_with("capture-cwd", move |_, input, _| {
        *s.lock().unwrap() = input.cwd.clone();
        Ok(None)
    });
    let input = Input {
        session_id: "s".into(),
        cwd: "/explicit/cwd".into(),
        ..Default::default()
    };
    dispatch_session_start(
        builtin("capture-cwd", &[]),
        base.path().to_str().unwrap(),
        None,
        registry,
        input,
    )
    .await;
    assert_eq!(*seen.lock().unwrap(), "/explicit/cwd");
}

#[tokio::test(start_paused = true)]
async fn builtin_hook_honors_env() {
    let base = tempfile::tempdir().unwrap();
    let seen = Arc::new(Mutex::new(None::<Vec<String>>));
    let s = seen.clone();
    let registry = registry_with("capture-env", move |ctx, _, _| {
        *s.lock().unwrap() = env_from_context(ctx);
        Ok(None)
    });
    let mut hook = builtin("capture-env", &[]);
    hook.env.insert("HOOK_VALUE".into(), "from-hook".into());
    dispatch_session_start(
        hook,
        base.path().to_str().unwrap(),
        Some(vec!["BASE=1".into()]),
        registry,
        session("s"),
    )
    .await;
    let env = seen.lock().unwrap().clone().unwrap_or_default();
    assert!(env.contains(&"BASE=1".to_string()), "{env:?}");
    assert!(env.contains(&"HOOK_VALUE=from-hook".to_string()), "{env:?}");
}

#[tokio::test(start_paused = true)]
async fn builtin_hook_without_env_inherits_process() {
    let base = tempfile::tempdir().unwrap();
    let saw_env = Arc::new(Mutex::new(true));
    let s = saw_env.clone();
    let registry = registry_with("capture-env", move |ctx, _, _| {
        *s.lock().unwrap() = env_from_context(ctx).is_some();
        Ok(None)
    });
    dispatch_session_start(
        builtin("capture-env", &[]),
        base.path().to_str().unwrap(),
        None,
        registry,
        session("s"),
    )
    .await;
    assert!(
        !*saw_env.lock().unwrap(),
        "nil executor env + no override must yield a nil hook env"
    );
}

#[tokio::test(start_paused = true)]
async fn builtin_hook_error_fails_closed() {
    let registry = registry_with("boom", |_, _, _| anyhow::bail!("kaboom"));
    let r = dispatch_pre_tool(&pre_tool_builtin("boom"), registry).await;
    assert!(!r.allowed);
    assert_eq!(r.exit_code, -1);
}
