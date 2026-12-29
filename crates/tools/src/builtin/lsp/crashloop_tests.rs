//! Port of `pkg/tools/builtin/lsp/lsp_crashloop_test.go`.
//!
//! Deviation: Go re-executes its test binary as the fake server
//! (`TestMain`); libtest writes to stdout before a test body runs, so the
//! server is the `lsp_fake_server` example, built beside this test binary
//! (on demand when the run skipped examples). Unix-only, like the other
//! process-spawning tool tests in this crate.

use std::path::{Path, PathBuf};
use std::time::Duration;

use super::*;
use crate::lifecycle::{Backoff, CrashLoop, State};
use crate::startable::{StartableOpts, StartableToolSet};

const FAKE_SERVER_ENV: &str = "DOCKER_AGENT_LSP_TEST_FAKE_SERVER_LOG";

/// `target/<profile>/examples/lsp_fake_server`, built through `CARGO` when a
/// filtered or `--lib` run did not build examples.
fn fake_server() -> PathBuf {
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
                .join(format!("lsp_fake_server{}", std::env::consts::EXE_SUFFIX));
            if !path.exists() {
                let cargo = std::env::var("CARGO").unwrap_or_else(|_| "cargo".into());
                let status = std::process::Command::new(cargo)
                    .args([
                        "build",
                        "--quiet",
                        "--example",
                        "lsp_fake_server",
                        "--manifest-path",
                    ])
                    .arg(concat!(env!("CARGO_MANIFEST_DIR"), "/Cargo.toml"))
                    .status()
                    .expect("run cargo build for the fake LSP server");
                assert!(
                    status.success(),
                    "building the lsp_fake_server example failed"
                );
            }
            path
        })
        .clone()
}

/// Go `countSpawns`.
fn count_spawns(path: &Path) -> usize {
    std::fs::read_to_string(path)
        .map(|s| s.lines().filter(|l| !l.trim().is_empty()).count())
        .unwrap_or(0)
}

fn policy() -> Policy {
    Policy {
        backoff: Backoff {
            initial: Duration::from_millis(2),
            max: Duration::from_millis(5),
            multiplier: 2.0,
            jitter: 0.0,
        },
        crash_loop: CrashLoop {
            threshold: 3,
            window: Duration::from_secs(60),
        },
        ..Default::default()
    }
}

fn crashing_tool(spawn_log: &Path, cwd: &Path) -> Arc<LspToolSet> {
    let env = vec![format!("{FAKE_SERVER_ENV}={}", spawn_log.display())];
    LspToolSet::new(
        fake_server().to_string_lossy(),
        Vec::new(),
        env,
        cwd.to_string_lossy(),
        Some(policy()),
    )
}

async fn wait_failed(tool: &LspToolSet) {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    while tool.state().state != State::FAILED {
        assert!(
            tokio::time::Instant::now() < deadline,
            "supervisor did not detect the crash loop"
        );
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
}

fn is_crash_looping(err: &ruagent_core::Error) -> bool {
    crate::errors::find_in::<lc::Error>(err).is_some_and(|e| e.is(Sentinel::CrashLooping))
}

// Go TestLSPTool_CrashLoopArmsBackoffGate: through the startable wrapper,
// a sustained crash loop stops auto-restart, TryStart reports CrashLooping
// without spawning, and the armed gate withholds the next spawn.
#[tokio::test(flavor = "multi_thread")]
async fn crash_loop_arms_backoff_gate() {
    let dir = tempfile::tempdir().unwrap();
    let spawn_log = dir.path().join("spawns.log");
    let tool = crashing_tool(&spawn_log, dir.path());
    let s = StartableToolSet::new(
        tool.clone(),
        StartableOpts::default().with_start_retry_jitter(|d| d),
    );
    let ctx = Context::background();

    assert!(s.try_start(&ctx).await.unwrap());
    wait_failed(&tool).await;

    let at_loop = count_spawns(&spawn_log);
    assert_eq!(
        at_loop, 3,
        "the loop must trip at exactly CrashLoop.Threshold spawns, no more"
    );

    let err = s.try_start(&ctx).await.unwrap_err();
    assert!(is_crash_looping(&err), "{err}");
    assert_eq!(
        count_spawns(&spawn_log),
        at_loop,
        "the crash-loop report must not itself spawn a server"
    );

    assert!(s.try_start(&ctx).await.is_err());
    assert_eq!(
        count_spawns(&spawn_log),
        at_loop,
        "gate must withhold the next spawn until its window elapses"
    );
    let _ = s.stop(&ctx).await;
}

// Go TestLSPTool_CrashLoopPendingReportBlocksDirectToolCalls: the lazy
// per-request path fails fast on the pending report without spawning or
// consuming it; only the next Start consumes it, and the one after reconnects.
#[tokio::test(flavor = "multi_thread")]
async fn crash_loop_pending_report_blocks_direct_tool_calls() {
    let dir = tempfile::tempdir().unwrap();
    let spawn_log = dir.path().join("spawns.log");
    let tool = crashing_tool(&spawn_log, dir.path());
    let ctx = Context::background();

    tool.start(&ctx).await.unwrap();
    wait_failed(&tool).await;
    let at_loop = count_spawns(&spawn_log);
    assert_eq!(at_loop, 3);

    // Go clears the stale fast-path flag by hand (a raw crash does not).
    tool.handler.initialized.store(false, Ordering::Release);

    let err = tool.handler.ensure_initialized(&ctx).await.unwrap_err();
    assert!(err.is(Sentinel::CrashLooping), "{err}");
    assert_eq!(
        count_spawns(&spawn_log),
        at_loop,
        "a direct tool call must not spawn while a crash-loop report is pending"
    );
    assert!(tool
        .handler
        .supervisor
        .pending_crash_loop_error()
        .is_some_and(|e| e.is(Sentinel::CrashLooping)));

    let err = tool.start(&ctx).await.unwrap_err();
    assert!(is_crash_looping(&err), "{err}");
    assert_eq!(
        count_spawns(&spawn_log),
        at_loop,
        "the consuming Start must not itself spawn either"
    );

    tool.start(&ctx).await.unwrap();
    assert_eq!(count_spawns(&spawn_log), at_loop + 1);
    assert!(tool.handler.supervisor.pending_crash_loop_error().is_none());
    let _ = tool.stop(&ctx).await;
}
