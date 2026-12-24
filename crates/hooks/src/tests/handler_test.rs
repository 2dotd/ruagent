//! Port of `pkg/hooks/handler_test.go`.

use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use ruagent_core::context::Context;

use super::helpers::*;
use crate::config::{Config, Hook, MatcherConfig, HOOK_TYPE_BUILTIN, HOOK_TYPE_COMMAND};
use crate::executor::Executor;
use crate::handler::{builtin_fn, Handler, HandlerEnv, HandlerResult, Registry};
use crate::types::{EventType, HookResult, Input, Output, ERROR_POLICY_BLOCK};

/// Go `recordingHandler`: captures its stdin and returns a pre-parsed Output.
#[derive(Default)]
struct Recording {
    calls: AtomicUsize,
    input: Mutex<Vec<u8>>,
    out: Option<Output>,
}

struct RecordingHandler(Arc<Recording>);

#[async_trait]
impl Handler for RecordingHandler {
    async fn run(&self, _: &Context, input: &[u8]) -> anyhow::Result<HandlerResult> {
        self.0.calls.fetch_add(1, Ordering::SeqCst);
        *self.0.input.lock().unwrap() = input.to_vec();
        Ok(HandlerResult {
            output: self.0.out.clone(),
            ..Default::default()
        })
    }
}

/// Go `handlerFunc`.
struct FnHandler(fn() -> anyhow::Result<HandlerResult>);

#[async_trait]
impl Handler for FnHandler {
    async fn run(&self, _: &Context, _: &[u8]) -> anyhow::Result<HandlerResult> {
        (self.0)()
    }
}

fn register_fn(registry: &Registry, hook_type: &str, f: fn() -> anyhow::Result<HandlerResult>) {
    registry.register(
        hook_type,
        Arc::new(move |_, _| Ok(Box::new(FnHandler(f)) as Box<dyn Handler>)),
    );
}

fn pre_tool_typed(hook_type: &str) -> Config {
    Config {
        pre_tool_use: vec![MatcherConfig {
            matcher: "*".into(),
            hooks: vec![Hook {
                r#type: hook_type.into(),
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
    let mut input = Input {
        session_id: "test-session".into(),
        tool_name: "shell".into(),
        tool_use_id: "test-id".into(),
        ..Default::default()
    };
    Executor::with_registry(Some(cfg), t.path().to_str().unwrap(), None, Some(registry))
        .dispatch(&ctx(), &EventType::PRE_TOOL_USE, &mut input)
        .await
        .unwrap()
}

fn process_env() -> Option<Vec<String>> {
    Some(std::env::vars().map(|(k, v)| format!("{k}={v}")).collect())
}

async fn session_start_context(hook: Hook, base: &Path) -> String {
    let cfg = config_with_flat_hook(&EventType::SESSION_START, hook);
    let r = Executor::new(Some(&cfg), base.to_str().unwrap(), process_env())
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
    r.additional_context
}

#[tokio::test(start_paused = true)]
async fn executor_dispatches_to_custom_handler() {
    let rec = Arc::new(Recording {
        out: Some(Output {
            decision: "block".into(),
            reason: "denied by builtin handler".into(),
            ..Default::default()
        }),
        ..Default::default()
    });
    let registry = Registry::new();
    let r2 = rec.clone();
    registry.register(
        "builtin-test",
        Arc::new(move |_, _| Ok(Box::new(RecordingHandler(r2.clone())) as Box<dyn Handler>)),
    );
    let r = dispatch_pre_tool(&pre_tool_typed("builtin-test"), Arc::new(registry)).await;

    assert_eq!(rec.calls.load(Ordering::SeqCst), 1);
    let got: Input = serde_json::from_slice(&rec.input.lock().unwrap()).unwrap();
    assert_eq!(got.hook_event_name, EventType::PRE_TOOL_USE);
    assert_eq!(got.tool_name, "shell");
    assert!(!r.allowed);
    assert!(r.message.contains("denied by builtin handler"), "{r:?}");
}

#[tokio::test(start_paused = true)]
async fn executor_unregistered_type_is_rejected() {
    let r = dispatch_pre_tool(&pre_tool_typed("nope"), Arc::new(Registry::new())).await;
    assert!(!r.allowed);
    assert!(r.message.contains("unsupported hook type"), "{r:?}");
}

#[tokio::test(start_paused = true)]
async fn executor_handler_error_denies_pre_tool_use() {
    let registry = Registry::new();
    register_fn(&registry, "always-fails", || anyhow::bail!("kaboom"));
    let r = dispatch_pre_tool(&pre_tool_typed("always-fails"), Arc::new(registry)).await;
    assert!(!r.allowed);
    assert_eq!(r.exit_code, -1);
}

// Adapted: a Rust Handler returns either a result or an error, so the
// captured stderr travels with a failing exit code instead of an error.
#[tokio::test(start_paused = true)]
async fn executor_handler_error_preserves_stderr() {
    const DIAGNOSTIC: &str = "BOOM: subprocess crashed at line 42";
    let registry = Registry::new();
    register_fn(&registry, "errors-with-stderr", || {
        Ok(HandlerResult {
            stderr: DIAGNOSTIC.into(),
            exit_code: -1,
            ..Default::default()
        })
    });
    let r = dispatch_pre_tool(&pre_tool_typed("errors-with-stderr"), Arc::new(registry)).await;
    assert!(!r.allowed);
    assert_eq!(r.exit_code, -1);
    assert_eq!(
        r.stderr, DIAGNOSTIC,
        "handler-captured stderr must survive the failure normalization in run_hook"
    );
}

#[tokio::test]
async fn command_hook_uses_per_hook_env_and_working_dir() {
    let base = tempfile::tempdir().unwrap();
    let scripts = base.path().join("scripts");
    std::fs::create_dir(&scripts).unwrap();
    let mut hook = cmd_hook(&emit_context_env_pwd_cmd(&["HOOK_VALUE"]));
    hook.env.insert("HOOK_VALUE".into(), "from-hook".into());
    hook.working_dir = "scripts".into();
    let got = session_start_context(hook, base.path()).await;
    let rest = got.strip_prefix("from-hook:").unwrap_or_else(|| panic!("{got:?}"));
    assert_same_path(&scripts, Path::new(rest));
}

#[tokio::test]
async fn command_hook_expands_env_refs() {
    let base = tempfile::tempdir().unwrap();
    let scripts = base.path().join("scripts");
    std::fs::create_dir(&scripts).unwrap();
    // Unique names: other tests in this process never read them.
    std::env::set_var("HOOK_TEST_DIR", "scripts");
    std::env::set_var("HOOK_TEST_TOKEN", "tok");
    let mut hook = cmd_hook(&emit_context_env_pwd_cmd(&["HOOK_VALUE", "HOOK_LITERAL"]));
    hook.env.insert("HOOK_VALUE".into(), "v-${env.HOOK_TEST_TOKEN}".into());
    hook.env.insert("HOOK_LITERAL".into(), "pa$$word".into());
    hook.working_dir = "${env.HOOK_TEST_DIR}".into();
    let got = session_start_context(hook, base.path()).await;
    let rest = got
        .strip_prefix("v-tok:pa$$word:")
        .unwrap_or_else(|| panic!("{got:?}"));
    assert_same_path(&scripts, Path::new(rest));
}

#[tokio::test]
async fn command_hook_defaults_to_executor_working_dir() {
    let work = tempfile::tempdir().unwrap();
    let got = session_start_context(cmd_hook(&emit_context_env_pwd_cmd(&[])), work.path()).await;
    assert_same_path(work.path(), Path::new(got.trim()));
}

#[tokio::test(start_paused = true)]
async fn hook_on_error_block_can_deny_non_fail_closed_event() {
    let t = tempfile::tempdir().unwrap();
    let hook = Hook {
        name: "missing builtin".into(),
        on_error: ERROR_POLICY_BLOCK.into(),
        ..builtin("missing", &[])
    };
    let cfg = config_with_flat_hook(&EventType::POST_TOOL_USE, hook);
    let r = Executor::new(Some(&cfg), t.path().to_str().unwrap(), None)
        .dispatch(
            &ctx(),
            &EventType::POST_TOOL_USE,
            &mut Input {
                session_id: "s".into(),
                tool_name: "shell".into(),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    assert!(!r.allowed);
    assert!(r.message.contains("no builtin hook registered"), "{r:?}");
}

#[tokio::test(start_paused = true)]
async fn registry_clone() {
    let original = Registry::new();
    original
        .register_builtin(
            "where",
            builtin_fn(|_, input: Input, _| async move {
                Ok(Some(Output {
                    system_message: input.cwd,
                    ..Default::default()
                }))
            }),
        )
        .unwrap();
    let cloned = original.clone_registry();
    cloned
        .register_builtin(
            "where",
            builtin_fn(|_, _, _| async {
                Ok(Some(Output {
                    system_message: "changed".into(),
                    ..Default::default()
                }))
            }),
        )
        .unwrap();

    let first = original.lookup_builtin("where").unwrap();
    let input = Input {
        cwd: "original".into(),
        ..Default::default()
    };
    let out = first(ctx(), input, Vec::new()).await.unwrap().unwrap();
    assert_eq!(out.system_message, "original");

    let second = cloned.lookup_builtin("where").unwrap();
    let out = second(ctx(), Input::default(), Vec::new()).await.unwrap().unwrap();
    assert_eq!(out.system_message, "changed");

    let factory = cloned.lookup(HOOK_TYPE_BUILTIN).unwrap();
    let handler = factory(&HandlerEnv::default(), &builtin("where", &[]))
        .unwrap_or_else(|e| panic!("{e}"));
    let res = handler.run(&ctx(), b"{}").await.unwrap();
    assert_eq!(res.output.unwrap().system_message, "changed");
}

#[test]
fn registry_clone_preserves_builtin_factory_override() {
    let original = Registry::new();
    let invoked = Arc::new(AtomicBool::new(false));
    let i = invoked.clone();
    original.register(
        HOOK_TYPE_BUILTIN,
        Arc::new(move |_, _| {
            i.store(true, Ordering::SeqCst);
            anyhow::bail!("custom policy rejected hook")
        }),
    );
    let clone = original.clone_registry();
    let factory = clone.lookup(HOOK_TYPE_BUILTIN).unwrap();
    let err = match factory(&HandlerEnv::default(), &Hook::default()) {
        Ok(_) => panic!("factory must fail"),
        Err(e) => e,
    };
    assert!(err.to_string().contains("custom policy"), "{err}");
    assert!(invoked.load(Ordering::SeqCst));
    // Command hooks stay registered on the clone too.
    assert!(clone.lookup(HOOK_TYPE_COMMAND).is_some());
}
