//! Port of `pkg/tools/builtin/lsp/lsp_lifecycle_test.go`.

use super::*;
use crate::lifecycle::State;

const MISSING: &str = "docker-agent-lsp-does-not-exist";

fn is_sentinel(err: &ruagent_core::Error, s: Sentinel) -> bool {
    crate::errors::find_in::<lc::Error>(err).is_some_and(|e| e.is(s))
}

fn missing_tool() -> Arc<LspToolSet> {
    let dir = std::env::temp_dir();
    LspToolSet::new(MISSING, Vec::new(), Vec::new(), dir.to_string_lossy(), None)
}

// Go TestLSPTool_StartFailureWhenServerMissing: a missing binary is the
// typed ServerUnavailable error.
#[tokio::test]
async fn start_failure_when_server_missing() {
    let err = missing_tool()
        .start(&Context::background())
        .await
        .unwrap_err();
    assert!(is_sentinel(&err, Sentinel::ServerUnavailable), "{err}");
}

// Go TestLSPTool_StopBeforeStart: Stop is idempotent before Start.
#[tokio::test]
async fn stop_before_start() {
    let tool = missing_tool();
    tool.stop(&Context::background()).await.unwrap();
    tool.stop(&Context::background()).await.unwrap();
}

// Go TestLSPTool_SupervisorRetryAfterFailure: a failed Start leaves the
// supervisor Stopped (retryable), not Failed.
#[tokio::test]
async fn supervisor_retry_after_failure() {
    let tool = missing_tool();
    assert!(tool.start(&Context::background()).await.is_err());
    assert_eq!(tool.handler.supervisor.state().state, State::STOPPED);
    assert!(tool.start(&Context::background()).await.is_err());
    assert_eq!(tool.handler.supervisor.state().state, State::STOPPED);
}
