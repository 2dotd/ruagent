//! Port of `pkg/server/session_release.go`: releasing a deleted session's
//! server-owned runtime and disposing its team's toolsets.

use std::sync::Arc;
use std::time::Duration;

use ruagent_core::Context;
use tokio_util::sync::CancellationToken;
use tracing::error;

use crate::seams::{dispose_team, ServerRuntime};
use crate::session_manager::ActiveRuntimes;

/// Go `releaseStreamWait`: bounds how long a deleted session's stream may
/// keep its runtime alive before the runtime is released anyway.
pub const RELEASE_STREAM_WAIT: Duration = Duration::from_secs(5 * 60);
/// Go `releaseCloseTimeout`: bounds `Runtime::Close`, which waits on
/// background agents with no timeout of its own.
pub const RELEASE_CLOSE_TIMEOUT: Duration = Duration::from_secs(10);
/// Go `releaseStopTimeout`: bounds stopping the team's toolsets. It is a
/// separate budget so a slow Close cannot starve it.
pub const RELEASE_STOP_TIMEOUT: Duration = Duration::from_secs(30);

/// Go `awaitStreamIdle`: blocks until `rs`'s stream has released the
/// streaming lock or timeout elapses, and reports whether the stream ended.
pub(crate) async fn await_stream_idle(rs: &ActiveRuntimes, timeout: Duration) -> bool {
    // Go: time.NewTicker(100ms) + time.NewTimer(timeout), select on both.
    let mut ticker = tokio::time::interval(Duration::from_millis(100));
    ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    let deadline = tokio::time::sleep(timeout);
    tokio::pin!(deadline);
    loop {
        if rs.streaming.try_lock() {
            rs.streaming.unlock();
            return true;
        }
        tokio::select! {
            _ = &mut deadline => return false,
            _ = ticker.tick() => {},
        }
    }
}

/// Go `releaseRuntime`: closes a deleted session's server-owned runtime and
/// disposes its team's toolsets. Nothing else does: LocalRuntime's close does
/// not stop the team's toolsets, so without this every deleted session leaves
/// its MCP clients, supervisors and connections running until the process
/// exits. The caller has already waited for the stream to end.
///
/// Go's `defer recover()` turns a panic into a log line; the nested spawn
/// surfaces a panic as a JoinError that is logged the same way instead of
/// propagating to the background cleanup task.
pub(crate) async fn release_runtime(
    ctx: &Context,
    session_id: &str,
    rs: &Arc<ActiveRuntimes>,
) {
    let rt = rs.runtime.clone();
    let team = rs.team.clone();
    let sid = session_id.to_string();
    // Context is Arc-backed values + a token: cloning keeps the caller's
    // cancellation semantics for the nested task.
    let ctx = ctx.clone();
    let handle = tokio::spawn(async move {
        release_runtime_resources(&ctx, &sid, &rt, team.as_deref()).await;
    });
    if let Err(e) = handle.await {
        error!(
            session_id = %session_id,
            panic = %e,
            "Panic releasing runtime of deleted session"
        );
    }
}

/// Go `releaseRuntimeResources`.
pub(crate) async fn release_runtime_resources(
    ctx: &Context,
    session_id: &str,
    rt: &Arc<dyn ServerRuntime>,
    team: Option<&ruagent_runtime::team::Team>,
) {
    release_runtime_resources_within(ctx, session_id, rt, team, RELEASE_CLOSE_TIMEOUT).await
}

/// Go `releaseRuntimeResourcesWithin`: closes `rt`, then disposes `t`'s
/// toolsets. A Close that fails, panics or outlives `close_timeout` never
/// skips toolset disposal, since that is what frees the MCP clients. `team`
/// is None when the caller owns the team (attached runtime).
///
/// Go runs `rt.Close()` in a goroutine with `recover` and selects on
/// (closed, timeout); Rust mirrors that with `spawn_blocking` (close is sync
/// and may block on background agents) plus `tokio::time::timeout`. On
/// timeout the blocking task is detached and keeps running until Close
/// returns — exactly like Go's goroutine, which also outlives the select.
pub(crate) async fn release_runtime_resources_within(
    ctx: &Context,
    session_id: &str,
    rt: &Arc<dyn ServerRuntime>,
    team: Option<&ruagent_runtime::team::Team>,
    close_timeout: Duration,
) {
    let rt_close = rt.clone();
    let closing = tokio::task::spawn_blocking(move || rt_close.close());
    // Layers: timeout → JoinHandle output → Close's Result.
    match tokio::time::timeout(close_timeout, closing).await {
        // Close returned Ok.
        Ok(Ok(Ok(()))) => {}
        // Go: Close's error flows through the same channel as the panic
        // payload and is logged as a close failure.
        Ok(Ok(Err(close_err))) => {
            error!(
                session_id = %session_id,
                error = %close_err,
                "Failed to close runtime"
            );
        }
        // Go: the Close goroutine's recover sends "panic: %v" over the
        // channel and the select logs it as a close failure; JoinError
        // carries the same outcome (a panicking blocking task).
        Ok(Err(join_err)) => {
            error!(
                session_id = %session_id,
                error = %join_err,
                "Failed to close runtime"
            );
        }
        Err(_elapsed) => {
            error!(
                session_id = %session_id,
                timeout = ?close_timeout,
                "Timed out closing runtime; disposing its toolsets anyway"
            );
        }
    }
    let Some(team) = team else {
        return
    };
    // Go: stopCtx, cancel := context.WithTimeout(context.WithoutCancel(ctx),
    // releaseStopTimeout); t.Dispose(stopCtx).
    let stop_token = CancellationToken::new();
    let mut stop_ctx = ctx.without_cancel();
    stop_ctx.cancel = stop_token.clone();
    let watchdog = {
        let token = stop_token.clone();
        tokio::spawn(async move {
            tokio::time::sleep(RELEASE_STOP_TIMEOUT).await;
            token.cancel();
        })
    };
    // The disposal observes the deadline through ctx (cancelling and
    // deferring like Go's disposeGroup), so no second timeout races it.
    let result = dispose_team(&stop_ctx, team).await;
    watchdog.abort();
    if let Err(e) = result {
        error!(
            session_id = %session_id,
            error = %e,
            "Failed to dispose toolsets"
        );
    }
}

#[cfg(test)]
#[path = "session_release/tests.rs"]
mod tests;
