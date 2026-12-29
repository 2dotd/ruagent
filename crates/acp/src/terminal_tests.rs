//! Important-path tests for the client-terminal shell (Go
//! terminal_test.go): request shape, exit/output mapping, definitive vs
//! unknown create failures, release failure, output tail. A child of
//! `prompt_tests` to share its peer fixture.

use ruagent_config::latest::Toolset as ToolsetConfig;
use ruagent_configload::config::RuntimeConfig;
use ruagent_core::tools::{NoopRuntime, ToolCall, ToolCallResult};

use super::*;
use crate::terminal::{
    new_terminal_toolset, terminal_output_tail, TerminalManager, TerminalOwner,
    TERMINAL_OUTPUT_LIMIT,
};

type Reply = Box<dyn Fn(&str, &Value) -> std::result::Result<Value, Value> + Send>;

struct Fx {
    fx: RunAgentFixture,
    manager: Arc<TerminalManager>,
    wd: tempfile::TempDir,
}

fn fixture() -> Fx {
    let fx = RunAgentFixture::new(Arc::new(FakeRuntime {
        events: Vec::new(),
        on_run_stream: None,
        resume_calls: Mutex::new(Vec::new()),
    }));
    let manager = TerminalManager::new(Some(Arc::downgrade(&fx._conn)), TEST_SESSION_ID);
    Fx {
        fx,
        manager,
        wd: tempfile::tempdir().unwrap(),
    }
}

impl Fx {
    async fn shell(&mut self, cmd: &str, reply: Reply) -> (ToolCallResult, Vec<(String, Value)>) {
        let mut rc = RuntimeConfig::default();
        rc.config.working_dir = self.wd.path().to_str().unwrap().to_string();
        let cfg = ToolsetConfig {
            r#type: "shell".into(),
            ..Default::default()
        };
        let ts = new_terminal_toolset(&Context::background(), &cfg, &rc)
            .await
            .unwrap();
        let tool = ts
            .tools(&Context::background())
            .await
            .unwrap()
            .into_iter()
            .find(|t| t.name == "shell")
            .unwrap();
        let handler = tool.handler.unwrap();
        let ctx = Context::background().with_value(TerminalOwner(Arc::clone(&self.manager)));
        let call = ToolCall::function("call-1", "shell", json!({"cmd": cmd}).to_string());
        let task =
            tokio::spawn(async move { handler.call(&ctx, &call, &NoopRuntime).await.unwrap() });
        let mut seen = Vec::new();
        loop {
            tokio::select! {
                line = self.fx.lines.recv() => {
                    let msg: Value = serde_json::from_str(&line.expect("peer open")).unwrap();
                    let (Some(id), Some(method)) = (msg.get("id"), msg["method"].as_str()) else {
                        continue;
                    };
                    seen.push((method.to_string(), msg["params"].clone()));
                    let response = match reply(method, &msg["params"]) {
                        Ok(result) => json!({"jsonrpc": "2.0", "id": id, "result": result}),
                        Err(error) => json!({"jsonrpc": "2.0", "id": id, "error": error}),
                    };
                    self.fx
                        ._peer_write
                        .write_all(format!("{response}\n").as_bytes())
                        .await
                        .unwrap();
                }
                () = async { while !task.is_finished() { tokio::time::sleep(Duration::from_millis(5)).await; } } => {
                    return (task.await.unwrap(), seen);
                }
            }
        }
    }
}

fn client(exit: Value, output: &'static str) -> Reply {
    Box::new(move |method, _| match method {
        "terminal/create" => Ok(json!({"terminalId": "term-1"})),
        "terminal/wait_for_exit" => Ok(exit.clone()),
        "terminal/output" => Ok(json!({"output": output, "truncated": false})),
        _ => Ok(json!({})),
    })
}

/// Go `TestClientTerminalShellRequestAndEnvironment` (terminal_test.go:158):
/// the command runs through the trusted interpreter in the working dir,
/// with the output limit, and the terminal is released.
#[tokio::test]
async fn shell_request_shape_and_release() {
    let mut fx = fixture();
    let wd = fx.wd.path().to_str().unwrap().to_string();
    let (result, seen) = fx
        .shell("echo hi", client(json!({"exitCode": 0}), "hi\n"))
        .await;
    assert!(!result.is_error, "{}", result.output);
    assert_eq!(result.output, "hi");
    let methods: Vec<&str> = seen.iter().map(|(m, _)| m.as_str()).collect();
    assert_eq!(
        methods,
        [
            "terminal/create",
            "terminal/wait_for_exit",
            "terminal/output",
            "terminal/release"
        ]
    );
    let create = &seen[0].1;
    assert_eq!(create["command"], "/bin/sh");
    assert_eq!(create["args"], json!(["-c", "echo hi"]));
    assert_eq!(create["cwd"], wd);
    assert_eq!(create["outputByteLimit"], TERMINAL_OUTPUT_LIMIT as i64);
    assert_eq!(create["sessionId"], TEST_SESSION_ID);
    assert!(fx.manager.failure().is_none());
}

/// Go `TestClientTerminalOutputAndFailures` (terminal_test.go:215).
#[tokio::test]
async fn shell_exit_status_signal_and_missing_status() {
    for (exit, want, is_error) in [
        (
            json!({"exitCode": 2}),
            "Error executing command: exit status 2\nOutput: boom",
            false,
        ),
        (
            json!({"signal": "SIGKILL"}),
            "Error executing command: signal SIGKILL\nOutput: boom",
            false,
        ),
        (
            json!({}),
            "ACP terminal returned no exit status\nOutput: boom",
            true,
        ),
    ] {
        let mut fx = fixture();
        let (result, _) = fx.shell("false", client(exit, "boom")).await;
        assert_eq!(result.output, want);
        assert_eq!(result.is_error, is_error, "{want}");
    }
}

/// Go `TestClientTerminalDefinitiveRejectionDoesNotPoisonOwner` and
/// `TestClientTerminalTimeoutAndUnknownCreate` (terminal_test.go:628,
/// 315): a -32602 rejection leaves the session usable; an internal error
/// makes the create outcome unknown and blocks further work.
#[tokio::test]
async fn create_rejection_vs_unknown_outcome() {
    let mut fx = fixture();
    let (result, seen) = fx
        .shell(
            "ls",
            Box::new(|_, _| Err(json!({"code": -32602, "message": "Invalid params"}))),
        )
        .await;
    assert!(result.is_error);
    assert!(
        result.output.starts_with("terminal creation rejected"),
        "{}",
        result.output
    );
    assert_eq!(seen.len(), 1);
    assert!(fx.manager.failure().is_none());

    let (result, _) = fx
        .shell(
            "ls",
            Box::new(|_, _| Err(json!({"code": -32603, "message": "Internal error"}))),
        )
        .await;
    assert!(result.is_error);
    assert!(
        result.output.contains("outcome is unknown"),
        "{}",
        result.output
    );
    assert!(fx.manager.failure().is_some());
    let (result, seen) = fx
        .shell("ls", Box::new(|m, _| panic!("unexpected {m}")))
        .await;
    assert!(result.is_error);
    assert!(seen.is_empty());
}

/// Go `TestClientTerminalReleaseRetriesOnlyDuringFinalCleanup`
/// (terminal_test.go:349): a failed release reports the unresolved
/// cleanup and blocks the owner until session cleanup releases it.
#[tokio::test]
async fn release_failure_blocks_until_cleanup() {
    let mut fx = fixture();
    let (result, _) = fx
        .shell(
            "ls",
            Box::new(|method, _| match method {
                "terminal/create" => Ok(json!({"terminalId": "term-1"})),
                "terminal/wait_for_exit" => Ok(json!({"exitCode": 0})),
                "terminal/output" => Ok(json!({"output": "", "truncated": false})),
                _ => Err(json!({"code": -32603, "message": "Internal error"})),
            }),
        )
        .await;
    assert!(result.is_error);
    assert!(
        result.output.contains("release failed"),
        "{}",
        result.output
    );
    assert!(fx.manager.failure().is_some());
}

/// Go `terminalOutputTail` (terminal_tool.go:186): the retained tail starts
/// on a char boundary and is flagged.
#[test]
fn output_tail_keeps_char_boundary() {
    assert_eq!(terminal_output_tail("ok", false), "ok");
    assert_eq!(
        terminal_output_tail("ok", true),
        "[Terminal output truncated; showing retained tail.]\nok"
    );
    let long = format!("é{}", "a".repeat(TERMINAL_OUTPUT_LIMIT - 1));
    let tail = terminal_output_tail(&long, false);
    let body = tail
        .strip_prefix("[Terminal output truncated; showing retained tail.]\n")
        .unwrap();
    assert_eq!(body.len(), TERMINAL_OUTPUT_LIMIT - 1);
}
