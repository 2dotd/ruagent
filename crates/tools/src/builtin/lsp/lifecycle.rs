//! Port of `pkg/tools/builtin/lsp/lsp_lifecycle.go`: adapts the LSP server
//! process to the lifecycle supervisor.
//!
//! Deviations (see `docs/port/tools.md`):
//! - Go's `exec.CommandContext` kill-on-cancel becomes a reaper task that
//!   owns the child and kills it when the session's kill token fires; the
//!   session observes exit through a `CancellationToken` (Go's `waitDone`).
//! - Go buffers stderr and drains it every 100ms into debug logs; the port
//!   logs stderr line by line from a task that ends at EOF.
//! - The best-effort `shutdown` request on close is bounded to 5s, so a
//!   server that never answers cannot wedge Stop.
//! - The trace-context env injection (`genai.InjectTraceContextEnv`) is not
//!   ported (no OTel propagation in this crate).

use std::process::{ExitStatus, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, Weak};
use std::time::Duration;

use async_trait::async_trait;
use ruagent_core::context::Context;
use tokio::io::{AsyncBufReadExt, BufReader};
use tokio::process::Command;
use tokio_util::sync::CancellationToken;

use super::{Conn, Handler, Reader, ServerState, Writer};
use crate::lifecycle::{self as lc, classify, Sentinel};

const SHUTDOWN_TIMEOUT: Duration = Duration::from_secs(5);

/// Go `lspConnector`.
pub(super) struct Connector {
    h: Weak<Handler>,
}

impl Connector {
    pub(super) fn new(h: Weak<Handler>) -> Self {
        Self { h }
    }
}

/// Go `lspProcess`: the resources one spawn produced.
struct Process {
    stdin: Writer,
    stdout: Reader,
    kill: CancellationToken,
    exited: CancellationToken,
    status: Arc<Mutex<Option<std::io::Result<ExitStatus>>>>,
}

#[async_trait]
impl lc::Connector for Connector {
    /// Go `Connect`: spawn, publish the pipes, run the handshake.
    async fn connect(&self, ctx: Context) -> lc::Result<Arc<dyn lc::Session>> {
        let h = self
            .h
            .upgrade()
            .ok_or_else(|| lc::Error::sentinel(Sentinel::NotStarted))?;
        tracing::debug!(command = %h.command, args = ?h.args, "Starting LSP server");

        let p = spawn_process(&h)?;
        h.publish_session(p.stdin, p.stdout).await;

        if let Err(e) = run_handshake(&h, &ctx).await {
            h.clear_session().await;
            p.kill.cancel();
            p.exited.cancelled().await;
            if e.is(Sentinel::Canceled) || e.is(Sentinel::DeadlineExceeded) {
                return Err(e);
            }
            return Err(classify(&e));
        }

        tracing::debug!(command = %h.command, "LSP server initialized");
        h.fire_tools_changed();
        Ok(Arc::new(LspSession {
            h: self.h.clone(),
            kill: p.kill,
            exited: p.exited,
            status: p.status,
            closed: AtomicBool::new(false),
        }))
    }
}

/// Go `spawnLSPProcess`: the process outlives the caller's request; Close
/// (via the kill token) shuts it down. A missing binary or working dir maps
/// to `ServerUnavailable`.
fn spawn_process(h: &Handler) -> lc::Result<Process> {
    let mut cmd = Command::new(&h.command);
    cmd.args(&h.args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    for kv in &h.env {
        if let Some((k, v)) = kv.split_once('=') {
            cmd.env(k, v);
        }
    }
    if !h.working_dir.is_empty() {
        cmd.current_dir(&h.working_dir);
    }
    let mut child = cmd.spawn().map_err(|e| {
        if e.kind() == std::io::ErrorKind::NotFound {
            lc::Error::wrap(Sentinel::ServerUnavailable, e.into())
        } else {
            lc::Error::context("failed to start LSP server", e.into())
        }
    })?;
    let unavailable = |what: &str| {
        lc::Error::wrap(
            Sentinel::ServerUnavailable,
            lc::Error::msg(what.to_string()),
        )
    };
    let stdin = child
        .stdin
        .take()
        .ok_or_else(|| unavailable("stdin pipe"))?;
    let stdout = child
        .stdout
        .take()
        .ok_or_else(|| unavailable("stdout pipe"))?;
    if let Some(stderr) = child.stderr.take() {
        tokio::spawn(async move {
            let mut lines = BufReader::new(stderr).lines();
            while let Ok(Some(line)) = lines.next_line().await {
                tracing::debug!(content = %line, "LSP stderr");
            }
        });
    }

    let kill = CancellationToken::new();
    let exited = CancellationToken::new();
    let status = Arc::new(Mutex::new(None));
    {
        let (kill, exited, status) = (kill.clone(), exited.clone(), status.clone());
        tokio::spawn(async move {
            let res = tokio::select! {
                res = child.wait() => res,
                _ = kill.cancelled() => {
                    let _ = child.start_kill();
                    child.wait().await
                }
            };
            *status.lock().unwrap() = Some(res);
            exited.cancel();
        });
    }
    Ok(Process {
        stdin: Box::new(stdin),
        stdout: BufReader::new(Box::new(stdout)),
        kill,
        exited,
        status,
    })
}

/// Go `runHandshake`: honours caller cancellation during initialize.
async fn run_handshake(h: &Handler, ctx: &Context) -> lc::Result<()> {
    let mut conn = h.conn.lock().await;
    tokio::select! {
        res = h.initialize_locked(&mut conn) => res,
        _ = ctx.cancelled() => Err(lc::Error::canceled()),
    }
}

impl Handler {
    /// Go `publishSession`: a fresh server knows no previously opened files.
    pub(super) async fn publish_session(&self, stdin: Writer, stdout: Reader) {
        let mut conn = self.conn.lock().await;
        conn.active = true;
        conn.stdin = Some(stdin);
        conn.stdout = Some(stdout);
        self.initialized.store(false, Ordering::Release);
        *self.server.lock().unwrap() = ServerState::default();
        self.open_files.write().unwrap().clear();
    }

    /// Go `clearSession`.
    pub(super) async fn clear_session(&self) {
        let mut conn = self.conn.lock().await;
        self.clear_session_locked(&mut conn);
    }

    /// Go `clearSessionLocked`: `initialized` is cleared first so the
    /// lock-free fast path in `ensure_initialized` falls through.
    pub(super) fn clear_session_locked(&self, conn: &mut Conn) {
        self.initialized.store(false, Ordering::Release);
        *conn = Conn::default();
        *self.server.lock().unwrap() = ServerState::default();
        self.open_files.write().unwrap().clear();
    }
}

/// Go `lspSession`: one live server session.
struct LspSession {
    h: Weak<Handler>,
    kill: CancellationToken,
    exited: CancellationToken,
    status: Arc<Mutex<Option<std::io::Result<ExitStatus>>>>,
    closed: AtomicBool,
}

#[async_trait]
impl lc::Session for LspSession {
    /// Go `Wait`: a non-zero exit after Close is the expected shutdown, not a
    /// crash, so the supervisor only restarts on real crashes.
    async fn wait(&self) -> Option<lc::Error> {
        self.exited.cancelled().await;
        if self.closed.load(Ordering::Acquire) {
            return None;
        }
        let status = self.status.lock().unwrap().take();
        match status {
            Some(Ok(s)) if s.success() => None,
            Some(Ok(s)) => Some(lc::Error::wrap(
                Sentinel::ServerCrashed,
                lc::Error::msg(s.to_string()),
            )),
            Some(Err(e)) => Some(lc::Error::wrap(Sentinel::ServerCrashed, e.into())),
            None => None,
        }
    }

    /// Go `Close`: shutdown handshake and state teardown under one lock, so
    /// no request writes to a stdin the server already saw `exit` on.
    async fn close(&self, _ctx: &Context) -> lc::Result<()> {
        if self.closed.swap(true, Ordering::AcqRel) {
            return Ok(());
        }
        tracing::debug!("Stopping LSP server");
        if let Some(h) = self.h.upgrade() {
            let mut conn = h.conn.lock().await;
            if h.initialized.load(Ordering::Acquire) {
                // Best-effort: the process is going away regardless.
                let _ = tokio::time::timeout(
                    SHUTDOWN_TIMEOUT,
                    h.send_request_locked(&mut conn, "shutdown", None),
                )
                .await;
                let _ = h.send_notification_locked(&mut conn, "exit", None).await;
            }
            h.clear_session_locked(&mut conn);
        }
        self.kill.cancel();
        self.exited.cancelled().await;
        tracing::debug!("LSP server stopped");
        Ok(())
    }
}
