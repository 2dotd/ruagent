//! Edge cases Go does not cover: timeouts, error policies, malformed
//! output, cancellation, unicode, and concurrent dispatch.

use std::time::Duration;

use super::helpers::*;
use crate::config::Hook;
use crate::executor::Executor;
use crate::handler::Registry;
use crate::types::{EventType, HookResult, Input, Output};

fn tool_input() -> Input {
    Input {
        session_id: "s".into(),
        tool_name: "shell".into(),
        ..Default::default()
    }
}

async fn run_command(event: EventType, hook: Hook) -> HookResult {
    let t = tempfile::tempdir().unwrap();
    let cfg = config_with_flat_hook(&event, hook);
    Executor::new(Some(&cfg), t.path().to_str().unwrap(), None)
        .dispatch(&ctx(), &event, &mut tool_input())
        .await
        .unwrap()
}

fn with_on_error(command: &str, policy: &str) -> Hook {
    Hook {
        on_error: policy.into(),
        ..cmd_hook(command)
    }
}

#[tokio::test]
async fn command_timeout_fails_closed_on_pre_tool_use() {
    let hook = Hook {
        timeout: 1,
        ..cmd_hook("sleep 10")
    };
    let start = std::time::Instant::now();
    let r = run_command(EventType::PRE_TOOL_USE, hook).await;
    assert!(start.elapsed() < Duration::from_secs(9), "the timeout must kill the hook");
    assert!(!r.allowed, "{r:?}");
    assert_eq!(r.exit_code, -1);
    assert!(r.message.contains("timed out after 1s"), "{r:?}");
    assert_eq!(r.failed_hooks.len(), 1);
}

#[tokio::test]
async fn non_zero_exit_warns_on_non_fail_closed_event() {
    let r = run_command(EventType::POST_TOOL_USE, cmd_hook("exit 1")).await;
    assert!(r.allowed, "{r:?}");
    assert!(r.message.is_empty(), "{r:?}");
    assert!(r.system_message.contains("post_tool_use hook failed"), "{r:?}");
    assert!(r.system_message.contains("exited with status 1"), "{r:?}");
}

#[tokio::test]
async fn on_error_ignore_drops_the_failure() {
    let r = run_command(EventType::POST_TOOL_USE, with_on_error("exit 1", "ignore")).await;
    assert!(r.allowed, "{r:?}");
    assert!(r.system_message.is_empty(), "{r:?}");
    // The failure is still reported to the runtime.
    assert_eq!(r.failed_hooks.len(), 1);
}

#[tokio::test]
async fn on_error_block_denies_non_fail_closed_event() {
    let r = run_command(EventType::POST_TOOL_USE, with_on_error("exit 1", "block")).await;
    assert!(!r.allowed, "{r:?}");
    assert_eq!(r.exit_code, -1);
    assert!(r.message.contains("exited with status 1"), "{r:?}");
}

#[tokio::test]
async fn malformed_json_stdout_is_a_failure() {
    let r = run_command(EventType::PRE_TOOL_USE, cmd_hook("echo '{'")).await;
    assert!(!r.allowed, "{r:?}");
    assert!(r.message.contains("invalid hook output"), "{r:?}");
}

#[tokio::test]
async fn trailing_json_stdout_is_a_failure() {
    let r = run_command(EventType::PRE_TOOL_USE, cmd_hook("echo '{} {}'")).await;
    assert!(!r.allowed, "{r:?}");
    assert!(r.message.contains("single JSON object"), "{r:?}");
}

#[tokio::test]
async fn strict_output_rejects_plain_text() {
    let hook = Hook {
        strict_output: true,
        ..cmd_hook("echo 'hello'")
    };
    let r = run_command(EventType::SESSION_START, hook).await;
    assert!(r.allowed, "session_start cannot block: {r:?}");
    assert!(r.additional_context.is_empty(), "{r:?}");
    assert!(
        r.system_message.contains("strict_output requires a JSON object"),
        "{r:?}"
    );
}

#[tokio::test]
async fn strict_output_rejects_unknown_field() {
    let hook = Hook {
        strict_output: true,
        ..cmd_hook(r#"echo '{"bogus":1}'"#)
    };
    let r = run_command(EventType::PRE_TOOL_USE, hook).await;
    assert!(!r.allowed, "{r:?}");
    assert!(r.message.contains(r#"unknown field "bogus""#), "{r:?}");

    // Without strict_output the unknown field is ignored.
    let r = run_command(EventType::PRE_TOOL_USE, cmd_hook(r#"echo '{"bogus":1}'"#)).await;
    assert!(r.allowed, "{r:?}");
}

#[tokio::test]
async fn unicode_stdout_becomes_context() {
    const TEXT: &str = "héllo 世界 🎉";
    let command = if cfg!(windows) {
        // Windows PowerShell otherwise encodes redirected output with the OEM code page.
        format!("[Console]::OutputEncoding = [Text.Encoding]::UTF8; echo '{TEXT}'")
    } else {
        format!("echo '{TEXT}'")
    };
    let r = run_command(EventType::SESSION_START, cmd_hook(&command)).await;
    assert!(r.allowed, "{r:?}");
    assert_eq!(r.additional_context, TEXT);
}

fn wait_registry() -> std::sync::Arc<Registry> {
    let r = Registry::new();
    register_wait(&r, "wait");
    std::sync::Arc::new(r)
}

#[tokio::test(start_paused = true)]
async fn cancelled_builtin_fails_closed_or_warns() {
    for (event, fail_closed) in [(EventType::PRE_TOOL_USE, true), (EventType::SESSION_START, false)] {
        let cfg = config_with_flat_hook(&event, builtin("wait", &[]));
        let exec = Executor::with_registry(Some(&cfg), "", None, Some(wait_registry()));
        let c = ctx();
        let cancel = c.cancel.clone();
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(100)).await;
            cancel.cancel();
        });
        let r = exec.dispatch(&c, &event, &mut tool_input()).await.unwrap();
        assert_eq!(r.allowed, !fail_closed, "{event}: {r:?}");
        let text = if fail_closed { &r.message } else { &r.system_message };
        assert!(text.contains("cancelled"), "{event}: {r:?}");
    }
}

#[tokio::test(start_paused = true)]
async fn builtin_timeout_fails_closed() {
    let hook = Hook {
        timeout: 1,
        ..builtin("wait", &[])
    };
    let cfg = config_with_flat_hook(&EventType::PRE_TOOL_USE, hook);
    let r = Executor::with_registry(Some(&cfg), "", None, Some(wait_registry()))
        .dispatch(&ctx(), &EventType::PRE_TOOL_USE, &mut tool_input())
        .await
        .unwrap();
    assert!(!r.allowed, "{r:?}");
    assert_eq!(r.exit_code, -1);
    assert!(r.message.contains("timed out after 1s"), "{r:?}");
}

#[tokio::test(start_paused = true)]
async fn unknown_event_is_an_error() {
    for cfg in [None, Some(config_with_flat_hook(&EventType::STOP, builtin("x", &[])))] {
        let exec = Executor::new(cfg.as_ref(), "", None);
        let err = exec
            .dispatch(&ctx(), &EventType::new("no_such_event"), &mut Input::default())
            .await
            .unwrap_err();
        assert!(err.to_string().contains("unknown hook event"), "{err}");
    }
}

#[tokio::test(start_paused = true)]
async fn concurrent_dispatches_share_an_executor() {
    let registry = registry_with("echo", |_, input, _| {
        Ok(Output::additional_context(
            EventType::USER_PROMPT_SUBMIT,
            format!("seen {}", input.prompt),
        ))
    });
    let cfg = config_with_flat_hook(&EventType::USER_PROMPT_SUBMIT, builtin("echo", &[]));
    let exec = Executor::with_registry(Some(&cfg), "/work", None, Some(registry));
    let run = |prompt: &str| {
        let exec = exec.clone();
        let mut input = Input {
            prompt: prompt.into(),
            ..Default::default()
        };
        async move {
            let r = exec
                .dispatch(&ctx(), &EventType::USER_PROMPT_SUBMIT, &mut input)
                .await
                .unwrap();
            (r, input)
        }
    };
    let ((a, ia), (b, ib), (c, ic)) = tokio::join!(run("a"), run("b"), run("c"));
    assert_eq!(a.additional_context, "seen a");
    assert_eq!(b.additional_context, "seen b");
    assert_eq!(c.additional_context, "seen c");
    for input in [ia, ib, ic] {
        assert_eq!(input.hook_event_name, EventType::USER_PROMPT_SUBMIT);
        assert_eq!(input.cwd, "/work", "dispatch defaults cwd to the working dir");
    }
}
