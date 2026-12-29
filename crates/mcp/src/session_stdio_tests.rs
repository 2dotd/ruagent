//! Port of Go `pkg/tools/mcp/session_stdio_test.go`: session-owned stdio
//! toolsets ([`Toolset::new_session_command`]) against a real child
//! process.
//!
//! Deviations:
//! - Go re-executes the test binary as the server (`TestSessionStdioHelper`);
//!   libtest writes to stdout before a test body runs, so the helper is the
//!   `stdio_test_server` example (examples/stdio_test_server.rs), built
//!   next to the test binary (on demand when the run skipped examples).
//! - Go's `context.WithTimeout` deadlines become a child context cancelled
//!   by a timer; the supervisor reports caller cancellation as the
//!   `Canceled` sentinel where Go returns `context.DeadlineExceeded`
//!   (docs/port/mcp.md, "Stop deadline").

use std::path::PathBuf;
use std::sync::atomic::{AtomicI32, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use ruagent_core::tools::{NoopRuntime, Tool, ToolCall};
use ruagent_core::Context;
use ruagent_tools::lifecycle::State;

use crate::stdio::StdioMcpClient;
use crate::toolset::Toolset;

const WAIT: Duration = Duration::from_secs(5);

/// The helper server binary: `target/<profile>/examples/stdio_test_server`
/// beside this test binary's `deps/` dir. A filtered or `--lib` run does
/// not build examples, so the first caller builds it through the cargo
/// that runs the tests (`CARGO`).
fn helper_server() -> PathBuf {
    static BUILT: std::sync::OnceLock<PathBuf> = std::sync::OnceLock::new();
    BUILT
        .get_or_init(|| {
            let exe = std::env::current_exe().expect("test binary path");
            let dir = exe
                .parent()
                .and_then(|deps| deps.parent())
                .expect("target dir");
            let path = dir
                .join("examples")
                .join(format!("stdio_test_server{}", std::env::consts::EXE_SUFFIX));
            if !path.exists() {
                let cargo = std::env::var("CARGO").unwrap_or_else(|_| "cargo".to_string());
                let status = std::process::Command::new(cargo)
                    .args([
                        "build",
                        "--quiet",
                        "--example",
                        "stdio_test_server",
                        "--manifest-path",
                    ])
                    .arg(concat!(env!("CARGO_MANIFEST_DIR"), "/Cargo.toml"))
                    .status()
                    .expect("run cargo build for the helper server");
                assert!(
                    status.success(),
                    "building the stdio_test_server example failed"
                );
            }
            assert!(path.exists(), "{} missing", path.display());
            path
        })
        .clone()
}

/// Go `sessionTestToolset` (session_stdio_test.go:92-105). The tempdir
/// holds the markers; Go's `t.Cleanup(ts.Stop)` is the guard's drop.
struct SessionFixture {
    ts: Arc<Toolset>,
    marker: String,
    _wd: tempfile::TempDir,
}

impl Drop for SessionFixture {
    fn drop(&mut self) {
        let ts = Arc::clone(&self.ts);
        // Best effort, like Go's 1s-bounded cleanup Stop.
        if let Ok(handle) = tokio::runtime::Handle::try_current() {
            handle.spawn(async move {
                let ctx = deadline(Duration::from_secs(1));
                let _ = ts.stop(&ctx).await;
            });
        }
    }
}

fn session_test_toolset(mode: &str) -> SessionFixture {
    let wd = tempfile::tempdir().unwrap();
    let marker = wd.path().join("server").to_string_lossy().into_owned();
    let mut env: Vec<String> = std::env::vars().map(|(k, v)| format!("{k}={v}")).collect();
    env.extend([
        "MCP_SESSION_HELPER=1".to_string(),
        format!("MCP_MODE={mode}"),
        format!("MCP_MARKER={marker}"),
    ]);
    let ts = Toolset::new_session_command(
        "session",
        helper_server().to_str().unwrap(),
        Vec::new(),
        env,
        wd.path().to_str().unwrap(),
    );
    SessionFixture {
        ts,
        marker,
        _wd: wd,
    }
}

/// Go `context.WithTimeout(ctx, d)`.
fn deadline(d: Duration) -> Context {
    let ctx = Context::background().child();
    let cancel = ctx.cancel.clone();
    tokio::spawn(async move {
        tokio::time::sleep(d).await;
        cancel.cancel();
    });
    ctx
}

/// Go `require.Eventually(cond, 5s, 1ms)`.
async fn eventually(what: &str, cond: impl Fn() -> bool) {
    let start = Instant::now();
    while !cond() {
        assert!(start.elapsed() < WAIT, "condition never held: {what}");
        tokio::time::sleep(Duration::from_millis(1)).await;
    }
}

fn exists(path: String) -> bool {
    std::path::Path::new(&path).exists()
}

async fn call(
    tool: &Tool,
    args: &str,
) -> ruagent_core::Result<ruagent_core::tools::ToolCallResult> {
    let handler = tool.handler.clone().expect("MCP tool handler");
    handler
        .call(
            &Context::background(),
            &ToolCall::function("", &tool.name, args),
            &NoopRuntime,
        )
        .await
}

/// Go `TestSessionStdioStartAfterStop` (session_stdio_test.go:107).
#[tokio::test]
async fn session_stdio_start_after_stop() {
    let fx = session_test_toolset("normal");
    let ctx = Context::background();
    for _ in 0..3 {
        fx.ts.start(&ctx).await.expect("start");
        let available = fx.ts.list_tools(&ctx).await.expect("tools");
        let mut found = false;
        for tool in available.iter().filter(|t| t.name == "session_ping") {
            let result = call(tool, "{}").await.expect("ping");
            assert_eq!(result.output, "pong");
            found = true;
        }
        assert!(found);
        fx.ts.stop(&ctx).await.expect("stop");
        assert!(!fx.ts.is_started());
    }
}

/// Go `TestSessionStdioSetupCancellation` (session_stdio_test.go:130).
#[tokio::test]
async fn session_stdio_setup_cancellation() {
    let fx = session_test_toolset("hang-init");
    let ctx = Context::background().child();
    let done = {
        let ts = Arc::clone(&fx.ts);
        let ctx = ctx.clone();
        tokio::spawn(async move { ts.start(&ctx).await })
    };
    eventually("helper started", || {
        exists(format!("{}.started", fx.marker))
    })
    .await;
    ctx.cancel.cancel();
    let result = tokio::time::timeout(WAIT, done)
        .await
        .expect("startup cancellation did not reap the child")
        .unwrap();
    assert!(result.is_err());
    fx.ts.stop(&Context::background()).await.expect("stop");
}

/// Go `TestSessionStdioSurvivesSetupAndDoesNotReconnect`
/// (session_stdio_test.go:148).
#[tokio::test]
async fn session_stdio_survives_setup_and_does_not_reconnect() {
    let fx = session_test_toolset("normal");
    let ctx = Context::background().child();
    fx.ts.start(&ctx).await.expect("start");
    ctx.cancel.cancel();
    let available = fx
        .ts
        .list_tools(&Context::background())
        .await
        .expect("tools");
    for name in ["session_ping", "session_exit"] {
        for tool in available.iter().filter(|t| t.name == name) {
            let result = call(tool, "{}").await;
            if name == "session_ping" {
                assert_eq!(result.expect("ping").output, "pong");
            } else {
                assert!(result.is_err(), "exit must fail the call");
            }
        }
    }
    eventually("toolset stopped", || !fx.ts.is_started()).await;
    assert!(fx.ts.list_tools(&Context::background()).await.is_err());
    assert!(exists(format!("{}.started", fx.marker)));
    fx.ts.stop(&Context::background()).await.expect("stop");
}

/// Go `TestSessionStdioStopUnblocksPipeWrite` (session_stdio_test.go:175).
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn session_stdio_stop_unblocks_pipe_write() {
    let fx = session_test_toolset("block-pipe");
    let ctx = Context::background();
    fx.ts.start(&ctx).await.expect("start");
    let available = fx.ts.list_tools(&ctx).await.expect("tools");
    assert_eq!(available.len(), 1);
    let tool = available[0].clone();
    eventually("helper blocked", || {
        exists(format!("{}.blocked", fx.marker))
    })
    .await;
    let args = serde_json::to_string(&serde_json::json!({"payload": "x".repeat(2 * 1024 * 1024)}))
        .unwrap();
    let called = tokio::spawn(async move { call(&tool, &args).await });
    let stopped = {
        let ts = Arc::clone(&fx.ts);
        tokio::spawn(async move { ts.stop(&Context::background()).await })
    };
    eventually("supervisor stopped", || {
        fx.ts.state().state == State::STOPPED
    })
    .await;
    let err = fx
        .ts
        .stop(&deadline(Duration::from_millis(100)))
        .await
        .expect_err("a stop waiting on the blocked one hits its deadline");
    assert!(
        matches!(err, ruagent_core::Error::Cancelled) || err.to_string().contains("cancel"),
        "{err}"
    );
    let first = tokio::time::timeout(WAIT, stopped)
        .await
        .expect("stop did not kill the blocked subprocess")
        .unwrap();
    let err = first.expect_err("the blocked stop reports the forced close");
    assert!(err.to_string().contains("cancel"), "{err}");
    let result = tokio::time::timeout(WAIT, called)
        .await
        .expect("tool call remained blocked after stop")
        .unwrap();
    assert!(result.is_err());
}

/// Go `TestSessionStdioResumeRefreshesDiscovery` (session_stdio_test.go:215).
#[tokio::test]
async fn session_stdio_resume_refreshes_discovery() {
    let fx = session_test_toolset("discovery");
    let ctx = Context::background();
    for name in ["before", "after"] {
        std::fs::write(format!("{}.capabilities", fx.marker), name).unwrap();
        fx.ts.start(&ctx).await.expect("start");
        let available = fx.ts.list_tools(&ctx).await.expect("tools");
        assert_eq!(available.len(), 1);
        assert_eq!(available[0].name, format!("session_{name}"));
        let prompts = fx.ts.list_prompts(&ctx).await.expect("prompts");
        assert_eq!(prompts.len(), 1);
        assert_eq!(prompts[0].name, name);
        fx.ts.stop(&ctx).await.expect("stop");
    }
}

/// Go `TestSessionStdioResumeWaitsForCleanup` (session_stdio_test.go:235):
/// the wrapped `processCancel` parks the stop's force-close until
/// released. Multi-thread: the parked closure blocks its worker, like the
/// Go goroutine.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn session_stdio_resume_waits_for_cleanup() {
    let fx = session_test_toolset("normal");
    let ctx = Context::background();
    fx.ts.start(&ctx).await.expect("start");
    let (cleaning_tx, cleaning_rx) = tokio::sync::oneshot::channel::<()>();
    let (release_tx, release_rx) = std::sync::mpsc::channel::<()>();
    let client = fx
        .ts
        .client()
        .as_any()
        .downcast_ref::<StdioMcpClient>()
        .expect("stdio client");
    {
        let mut slot = client.process_cancel.lock().unwrap();
        let cancel_process = slot.clone().expect("owned session installs processCancel");
        let cleanups = Arc::new(AtomicI32::new(0));
        let cleaning_tx = std::sync::Mutex::new(Some(cleaning_tx));
        let release_rx = std::sync::Mutex::new(release_rx);
        *slot = Some(Arc::new(move || {
            if cleanups.fetch_add(1, Ordering::SeqCst) == 0 {
                if let Some(tx) = cleaning_tx.lock().unwrap().take() {
                    let _ = tx.send(());
                }
                let _ = release_rx.lock().unwrap().recv();
            }
            cancel_process();
        }));
    }
    let stopped = {
        let ts = Arc::clone(&fx.ts);
        tokio::spawn(async move { ts.stop(&Context::background()).await })
    };
    tokio::time::timeout(WAIT, cleaning_rx)
        .await
        .expect("cleanup started")
        .unwrap();
    assert!(
        fx.ts
            .start(&deadline(Duration::from_millis(20)))
            .await
            .is_err(),
        "start must wait for the stop's cleanup"
    );
    release_tx.send(()).unwrap();
    stopped.await.unwrap().expect("stop");
    fx.ts.start(&ctx).await.expect("start after cleanup");
    let available = fx.ts.list_tools(&ctx).await.expect("tools");
    let ping = available
        .iter()
        .find(|t| t.name == "session_ping")
        .expect("ping tool missing after resume");
    assert_eq!(call(ping, "{}").await.expect("ping").output, "pong");
}
