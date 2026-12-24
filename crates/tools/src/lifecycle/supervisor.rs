//! Port of `pkg/tools/lifecycle/supervisor.go`.
//!
//! Go closes channels to broadcast one-shot events (`done`, `restarted`,
//! `stopDone`, `watchDone`, `connectReaped`); each maps to a
//! `CancellationToken`, which has the same "closed once, observed by many"
//! semantics. `startMu` holds across awaits so it is a tokio mutex; the rest of
//! the state sits behind a std mutex that is never held across an await.

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;
// tokio Instant so the crash-loop window follows a paused test clock.
use tokio::time::Instant;

use async_trait::async_trait;
use ruagent_core::Context;
use tokio_util::sync::CancellationToken;

use super::{
    classify::is_permanent, Error, Policy, Restart, Result, Sentinel, State, StateInfo, Tracker,
};

/// Context marker for connects made by the watcher's background reconnect.
#[derive(Debug, Clone, Copy)]
struct BackgroundReconnect;

/// Reports whether `ctx` was created for a background reconnect attempt, so
/// connectors can disable interactive flows (e.g. OAuth prompts).
pub fn is_background_reconnect(ctx: &Context) -> bool {
    ctx.value::<BackgroundReconnect>().is_some()
}

/// Creates sessions for a Supervisor (stdio MCP, remote MCP, LSP…).
#[async_trait]
pub trait Connector: Send + Sync {
    /// Establishes a connection and runs its handshake. Errors should be
    /// classified via [`super::classify`].
    async fn connect(&self, ctx: Context) -> Result<Arc<dyn Session>>;
}

/// The supervisor's view of an active connection. `close` must be idempotent
/// and safe to call concurrently with an in-flight `wait`.
#[async_trait]
pub trait Session: Send + Sync {
    /// Blocks until the session ends; `None` = graceful close.
    async fn wait(&self) -> Option<Error>;
    async fn close(&self, ctx: &Context) -> Result<()>;
}

type SessionRef = Arc<dyn Session>;

/// A connect left in flight by a startup timeout; adopted by the next Start
/// or reaped by Stop, whichever comes first (exactly once).
struct PendingConnect {
    done: CancellationToken,
    slot: Mutex<PendingSlot>,
}

#[derive(Default)]
struct PendingSlot {
    res: Option<Result<SessionRef>>,
    adopted: bool,
}

struct Inner {
    session: Option<SessionRef>,
    stopping: bool,
    stop_done: Option<CancellationToken>,
    stop_cancel: Option<CancellationToken>,
    connect_reaped: Option<CancellationToken>,
    watcher_alive: bool,
    force_restart: bool,
    restarted: CancellationToken,
    done: CancellationToken,
    watch_done: Option<CancellationToken>,
    inflight: Option<Arc<PendingConnect>>,
    crash_times: Vec<Instant>,
    crash_loop_err: Option<Error>,
}

/// Manages one connection: initial connect, watcher task, restart with
/// backoff, graceful Stop. Safe for concurrent use; always held in an `Arc`
/// because the watcher task keeps a reference.
pub struct Supervisor {
    name: String,
    connector: Arc<dyn Connector>,
    policy: Policy,
    tracker: Tracker,
    start_mu: tokio::sync::Mutex<()>,
    st: Mutex<Inner>,
    rand_float: Box<dyn Fn() -> f64 + Send + Sync>,
}

impl Supervisor {
    pub fn new(
        name: impl Into<String>,
        connector: Arc<dyn Connector>,
        policy: Policy,
    ) -> Arc<Self> {
        Arc::new(Self {
            name: name.into(),
            connector,
            policy,
            tracker: Tracker::new(),
            start_mu: tokio::sync::Mutex::new(()),
            st: Mutex::new(Inner {
                session: None,
                stopping: false,
                stop_done: None,
                stop_cancel: None,
                connect_reaped: None,
                watcher_alive: false,
                force_restart: false,
                restarted: CancellationToken::new(),
                done: CancellationToken::new(),
                watch_done: None,
                inflight: None,
                crash_times: Vec::new(),
                crash_loop_err: None,
            }),
            rand_float: Box::new(pseudo_rand),
        })
    }

    pub fn name(&self) -> &str {
        &self.name
    }

    pub fn policy(&self) -> &Policy {
        &self.policy
    }

    pub fn state(&self) -> StateInfo {
        self.tracker.snapshot()
    }

    /// Ready or Degraded.
    pub fn is_ready(&self) -> bool {
        self.tracker.state().is_usable()
    }

    /// Peeks the crash-loop report awaiting the next Start without consuming it.
    pub fn pending_crash_loop_error(&self) -> Option<Error> {
        self.st.lock().unwrap().crash_loop_err.clone()
    }

    /// Test-only backdoor: force Ready without connecting.
    pub fn mark_ready_for_testing(&self) {
        self.tracker.set(State::READY);
    }

    /// Fires on the next successful restart; re-read for each wait.
    pub fn restarted(&self) -> CancellationToken {
        self.st.lock().unwrap().restarted.clone()
    }

    fn label(&self) -> &str {
        self.policy.logger.as_deref().unwrap_or(&self.name)
    }

    /// Initial connect. On error the supervisor stays Stopped and the caller
    /// retries. On success the watcher is spawned and state moves to Ready.
    /// Concurrent Starts serialize; after Stop, Start waits for teardown.
    pub async fn start(self: &Arc<Self>, ctx: &Context) -> Result<()> {
        let _guard = self.start_mu.lock().await;
        let deadline = (!self.policy.startup_timeout.is_zero())
            .then(|| tokio::time::Instant::now() + self.policy.startup_timeout);

        let (stopping, stop_done, connect_reaped) = {
            let st = self.st.lock().unwrap();
            if st.session.is_some() {
                return Ok(());
            }
            (st.stopping, st.stop_done.clone(), st.connect_reaped.clone())
        };
        if stopping {
            // Don't reuse the connector until the old watcher and any late
            // handshake have finished closing their shared transport.
            self.wait_for_teardown(ctx, stop_done, deadline).await?;
            self.wait_for_teardown(ctx, connect_reaped, deadline)
                .await?;
            self.st.lock().unwrap().stopping = false;
        }
        {
            let mut st = self.st.lock().unwrap();
            if let Some(err) = st.crash_loop_err.take() {
                st.crash_times.clear();
                return Err(err);
            }
        }

        self.tracker.set(State::STARTING);
        let sess = match self.connect(ctx, deadline).await {
            Ok(s) => s,
            Err(e) => {
                self.tracker.fail(State::STOPPED, Some(e.clone()));
                return Err(e);
            }
        };

        let spawn_watcher = {
            let mut st = self.st.lock().unwrap();
            if st.stopping {
                None
            } else {
                st.session = Some(sess.clone());
                let spawn = !st.watcher_alive;
                if spawn {
                    st.watch_done = Some(CancellationToken::new());
                }
                st.watcher_alive = true;
                // Leaving a terminal state: refresh `done` so RestartAndWait
                // doesn't see a stale close, and drop any leftover force flag.
                if st.done.is_cancelled() {
                    st.done = CancellationToken::new();
                }
                st.force_restart = false;
                Some(spawn)
            }
        };
        let Some(spawn_watcher) = spawn_watcher else {
            let _ = sess.close(&ctx.without_cancel()).await;
            self.tracker.set(State::STOPPED);
            return Err(Sentinel::NotStarted.into());
        };

        self.tracker.set(State::READY);
        self.tracker.reset_restarts();

        if spawn_watcher {
            // The watcher outlives ctx; only Stop ends it.
            let me = self.clone();
            let wctx = ctx.without_cancel();
            tokio::spawn(async move { me.watch(wctx).await });
        }
        tracing::debug!(name = self.label(), "supervisor: ready");
        Ok(())
    }

    /// Connect bounded by the startup deadline. With a deadline, at most one
    /// connect is ever in flight: on timeout it keeps running (detached from
    /// the caller's cancellation) and the next Start adopts it, because MCP
    /// shares one client across connects and overlapping ones would race.
    /// A timer is used rather than ctx cancellation since connectors detach ctx.
    async fn connect(
        self: &Arc<Self>,
        ctx: &Context,
        deadline: Option<tokio::time::Instant>,
    ) -> Result<SessionRef> {
        let Some(deadline) = deadline else {
            return self.connector.connect(ctx.clone()).await;
        };

        let p = {
            let mut st = self.st.lock().unwrap();
            match &st.inflight {
                Some(p) => p.clone(),
                None => {
                    let p = Arc::new(PendingConnect {
                        done: CancellationToken::new(),
                        slot: Mutex::new(PendingSlot::default()),
                    });
                    st.inflight = Some(p.clone());
                    let connector = self.connector.clone();
                    let connect_ctx = ctx.without_cancel();
                    let task_p = p.clone();
                    tokio::spawn(async move {
                        let res = connector.connect(connect_ctx).await;
                        task_p.slot.lock().unwrap().res = Some(res);
                        task_p.done.cancel();
                    });
                    p
                }
            }
        };

        tokio::select! {
            _ = p.done.cancelled() => self.adopt(&p),
            _ = tokio::time::sleep_until(deadline) => Err(self.init_timeout_error()),
        }
    }

    fn adopt(&self, p: &Arc<PendingConnect>) -> Result<SessionRef> {
        let mut st = self.st.lock().unwrap();
        let mut slot = p.slot.lock().unwrap();
        if slot.adopted {
            // Stop reaped (and closed) it while we waited.
            return Err(Sentinel::NotStarted.into());
        }
        slot.adopted = true;
        if st.inflight.as_ref().is_some_and(|x| Arc::ptr_eq(x, p)) {
            st.inflight = None;
        }
        slot.res
            .take()
            .expect("pending connect completed without result")
    }

    async fn reap_pending_connect(ctx: Context, p: Arc<PendingConnect>) {
        p.done.cancelled().await;
        let sess = {
            let mut slot = p.slot.lock().unwrap();
            if slot.adopted {
                return;
            }
            slot.adopted = true;
            match slot.res.take() {
                Some(Ok(s)) => Some(s),
                _ => None,
            }
        };
        if let Some(s) = sess {
            let _ = s.close(&ctx).await;
        }
    }

    /// Tears the supervisor down. Idempotent; waits for teardown or the
    /// caller's cancellation, and any concurrent caller's cancellation
    /// interrupts the shared teardown. Start won't reconnect until teardown
    /// actually finishes.
    pub async fn stop(self: &Arc<Self>, ctx: &Context) -> Result<()> {
        let joined = {
            let st = self.st.lock().unwrap();
            st.stopping
                .then(|| (st.stop_done.clone(), st.stop_cancel.clone()))
        };
        if let Some((stop_done, cancel)) = joined {
            let res = wait_for_watcher(ctx, stop_done).await;
            if ctx.is_cancelled() {
                if let Some(c) = cancel {
                    c.cancel();
                }
            }
            return res;
        }
        let (teardown_ctx, sess, watch_done, pending, connect_reaped, stop_done) = {
            let mut st = self.st.lock().unwrap();
            let teardown_ctx = ctx.without_cancel();
            st.stop_cancel = Some(teardown_ctx.cancel.clone());
            st.stopping = true;
            let stop_done = CancellationToken::new();
            st.stop_done = Some(stop_done.clone());
            let sess = st.session.take();
            let watch_done = st.watch_done.clone();
            let pending = st.inflight.take();
            let connect_reaped = pending.as_ref().map(|_| CancellationToken::new());
            st.connect_reaped = connect_reaped.clone();
            // A deliberate Stop discards any crash-loop verdict and history.
            st.crash_loop_err = None;
            st.crash_times.clear();
            (
                teardown_ctx,
                sess,
                watch_done,
                pending,
                connect_reaped,
                stop_done,
            )
        };

        self.tracker.set(State::STOPPED);
        self.signal_done();

        // Reap a connect left by a startup timeout in the background: a
        // wedged handshake must not block Stop.
        if let (Some(p), Some(reaped)) = (pending, connect_reaped) {
            let rctx = teardown_ctx.without_cancel();
            tokio::spawn(async move {
                Self::reap_pending_connect(rctx, p).await;
                reaped.cancel();
            });
        }

        // Forward the caller's cancellation into the shared teardown context.
        let forward = {
            let caller = ctx.cancel.clone();
            let td = teardown_ctx.cancel.clone();
            tokio::spawn(async move {
                tokio::select! {
                    _ = caller.cancelled() => td.cancel(),
                    _ = td.cancelled() => {}
                }
            })
        };

        let td_ctx = teardown_ctx.clone();
        let td_watch = watch_done.clone();
        let teardown: super::BoxFuture<Result<()>> = Box::pin(async move {
            let close_err = match &sess {
                Some(s) => s.close(&td_ctx.without_cancel()).await.err(),
                None => None,
            };
            let wait_res = wait_for_watcher(&td_ctx, td_watch).await;
            match close_err {
                Some(e) if !td_ctx.is_cancelled() => Err(e),
                _ => wait_res,
            }
        });

        let (tx, rx) = tokio::sync::oneshot::channel();
        let shutdown = self.policy.shutdown.clone();
        let sd_ctx = teardown_ctx.clone();
        tokio::spawn(async move {
            let res = match shutdown {
                Some(f) => f(sd_ctx.clone(), teardown).await,
                None => teardown.await,
            };
            if let Some(w) = watch_done {
                w.cancelled().await;
            }
            stop_done.cancel();
            let _ = tx.send(res);
            sd_ctx.cancel.cancel();
            forward.abort();
        });

        tokio::select! {
            res = rx => res.unwrap_or_else(|_| Err(Error::msg("stop teardown task dropped"))),
            _ = ctx.cancelled() => {
                teardown_ctx.cancel.cancel();
                Err(Error::canceled())
            }
        }
    }

    fn init_timeout_error(&self) -> Error {
        Error::wrap(
            Sentinel::InitTimeout,
            Error::msg(format!(
                "{:?} did not connect within {:?}",
                self.name, self.policy.startup_timeout
            )),
        )
    }

    async fn wait_for_teardown(
        &self,
        ctx: &Context,
        done: Option<CancellationToken>,
        deadline: Option<tokio::time::Instant>,
    ) -> Result<()> {
        let Some(done) = done else { return Ok(()) };
        tokio::select! {
            _ = done.cancelled() => Ok(()),
            _ = ctx.cancelled() => Err(Error::canceled()),
            _ = sleep_until_opt(deadline) => Err(self.init_timeout_error()),
        }
    }

    /// Closes the current session so the watcher reconnects, then waits for
    /// the next successful reconnect, Stop/Failed, cancellation, or timeout.
    /// Does NOT recover from a terminal state; callers check `state()` and
    /// call `start` in that case.
    pub async fn restart_and_wait(
        self: &Arc<Self>,
        ctx: &Context,
        timeout: Duration,
    ) -> Result<()> {
        let (restart_ch, done_ch, state, sess) = {
            let mut st = self.st.lock().unwrap();
            if st.stopping {
                return Err(Sentinel::NotStarted.into());
            }
            st.force_restart = true;
            (
                st.restarted.clone(),
                st.done.clone(),
                self.tracker.state(),
                st.session.clone(),
            )
        };
        // Only force-close if usable; otherwise the watcher already noticed.
        if state.is_usable() {
            if let Some(s) = sess {
                let _ = s.close(&ctx.without_cancel()).await;
            }
        }
        tokio::select! {
            _ = restart_ch.cancelled() => Ok(()),
            _ = done_ch.cancelled() => Err(self.tracker.last_error().unwrap_or_else(|| Sentinel::NotStarted.into())),
            _ = ctx.cancelled() => Err(Error::canceled()),
            _ = tokio::time::sleep(timeout) => Err(Error::msg("timed out waiting for supervisor reconnect")),
        }
    }

    fn signal_done(&self) {
        self.st.lock().unwrap().done.cancel();
    }

    async fn on_failed(&self, err: Option<Error>) {
        if let Some(cb) = &self.policy.on_failed {
            cb(err).await;
        }
    }

    /// Single watcher task from first Start until Stop.
    async fn watch(self: Arc<Self>, ctx: Context) {
        self.watch_loop(&ctx).await;
        let wd = {
            let mut st = self.st.lock().unwrap();
            st.watcher_alive = false;
            st.watch_done.take()
        };
        if let Some(wd) = wd {
            wd.cancel();
        }
    }

    async fn watch_loop(self: &Arc<Self>, ctx: &Context) {
        loop {
            let Some(sess) = self.st.lock().unwrap().session.clone() else {
                return;
            };
            let wait_err = sess.wait().await;

            let (forced, crash_looping) = {
                let mut st = self.st.lock().unwrap();
                if st.stopping {
                    return;
                }
                let forced = std::mem::take(&mut st.force_restart);
                st.session = None;
                // Only real crashes count toward the loop detector.
                let crashed = !forced
                    && wait_err
                        .as_ref()
                        .is_some_and(|e| e.is(Sentinel::ServerCrashed));
                let looping = crashed && self.record_crash_locked(&mut st, Instant::now());
                (forced, looping)
            };

            self.tracker.fail(State::RESTARTING, wait_err.clone());
            tracing::warn!(name = self.label(), error = ?wait_err, forced, "supervisor: session lost");
            if let Some(cb) = &self.policy.on_disconnect {
                cb(wait_err.clone()).await;
            }

            if crash_looping {
                let err = Error::wrap(
                    Sentinel::CrashLooping,
                    wait_err.clone().expect("crash implies error"),
                );
                {
                    let mut st = self.st.lock().unwrap();
                    if st.stopping {
                        // Stop won the race and owns the terminal state.
                        return;
                    }
                    st.crash_loop_err = Some(err.clone());
                }
                self.tracker.fail(State::FAILED, Some(err.clone()));
                tracing::error!(name = self.label(), "supervisor: crash-looping; giving up");
                self.on_failed(Some(err)).await;
                self.signal_done();
                return;
            }

            if !self.should_restart(wait_err.as_ref(), forced) {
                self.tracker.fail(State::FAILED, wait_err.clone());
                self.on_failed(wait_err).await;
                self.signal_done();
                return;
            }

            if !self.try_restart(ctx).await {
                return;
            }
            if let Some(cb) = &self.policy.on_restart {
                cb(ctx.clone()).await;
            }
        }
    }

    fn record_crash_locked(&self, st: &mut Inner, now: Instant) -> bool {
        let window = self.policy.crash_loop.window();
        st.crash_times.retain(|t| now.duration_since(*t) < window);
        st.crash_times.push(now);
        st.crash_times.len() >= self.policy.crash_loop.threshold()
    }

    fn should_restart(&self, err: Option<&Error>, forced: bool) -> bool {
        if forced {
            return true;
        }
        match self.policy.restart {
            Restart::Never => false,
            Restart::Always => true,
            // Clean exits aren't failures for child processes.
            Restart::OnFailure => err.is_some() && !is_permanent(err),
        }
    }

    /// Reconnect loop with backoff. True on success (Ready); false otherwise.
    async fn try_restart(self: &Arc<Self>, ctx: &Context) -> bool {
        let max = self.policy.effective_max_attempts();
        let mut attempt: u32 = 0;
        loop {
            if max > 0 && attempt as i64 >= max as i64 {
                let last = self.tracker.last_error();
                tracing::error!(
                    name = self.label(),
                    attempts = attempt,
                    "supervisor: giving up after max attempts"
                );
                self.tracker.fail(State::FAILED, last.clone());
                self.on_failed(last).await;
                self.signal_done();
                return false;
            }

            let delay = self.policy.backoff.delay(attempt, &self.rand_float);
            let done = self.st.lock().unwrap().done.clone();
            tokio::select! {
                _ = tokio::time::sleep(delay) => {}
                _ = done.cancelled() => {}
                _ = ctx.cancelled() => return false,
            }
            if self.st.lock().unwrap().stopping {
                return false;
            }

            match self
                .connector
                .connect(ctx.with_value(BackgroundReconnect))
                .await
            {
                Err(e) if is_permanent(Some(&e)) => {
                    tracing::warn!(name = self.label(), error = %e, "supervisor: permanent error on reconnect; not retrying");
                    self.tracker.fail(State::FAILED, Some(e.clone()));
                    self.on_failed(Some(e)).await;
                    self.signal_done();
                    return false;
                }
                Err(e) => {
                    tracing::warn!(name = self.label(), attempt = attempt + 1, error = %e, "supervisor: restart failed");
                    self.tracker.fail(State::RESTARTING, Some(e));
                    self.tracker.inc_restarts();
                    attempt += 1;
                }
                Ok(sess) => {
                    let installed = {
                        let mut st = self.st.lock().unwrap();
                        if st.stopping {
                            false
                        } else {
                            st.session = Some(sess.clone());
                            // Ready before waking RestartAndWait so callers see it.
                            self.tracker.set(State::READY);
                            self.tracker.reset_restarts();
                            st.restarted.cancel();
                            st.restarted = CancellationToken::new();
                            true
                        }
                    };
                    if !installed {
                        let _ = sess.close(&ctx.without_cancel()).await;
                        return false;
                    }
                    tracing::info!(
                        name = self.label(),
                        attempt = attempt + 1,
                        "supervisor: restarted"
                    );
                    return true;
                }
            }
        }
    }
}

async fn wait_for_watcher(ctx: &Context, done: Option<CancellationToken>) -> Result<()> {
    let Some(done) = done else { return Ok(()) };
    tokio::select! {
        _ = done.cancelled() => Ok(()),
        _ = ctx.cancelled() => Err(Error::canceled()),
    }
}

async fn sleep_until_opt(deadline: Option<tokio::time::Instant>) {
    match deadline {
        Some(d) => tokio::time::sleep_until(d).await,
        None => std::future::pending().await,
    }
}

/// Jitter source in [0, 1); quality is irrelevant here.
fn pseudo_rand() -> f64 {
    use std::hash::{BuildHasher, Hasher};
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let mut h = std::collections::hash_map::RandomState::new().build_hasher();
    h.write_u64(COUNTER.fetch_add(1, Ordering::Relaxed));
    (h.finish() >> 11) as f64 / (1u64 << 53) as f64
}
