//! Port of `pkg/hooks/hooks_test.go`.

use std::time::Duration;

use serde_json::{json, Value};

use super::helpers::*;
use crate::config::{Config, Hook, MatcherConfig, HOOK_TYPE_COMMAND};
use crate::executor::Executor;
use crate::handler::{HandlerEnv, Registry};
use crate::types::{EventType, Input, Output};

fn tmp() -> tempfile::TempDir {
    tempfile::tempdir().unwrap()
}

fn wd(t: &tempfile::TempDir) -> &str {
    t.path().to_str().unwrap()
}

fn pre_tool(matcher: &str, hooks: Vec<Hook>) -> Config {
    Config {
        pre_tool_use: vec![MatcherConfig {
            matcher: matcher.into(),
            hooks: hooks.into(),
            ..Default::default()
        }]
        .into(),
        ..Default::default()
    }
}

fn tool_input() -> Input {
    Input {
        session_id: "test-session".into(),
        tool_name: "shell".into(),
        tool_use_id: "test-id".into(),
        ..Default::default()
    }
}

#[test]
fn hook_get_timeout() {
    for (name, timeout, want) in [
        ("default timeout", 0, 60),
        ("negative timeout uses default", -1, 60),
        ("custom timeout", 30, 30),
    ] {
        let h = Hook {
            timeout,
            ..Default::default()
        };
        assert_eq!(h.get_timeout().to_std(), Duration::from_secs(want), "{name}");
    }
}

#[test]
fn config_is_empty() {
    assert!(Config::is_empty(Some(&Config::default())));
    assert!(Config::is_empty(None));
    let m = || {
        vec![MatcherConfig {
            matcher: "*".into(),
            ..Default::default()
        }]
        .into()
    };
    let h = || vec![cmd_hook("")].into();
    let cases: Vec<(&str, Config)> = vec![
        ("pre_tool_use", Config { pre_tool_use: m(), ..Default::default() }),
        ("post_tool_use", Config { post_tool_use: m(), ..Default::default() }),
        ("session_start", Config { session_start: h(), ..Default::default() }),
        ("session_end", Config { session_end: h(), ..Default::default() }),
        ("on_user_input", Config { on_user_input: h(), ..Default::default() }),
        ("stop", Config { stop: h(), ..Default::default() }),
        ("notification", Config { notification: h(), ..Default::default() }),
        ("before_compaction", Config { before_compaction: h(), ..Default::default() }),
        ("after_compaction", Config { after_compaction: h(), ..Default::default() }),
        ("turn_end", Config { turn_end: h(), ..Default::default() }),
        ("tool_input_transform", Config { tool_input_transform: m(), ..Default::default() }),
        ("tool_guard", Config { tool_guard: m(), ..Default::default() }),
    ];
    for (name, cfg) in cases {
        assert!(!Config::is_empty(Some(&cfg)), "with {name}");
    }
}

#[test]
fn input_to_json() {
    let mut tool_input = serde_json::Map::new();
    tool_input.insert("cmd".into(), json!("ls -la"));
    tool_input.insert("cwd".into(), json!("."));
    let input = Input {
        session_id: "sess-123".into(),
        cwd: "/tmp".into(),
        hook_event_name: EventType::PRE_TOOL_USE,
        tool_name: "shell".into(),
        tool_use_id: "tool-456".into(),
        tool_input,
        ..Default::default()
    };
    let parsed: Value = serde_json::from_slice(&input.to_json().unwrap()).unwrap();
    assert_eq!(parsed["session_id"], "sess-123");
    assert_eq!(parsed["cwd"], "/tmp");
    assert_eq!(parsed["hook_event_name"], "pre_tool_use");
    assert_eq!(parsed["tool_name"], "shell");
    assert_eq!(parsed["tool_use_id"], "tool-456");
}

#[test]
fn output_should_continue() {
    assert!(Output::default().should_continue());
    let o = |c| Output {
        r#continue: Some(c),
        ..Default::default()
    };
    assert!(o(true).should_continue());
    assert!(!o(false).should_continue());
}

#[test]
fn output_is_blocked() {
    let o = |d: &str| Output {
        decision: d.into(),
        ..Default::default()
    };
    assert!(!o("").is_blocked());
    assert!(o("block").is_blocked());
    assert!(!o("allow").is_blocked());
}

#[test]
fn new_executor() {
    let cfg = pre_tool("shell|edit_file", vec![cmd_hook("echo pre")]);
    let exec = Executor::new(Some(&cfg), "/tmp", Some(vec!["FOO=bar".into()]));
    assert!(exec.has(&EventType::PRE_TOOL_USE));
    for e in [
        EventType::POST_TOOL_USE,
        EventType::SESSION_START,
        EventType::SESSION_END,
        EventType::STOP,
        EventType::NOTIFICATION,
    ] {
        assert!(!exec.has(&e), "{e}");
    }
}

#[test]
fn executor_nil_config() {
    let exec = Executor::new(None, "/tmp", None);
    assert!(!exec.has(&EventType::PRE_TOOL_USE));
}

#[test]
fn compiled_matcher_match_tool() {
    for (name, matcher, tool, want) in [
        ("wildcard matches any", "*", "shell", true),
        ("empty matcher matches any", "", "shell", true),
        ("exact match", "shell", "shell", true),
        ("exact match fails", "shell", "edit_file", false),
        ("alternation match first", "shell|edit_file", "shell", true),
        ("alternation match second", "shell|edit_file", "edit_file", true),
        ("alternation no match", "shell|edit_file", "write_file", false),
        ("regex pattern", "mcp__.*", "mcp__github_list_repos", true),
        ("regex pattern no match", "mcp__.*", "shell", false),
    ] {
        let cfg = pre_tool(matcher, vec![cmd_hook("echo test")]);
        let exec = Executor::new(Some(&cfg), "/tmp", None);
        let m = exec.matchers(&EventType::PRE_TOOL_USE);
        assert_eq!(m.len(), 1, "{name}");
        assert_eq!(m[0].matches(tool), want, "{name}");
    }
}

#[tokio::test]
async fn execute_pre_tool_use_with_echo_command() {
    let t = tmp();
    let cfg = pre_tool("*", vec![cmd_hook("echo 'test'")]);
    let r = Executor::new(Some(&cfg), wd(&t), None)
        .dispatch(&ctx(), &EventType::PRE_TOOL_USE, &mut tool_input())
        .await
        .unwrap();
    assert!(r.allowed, "{r:?}");
}

#[tokio::test]
async fn execute_pre_tool_use_blocking_exit_code() {
    let t = tmp();
    let cfg = pre_tool("*", vec![cmd_hook("exit 2")]);
    let r = Executor::new(Some(&cfg), wd(&t), None)
        .dispatch(&ctx(), &EventType::PRE_TOOL_USE, &mut tool_input())
        .await
        .unwrap();
    assert!(!r.allowed);
    assert_eq!(r.exit_code, 2);
}

#[tokio::test]
async fn execute_pre_tool_use_no_matching_hooks() {
    let t = tmp();
    let cfg = pre_tool("edit_file", vec![cmd_hook("exit 2")]);
    let r = Executor::new(Some(&cfg), wd(&t), None)
        .dispatch(&ctx(), &EventType::PRE_TOOL_USE, &mut tool_input())
        .await
        .unwrap();
    assert!(r.allowed);
}

#[tokio::test]
async fn execute_pre_tool_use_with_json_output() {
    let t = tmp();
    let out = r#"{"decision":"block","reason":"Tool not allowed"}"#;
    let cfg = pre_tool("*", vec![cmd_hook(&format!("echo '{out}'"))]);
    let r = Executor::new(Some(&cfg), wd(&t), None)
        .dispatch(&ctx(), &EventType::PRE_TOOL_USE, &mut tool_input())
        .await
        .unwrap();
    assert!(!r.allowed);
    assert!(r.message.contains("Tool not allowed"), "{r:?}");
}

async fn dispatch_flat(event: EventType, command: &str, mut input: Input) -> crate::types::HookResult {
    let t = tmp();
    let cfg = config_with_flat_hook(&event, cmd_hook(command));
    Executor::new(Some(&cfg), wd(&t), None)
        .dispatch(&ctx(), &event, &mut input)
        .await
        .unwrap()
}

#[tokio::test]
async fn execute_post_tool_use() {
    let mut input = tool_input();
    input.tool_response = Some(json!("command output"));
    let r = dispatch_flat(EventType::POST_TOOL_USE, "echo 'post-hook'", input).await;
    assert!(r.allowed);
}

#[tokio::test]
async fn execute_session_start() {
    let input = Input {
        session_id: "test-session".into(),
        source: "startup".into(),
        ..Default::default()
    };
    let r = dispatch_flat(EventType::SESSION_START, "echo 'session starting'", input).await;
    assert!(r.allowed);
    assert!(r.additional_context.contains("session starting"), "{r:?}");
}

#[tokio::test]
async fn execute_session_end() {
    let input = Input {
        session_id: "test-session".into(),
        reason: "logout".into(),
        ..Default::default()
    };
    assert!(dispatch_flat(EventType::SESSION_END, "echo 'session ending'", input).await.allowed);
}

#[tokio::test]
async fn execute_on_user_input() {
    let r = dispatch_flat(EventType::ON_USER_INPUT, "echo 'user input needed'", Input::default()).await;
    assert!(r.allowed);
}

#[tokio::test]
async fn execute_stop() {
    let input = Input {
        stop_response: "Here is the answer to your question.".into(),
        ..Default::default()
    };
    let r = dispatch_flat(EventType::STOP, "echo 'model stopped'", input).await;
    assert!(r.allowed);
    assert!(r.additional_context.is_empty());
}

async fn run_command_directly(command: &str, input: Input) -> crate::handler::HandlerResult {
    let t = tmp();
    let factory = Registry::new().lookup(HOOK_TYPE_COMMAND).unwrap();
    let handler = factory(
        &HandlerEnv {
            working_dir: wd(&t).into(),
            env: None,
        },
        &cmd_hook(command),
    )
    .unwrap();
    handler.run(&ctx(), &input.to_json().unwrap()).await.unwrap()
}

#[tokio::test]
async fn execute_stop_receives_response_content() {
    let Some(cmd) = print_stdin_json_field_cmd("stop_response") else {
        return; // jq missing
    };
    let input = Input {
        hook_event_name: EventType::STOP,
        stop_response: "final answer content".into(),
        ..Default::default()
    };
    let r = run_command_directly(&cmd, input).await;
    assert!(r.stdout.contains("final answer content"), "{r:?}");
}

#[tokio::test]
async fn execute_notification() {
    let input = Input {
        notification_level: "error".into(),
        notification_message: "Something went wrong".into(),
        ..Default::default()
    };
    assert!(dispatch_flat(EventType::NOTIFICATION, "echo 'notification received'", input).await.allowed);
}

#[tokio::test]
async fn execute_notification_receives_level() {
    let Some(cmd) = print_stdin_json_field_cmd("notification_level") else {
        return;
    };
    let input = Input {
        hook_event_name: EventType::NOTIFICATION,
        notification_level: "warning".into(),
        ..Default::default()
    };
    let r = run_command_directly(&cmd, input).await;
    assert_eq!(r.exit_code, 0);
    assert!(r.stdout.contains("warning"), "{r:?}");
}

#[tokio::test]
async fn execute_hooks_with_context_cancellation() {
    let t = tmp();
    let mut h = cmd_hook("sleep 10");
    h.timeout = 30;
    let cfg = pre_tool("*", vec![h]);
    let c = ctx();
    let cancel = c.cancel.clone();
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(100)).await;
        cancel.cancel();
    });
    let start = std::time::Instant::now();
    let r = Executor::new(Some(&cfg), wd(&t), None)
        .dispatch(&c, &EventType::PRE_TOOL_USE, &mut tool_input())
        .await
        .unwrap();
    // pre_tool_use fails closed when the hook cannot report a verdict.
    assert!(!r.allowed);
    assert_eq!(r.exit_code, -1);
    assert!(r.message.contains("pre_tool_use hook failed to execute"), "{r:?}");
    assert!(start.elapsed() < Duration::from_secs(8));
}

#[tokio::test]
async fn execute_pre_tool_use_fails_closed_on_nonzero_exit() {
    let t = tmp();
    let cfg = pre_tool("*", vec![cmd_hook("exit 1")]);
    let r = Executor::new(Some(&cfg), wd(&t), None)
        .dispatch(&ctx(), &EventType::PRE_TOOL_USE, &mut tool_input())
        .await
        .unwrap();
    assert!(!r.allowed);
    assert!(r.message.contains("exited with status 1"), "{r:?}");
}

#[tokio::test]
async fn plain_stdout_becomes_additional_context() {
    for ev in [EventType::SESSION_START, EventType::TURN_START] {
        let input = Input {
            session_id: "s".into(),
            tool_name: "shell".into(),
            ..Default::default()
        };
        let r = dispatch_flat(ev.clone(), "echo plain-text-context", input).await;
        assert!(r.allowed);
        assert!(r.additional_context.contains("plain-text-context"), "{ev}");
    }
    for ev in [
        EventType::BEFORE_LLM_CALL,
        EventType::AFTER_LLM_CALL,
        EventType::ON_ERROR,
        EventType::POST_TOOL_USE,
        EventType::STOP,
        EventType::ON_MAX_ITERATIONS,
        EventType::NOTIFICATION,
        EventType::ON_USER_INPUT,
        EventType::SESSION_END,
        EventType::BEFORE_COMPACTION,
        EventType::AFTER_COMPACTION,
        EventType::TURN_END,
    ] {
        let input = Input {
            session_id: "s".into(),
            tool_name: "shell".into(),
            ..Default::default()
        };
        let r = dispatch_flat(ev.clone(), "echo would-be-dropped", input).await;
        assert!(r.allowed, "{ev}");
        assert!(r.additional_context.is_empty(), "{ev} must not surface plain stdout");
    }
}

#[tokio::test]
async fn execute_post_tool_use_does_not_fail_closed_on_error() {
    let t = tmp();
    let mut h = cmd_hook("sleep 10");
    h.timeout = 30;
    let cfg = config_with_flat_hook(&EventType::POST_TOOL_USE, h);
    let c = ctx();
    let cancel = c.cancel.clone();
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(100)).await;
        cancel.cancel();
    });
    let r = Executor::new(Some(&cfg), wd(&t), None)
        .dispatch(&c, &EventType::POST_TOOL_USE, &mut tool_input())
        .await
        .unwrap();
    assert!(r.allowed);
}

fn compaction_input(reason: &str) -> Input {
    Input {
        session_id: "test-session".into(),
        compaction_reason: reason.into(),
        ..Default::default()
    }
}

#[tokio::test]
async fn execute_before_compaction_allowed_by_default() {
    let mut input = compaction_input("threshold");
    input.input_tokens = 100_000;
    input.output_tokens = 5_000;
    input.context_limit = 128_000;
    let r = dispatch_flat(EventType::BEFORE_COMPACTION, "echo 'about to compact'", input).await;
    assert!(r.allowed);
    assert!(r.summary.is_empty());
}

#[tokio::test]
async fn execute_before_compaction_blocks_with_exit_code_2() {
    let r = dispatch_flat(
        EventType::BEFORE_COMPACTION,
        &stderr_exit2_cmd("no compaction please"),
        compaction_input("manual"),
    )
    .await;
    assert!(!r.allowed);
    assert_eq!(r.exit_code, 2);
    assert!(r.stderr.contains("no compaction please"));
    assert_eq!(r.message, "no compaction please");
}

#[tokio::test]
async fn execute_before_compaction_surfaces_summary() {
    let out = r#"{"hook_specific_output":{"hook_event_name":"before_compaction","summary":"hook-supplied summary"}}"#;
    let r = dispatch_flat(
        EventType::BEFORE_COMPACTION,
        &format!("echo '{out}'"),
        compaction_input("manual"),
    )
    .await;
    assert!(r.allowed, "{r:?}");
    assert_eq!(r.summary, "hook-supplied summary");
}

#[tokio::test]
async fn execute_before_compaction_first_summary_wins() {
    let t = tmp();
    let mk = |s: &str| {
        cmd_hook(&format!(
            "echo '{{\"hook_specific_output\":{{\"hook_event_name\":\"before_compaction\",\"summary\":\"{s}\"}}}}'"
        ))
    };
    let cfg = config_with_hooks(&EventType::BEFORE_COMPACTION, vec![mk("first"), mk("second")]);
    let r = Executor::new(Some(&cfg), wd(&t), None)
        .dispatch(&ctx(), &EventType::BEFORE_COMPACTION, &mut compaction_input("manual"))
        .await
        .unwrap();
    assert!(r.allowed);
    // Results aggregate in config order, so the first summary wins deterministically.
    assert_eq!(r.summary, "first");
}

#[tokio::test]
async fn execute_after_compaction_is_observational() {
    let mut input = compaction_input("threshold");
    input.summary = "earlier summary".into();
    assert!(dispatch_flat(EventType::AFTER_COMPACTION, "echo 'compaction done'", input).await.allowed);
}

#[test]
fn input_compaction_fields_serialize() {
    let input = Input {
        session_id: "sess-789".into(),
        hook_event_name: EventType::BEFORE_COMPACTION,
        input_tokens: 120_000,
        output_tokens: 8_000,
        context_limit: 200_000,
        compaction_reason: "overflow".into(),
        ..Default::default()
    };
    let parsed: Value = serde_json::from_slice(&input.to_json().unwrap()).unwrap();
    assert_eq!(parsed["session_id"], "sess-789");
    assert_eq!(parsed["hook_event_name"], "before_compaction");
    assert_eq!(parsed["input_tokens"], 120_000);
    assert_eq!(parsed["output_tokens"], 8_000);
    assert_eq!(parsed["context_limit"], 200_000);
    assert_eq!(parsed["compaction_reason"], "overflow");
    assert!(parsed.get("summary").is_none());
}
