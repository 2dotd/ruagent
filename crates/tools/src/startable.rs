//! Port of `pkg/tools/startable.go`, `startable_backoff.go` and `runnable.go`.
//!
//! Go's `lifecycleMutex` (a 1-buffered channel) becomes a one-permit
//! semaphore released by hand, because release runs the async stop-request
//! handshake ([`StartableToolSet::unlock`]). Fields Go guards with `mu` live
//! in a std mutex that is only touched while the lifecycle lock is held and
//! never across an await.

use std::any::{Any, TypeId};
use std::sync::{Arc, Mutex, MutexGuard, Weak};
use std::time::Duration;

use async_trait::async_trait;
use futures::future::BoxFuture;
use rand::Rng;
use ruagent_core::context::Context;
use ruagent_core::tools::{as_cap, Tool, ToolSet};
use ruagent_core::{Error, Result};
use tokio::sync::Semaphore;
use tokio::time::Instant;
use tokio_util::sync::CancellationToken;

use crate::capabilities::{Restartable, Runnable, StartReporter, Startable};
use crate::errors::{any_core, deadline_exceeded, find, shared};
use crate::graph::as_;
use crate::lifecycle::{self, Sentinel};
use crate::named::describe_toolset;
use crate::start_errors::PartialStartError;

/// Go `DefaultStartTimeout`: a wait budget, not a bound on the start itself.
pub const DEFAULT_START_TIMEOUT: Duration = Duration::from_secs(30);
/// Go `startBackoffBase`.
pub const START_BACKOFF_BASE: Duration = Duration::from_secs(15);
/// Go `startBackoffMax`.
pub const START_BACKOFF_MAX: Duration = Duration::from_secs(5 * 60);

/// Go `failureStreak`: `should_report` is true once per streak.
#[derive(Debug, Default, Clone, Copy)]
struct FailureStreak {
    active: bool,
    pending: bool,
}

impl FailureStreak {
    fn fail(&mut self) {
        if !self.active {
            self.active = true;
            self.pending = true;
        }
    }
    fn reset(&mut self) {
        *self = Self::default();
    }
    fn should_report(&mut self) -> bool {
        std::mem::take(&mut self.pending)
    }
}

/// Go `lifecycleMutex`.
pub(crate) struct LifecycleMutex(Semaphore);

impl LifecycleMutex {
    fn new() -> Self {
        Self(Semaphore::new(1))
    }

    pub(crate) async fn lock(&self) {
        self.0.acquire().await.expect("semaphore never closed").forget();
    }

    /// Uncontended locks are acquired even when `ctx` is already cancelled,
    /// so a shutdown with an expired budget still stops responsive toolsets.
    pub(crate) async fn lock_context(&self, ctx: &Context) -> bool {
        if self.try_lock() {
            return true;
        }
        tokio::select! {
            p = self.0.acquire() => { p.expect("semaphore never closed").forget(); true }
            _ = ctx.cancelled() => false,
        }
    }

    pub(crate) fn try_lock(&self) -> bool {
        match self.0.try_acquire() {
            Ok(p) => {
                p.forget();
                true
            }
            Err(_) => false,
        }
    }

    pub(crate) fn release(&self) {
        assert!(
            self.0.available_permits() == 0,
            "tools: Unlock of an unlocked lifecycleMutex"
        );
        self.0.add_permits(1);
    }
}

/// Go `toolsetRun`: a Runnable worker owned by the wrapper.
pub(crate) struct ToolsetRun {
    cancel: CancellationToken,
    done: CancellationToken,
}

impl ToolsetRun {
    fn start(ctx: &Context, runnable: Arc<dyn Runnable>) -> Self {
        let run_ctx = ctx.without_cancel();
        let cancel = run_ctx.cancel.clone();
        let done = CancellationToken::new();
        let (c, d) = (cancel.clone(), done.clone());
        tokio::spawn(async move {
            runnable.run(run_ctx).await;
            c.cancel();
            d.cancel();
        });
        Self { cancel, done }
    }

    fn finished(&self) -> bool {
        self.done.is_cancelled()
    }

    pub(crate) fn cancel(&self) {
        self.cancel.cancel();
    }

    pub(crate) async fn stop(self) {
        self.cancel.cancel();
        self.done.cancelled().await;
    }
}

pub type JitterFn = Arc<dyn Fn(Duration) -> Duration + Send + Sync>;
pub type ClockFn = Arc<dyn Fn() -> Instant + Send + Sync>;

/// Go `StartableOption`s.
#[derive(Clone, Default)]
pub struct StartableOpts {
    jitter: Option<JitterFn>,
    clock: Option<ClockFn>,
}

impl StartableOpts {
    /// Go `WithStartRetryJitter`; for tests.
    pub fn with_start_retry_jitter(
        mut self,
        f: impl Fn(Duration) -> Duration + Send + Sync + 'static,
    ) -> Self {
        self.jitter = Some(Arc::new(f));
        self
    }

    /// Go `WithStartRetryClock`; for tests.
    pub fn with_start_retry_clock(mut self, f: impl Fn() -> Instant + Send + Sync + 'static) -> Self {
        self.clock = Some(Arc::new(f));
        self
    }
}

#[derive(Default)]
pub(crate) struct St {
    pub(crate) started: bool,
    attempted: bool,
    recovering: bool,
    pub(crate) run: Option<ToolsetRun>,
    // Errors are retained and handed out again, so they are shared.
    pub(crate) stop_err: Option<Arc<Error>>,
    pub(crate) stopped: bool,
    pub(crate) disposed: bool,
    pub(crate) dispose_err: Option<Arc<Error>>,
    start_streak: FailureStreak,
    list_streak: FailureStreak,
    recovery_streak: FailureStreak,
    backoff_until: Option<Instant>,
    backoff_attempt: u32,
    backoff_err: Option<Arc<Error>>,
}

impl St {
    fn reset_backoff(&mut self) {
        self.backoff_until = None;
        self.backoff_attempt = 0;
        self.backoff_err = None;
    }

    fn mark_started(&mut self) {
        self.started = true;
        self.stop_err = None;
        self.recovering = false;
        self.start_streak.reset();
        self.recovery_streak.reset();
        self.reset_backoff();
    }
}

#[derive(Default)]
struct Listing {
    disposing: bool,
    listings: usize,
    done: Option<CancellationToken>,
}

#[derive(Default)]
struct StopRequest {
    requested: bool,
    ctx: Option<Context>,
}

/// Go `StartableToolSet`: lazy, single-flight start with once-per-streak
/// failure reporting and a retry gate for `try_start`.
pub struct StartableToolSet {
    inner: Arc<dyn ToolSet>,
    me: Weak<StartableToolSet>,
    pub(crate) mu: LifecycleMutex,
    st: Mutex<St>,
    listing: Mutex<Listing>,
    stop_req: Mutex<StopRequest>,
    opts: StartableOpts,
}

/// The reporter found down the chain; nested owners are handled specially
/// (Go type-switches on `*StartableToolSet`).
enum Reporter {
    Owner(Arc<StartableToolSet>),
    Plain(Arc<dyn StartReporter>),
}

fn find_reporter(ts: &Arc<dyn ToolSet>) -> Option<Reporter> {
    let mut cur = Some(ts.clone());
    while let Some(t) = cur {
        if let Some(o) = as_cap::<StartableToolSet>(&t) {
            return Some(Reporter::Owner(o));
        }
        if let Some(r) = as_cap::<dyn StartReporter>(&t) {
            return Some(Reporter::Plain(r));
        }
        cur = t.unwrap_toolset();
    }
    None
}

fn nonblocking_reporter_started(r: Reporter) -> BoxFuture<'static, bool> {
    Box::pin(async move {
        match r {
            Reporter::Owner(o) => o.try_is_healthy().await,
            Reporter::Plain(r) => r.is_started().await,
        }
    })
}

/// Recovery waits for an inner owner and then checks health, not just its latch.
fn blocking_reporter_started(r: Reporter) -> BoxFuture<'static, bool> {
    Box::pin(async move {
        let o = match r {
            Reporter::Plain(r) => return r.is_started().await,
            Reporter::Owner(o) => o,
        };
        o.mu.lock().await;
        let healthy = if o.st().disposed || !o.is_started_locked(true).await {
            false
        } else if let Some(inner) = find_reporter(&o.inner) {
            blocking_reporter_started(inner).await
        } else {
            true
        };
        o.unlock().await;
        healthy
    })
}

enum RestartFn {
    Owner(Arc<StartableToolSet>),
    Restarter(Arc<dyn Restartable>),
}

impl RestartFn {
    fn call<'a>(&'a self, ctx: &'a Context) -> BoxFuture<'a, Result<()>> {
        Box::pin(async move {
            match self {
                RestartFn::Owner(o) => o.restart_if_supported(ctx).await,
                RestartFn::Restarter(r) => r.restart(ctx).await,
            }
        })
    }
}

struct ListingGuard<'a>(&'a Mutex<Listing>);

impl Drop for ListingGuard<'_> {
    fn drop(&mut self) {
        let mut l = self.0.lock().unwrap();
        l.listings -= 1;
        if l.listings == 0 {
            if let Some(done) = l.done.take() {
                done.cancel();
            }
        }
    }
}

impl StartableToolSet {
    /// Go `NewStartable`.
    pub fn new(inner: Arc<dyn ToolSet>, opts: StartableOpts) -> Arc<Self> {
        Arc::new_cyclic(|me| Self {
            inner,
            me: me.clone(),
            mu: LifecycleMutex::new(),
            st: Mutex::new(St::default()),
            listing: Mutex::new(Listing::default()),
            stop_req: Mutex::new(StopRequest::default()),
            opts,
        })
    }

    /// Go `Unwrap`.
    pub fn inner(&self) -> &Arc<dyn ToolSet> {
        &self.inner
    }

    pub(crate) fn st(&self) -> MutexGuard<'_, St> {
        self.st.lock().unwrap()
    }

    fn now(&self) -> Instant {
        match &self.opts.clock {
            Some(c) => c(),
            None => Instant::now(),
        }
    }

    /// Go `IsStarted`: waits for in-flight lifecycle operations to settle.
    pub async fn is_started(&self) -> bool {
        self.mu.lock().await;
        let started = !self.st().disposed && self.is_started_locked(true).await;
        self.unlock().await;
        started
    }

    /// Go `TryIsStarted`: false also means "a lifecycle operation is in flight".
    pub async fn try_is_started(&self) -> bool {
        self.try_state().await.0
    }

    /// Go `TryState`: `(started, in_flight)` without blocking.
    pub async fn try_state(&self) -> (bool, bool) {
        if !self.mu.try_lock() {
            return (false, true);
        }
        let started = self.is_started_locked(false).await;
        if self.unlock().await {
            return (false, false);
        }
        (started, false)
    }

    /// Go `TryIsHealthy`.
    pub async fn try_is_healthy(&self) -> bool {
        if !self.mu.try_lock() {
            return false;
        }
        let mut healthy = self.is_started_locked(false).await;
        if healthy {
            if let Some(r) = find_reporter(&self.inner) {
                healthy = nonblocking_reporter_started(r).await;
            }
        }
        if self.unlock().await {
            return false;
        }
        healthy
    }

    /// Go `TryIsAvailable`: never-started toolsets stay available for listing.
    pub async fn try_is_available(&self) -> bool {
        if !self.mu.try_lock() {
            return false;
        }
        let attempted = self.st().attempted;
        let mut available =
            !self.disposal_requested() && (!attempted || self.is_started_locked(false).await);
        if available && self.st().started {
            if let Some(r) = find_reporter(&self.inner) {
                available = nonblocking_reporter_started(r).await;
            }
        }
        if self.unlock().await {
            return false;
        }
        available
    }

    /// Blocking reporters must settle inner lifecycle operations before recovery.
    fn is_started_locked(&self, wait: bool) -> BoxFuture<'_, bool> {
        Box::pin(async move {
            {
                let st = self.st();
                if !st.started || st.run.as_ref().is_some_and(ToolsetRun::finished) {
                    return false;
                }
            }
            match as_::<StartableToolSet>(&self.inner) {
                Some(owner) if wait => owner.is_started().await,
                Some(owner) => owner.try_is_started().await,
                None => true,
            }
        })
    }

    /// Go `Start`: single-flight; concurrent callers wait for the attempt.
    pub async fn start(&self, ctx: &Context) -> Result<()> {
        self.mu.lock().await;
        let res = self.start_locked(ctx).await;
        self.unlock().await;
        res
    }

    /// Go `TryStart`: never joins an in-flight lifecycle operation
    /// (`Ok(false)`); enforces the retry gate.
    pub async fn try_start(&self, ctx: &Context) -> Result<bool> {
        if !self.mu.try_lock() {
            return Ok(false);
        }
        let res = self.try_start_locked(ctx).await;
        let started = self.st().started;
        self.unlock().await;
        res?;
        // The release handshake may have reaped what this attempt started.
        Ok(started && self.try_is_started().await)
    }

    /// Go `TryStartWithTimeout`. The attempt runs in its own task because a
    /// wedged toolset may ignore cancellation; on timeout it keeps running
    /// under the lifecycle lock and a later call picks up its outcome.
    pub async fn try_start_with_timeout(&self, ctx: &Context, timeout: Duration) -> Result<bool> {
        let timeout = if timeout.is_zero() {
            DEFAULT_START_TIMEOUT
        } else {
            timeout
        };
        let me = self.me.upgrade().expect("StartableToolSet is always held in an Arc");
        let start_ctx = ctx.child();
        let task_ctx = start_ctx.clone();
        let (tx, rx) = tokio::sync::oneshot::channel();
        tokio::spawn(async move {
            let _ = tx.send(me.try_start(&task_ctx).await);
        });
        let res = tokio::select! {
            _ = tokio::time::sleep(timeout) => Err(deadline_exceeded()),
            _ = ctx.cancelled() => Err(Error::Cancelled),
            r = rx => r.unwrap_or(Err(Error::Cancelled)),
        };
        start_ctx.cancel.cancel();
        res
    }

    fn set_start_backoff(&self, err: Error) -> Error {
        let mut st = self.st();
        if !start_backoff_retryable(&err) {
            st.reset_backoff();
            return err;
        }
        st.backoff_attempt += 1;
        let mut delay = compute_start_backoff(st.backoff_attempt, self.opts.jitter.as_deref());
        let hint = retry_after_hint(&err);
        if hint > delay {
            let capped = hint.min(START_BACKOFF_MAX);
            delay = match &self.opts.jitter {
                Some(j) => j(capped),
                None => additive_jitter(capped),
            };
        }
        st.backoff_until = Some(self.now() + delay);
        let err = Arc::new(err);
        st.backoff_err = Some(err.clone());
        shared(&err)
    }

    async fn try_start_locked(&self, ctx: &Context) -> Result<()> {
        {
            let st = self.st();
            if let (Some(until), Some(err)) = (st.backoff_until, &st.backoff_err) {
                if self.now() < until {
                    return Err(shared(err));
                }
            }
        }
        self.start_locked(ctx).await
    }

    async fn start_locked(&self, ctx: &Context) -> Result<()> {
        if self.disposal_requested() {
            return Err(disposed_error());
        }
        let mut recovering = {
            let mut st = self.st();
            st.stopped = false;
            if let Some(run) = &st.run {
                if !run.finished() {
                    return Ok(());
                }
                st.run = None;
                st.started = false;
            }
            st.recovering
        };
        if recovering {
            if let Some(r) = find_reporter(&self.inner) {
                if blocking_reporter_started(r).await {
                    self.st().mark_started();
                    return Ok(());
                }
            }
        }
        if self.st().started {
            match find_reporter(&self.inner) {
                None => return Ok(()),
                Some(r) => {
                    if blocking_reporter_started(r).await {
                        return Ok(());
                    }
                }
            }
            let mut st = self.st();
            st.started = false;
            st.recovering = true;
            recovering = true;
        }

        // Deviation: Go opens a `toolset.start` OTel span here; telemetry is not ported.
        match self.restart_func() {
            Some(restart) if recovering => {
                self.st().attempted = true;
                if let Err(e) = restart.call(ctx).await {
                    {
                        let mut st = self.st();
                        st.recovering = true;
                        st.start_streak.fail();
                        st.recovery_streak.fail();
                    }
                    return Err(self.set_start_backoff(e));
                }
            }
            _ => {
                if let Some(startable) = as_::<dyn Startable>(&self.inner) {
                    self.st().attempted = true;
                    if let Err(e) = startable.start(ctx).await {
                        self.st().start_streak.fail();
                        let partial = find::<PartialStartError>(&e).map(|p| p.lost_after_start);
                        match partial {
                            Some(lost_after_start) => {
                                // Keep the healthy subset listed; the composite's
                                // reporter stays false so the next Start retries.
                                self.st().started = true;
                                let e = self.set_start_backoff(e);
                                if lost_after_start {
                                    self.st().recovery_streak.fail();
                                }
                                return Err(e);
                            }
                            None if recovering => {
                                {
                                    let mut st = self.st();
                                    st.recovering = true;
                                    st.recovery_streak.fail();
                                }
                                return Err(self.set_start_backoff(e));
                            }
                            None => return Err(self.set_start_backoff(e)),
                        }
                    }
                } else if let Some(runnable) = as_::<dyn Runnable>(&self.inner) {
                    let mut st = self.st();
                    st.attempted = true;
                    st.run = Some(ToolsetRun::start(ctx, runnable));
                }
            }
        }
        self.st().mark_started();
        Ok(())
    }

    /// Go `CanRestart`.
    pub fn can_restart(&self) -> bool {
        self.restart_func().is_some()
    }

    // Must not discover capabilities past another lifecycle owner.
    fn restart_func(&self) -> Option<RestartFn> {
        if as_::<dyn Startable>(&self.inner).is_none() && as_::<dyn Runnable>(&self.inner).is_some()
        {
            return None;
        }
        let mut cur = Some(self.inner.clone());
        while let Some(t) = cur {
            if let Some(owner) = as_cap::<StartableToolSet>(&t) {
                return owner.can_restart().then_some(RestartFn::Owner(owner));
            }
            if let Some(r) = as_cap::<dyn Restartable>(&t) {
                return Some(RestartFn::Restarter(r));
            }
            cur = t.unwrap_toolset();
        }
        None
    }

    /// Go `RestartIfSupported`: bypasses the retry gate (explicit operator action).
    pub async fn restart_if_supported(&self, ctx: &Context) -> Result<()> {
        self.mu.lock().await;
        let res = self.restart_locked(ctx).await;
        self.unlock().await;
        res
    }

    async fn restart_locked(&self, ctx: &Context) -> Result<()> {
        if self.disposal_requested() {
            return Err(disposed_error());
        }
        self.st().stopped = false;
        let Some(restart) = self.restart_func() else {
            return Err(Error::Other(anyhow::anyhow!(
                "toolset does not support restart"
            )));
        };
        let was_started = {
            let mut st = self.st();
            let was = st.started;
            st.attempted = true;
            st.started = false;
            was
        };
        if let Err(e) = restart.call(ctx).await {
            {
                let mut st = self.st();
                st.recovering = was_started || st.recovering;
                st.start_streak.fail();
                if was_started {
                    st.recovery_streak.fail();
                }
            }
            return Err(self.set_start_backoff(e));
        }
        let mut st = self.st();
        st.mark_started();
        st.list_streak.reset();
        Ok(())
    }

    /// Go `Stop`: a later Start re-initializes.
    pub async fn stop(&self, ctx: &Context) -> Result<()> {
        self.mu.lock().await;
        let res = self.stop_locked(ctx).await;
        self.unlock().await;
        res
    }

    /// Go `StopIfStarted`: the shutdown-path Stop. If `ctx` ends while
    /// another operation holds the lock, the published request is settled by
    /// that holder's release.
    pub async fn stop_if_started(&self, ctx: &Context) -> Result<()> {
        self.publish_stop_request(ctx);
        if !self.mu.lock_context(ctx).await {
            return Err(Error::Cancelled);
        }
        {
            let mut r = self.stop_req.lock().unwrap();
            r.requested = false;
            r.ctx = None;
        }
        let pending = {
            let st = self.st();
            (!st.started && st.run.is_none()).then(|| st.stop_err.clone())
        };
        let res = match pending {
            Some(stop_err) => stop_err.map_or(Ok(()), |e| Err(shared(&e))),
            None => self.stop_locked(ctx).await,
        };
        self.unlock().await;
        res
    }

    /// Go `ExportedPublishStopRequest`: leaves a pending stop request as a
    /// requester that lost the lock race would. Test hook.
    #[doc(hidden)]
    pub fn publish_stop_request(&self, ctx: &Context) {
        let mut r = self.stop_req.lock().unwrap();
        r.requested = true;
        r.ctx = Some(ctx.clone());
    }

    async fn stop_locked(&self, ctx: &Context) -> Result<()> {
        let run = {
            let mut st = self.st();
            if st.disposed {
                return st.dispose_err.as_ref().map_or(Ok(()), |e| Err(shared(e)));
            }
            st.stopped = true;
            st.started = false;
            st.attempted = false;
            st.recovering = false;
            st.start_streak.reset();
            st.list_streak.reset();
            st.recovery_streak.reset();
            st.reset_backoff();
            st.stop_err = None;
            st.run.take()
        };
        if let Some(run) = run {
            run.stop().await;
        } else if let Some(startable) = as_::<dyn Startable>(&self.inner) {
            if let Err(e) = startable.stop(ctx).await {
                let e = Arc::new(e);
                self.st().stop_err = Some(e.clone());
                return Err(shared(&e));
            }
        }
        Ok(())
    }

    /// Releases the lifecycle lock after settling pending stop requests.
    /// Returns whether any request was settled.
    pub(crate) async fn unlock(&self) -> bool {
        let mut settled = false;
        while !self.settle_stop_request_and_release().await {
            settled = true;
        }
        settled
    }

    /// Releases the lock without the stop-request handshake (disposal defers it).
    pub(crate) fn release_raw(&self) {
        self.mu.release();
    }

    async fn settle_stop_request_and_release(&self) -> bool {
        let ctx = {
            let mut r = self.stop_req.lock().unwrap();
            if !r.requested {
                // Release before dropping the request lock: a request published
                // after this check finds the lock free.
                self.mu.release();
                return true;
            }
            r.requested = false;
            r.ctx.take().unwrap_or_default().without_cancel()
        };
        let live = {
            let st = self.st();
            st.started || st.run.is_some()
        };
        if live {
            if let Err(e) = self.stop_locked(&ctx).await {
                let me: Arc<dyn ToolSet> = self.me.upgrade().expect("held in an Arc");
                tracing::warn!(toolset = %describe_toolset(&me), error = %e, "Failed to stop toolset for a pending shutdown request");
            }
        }
        false
    }

    /// Go `ShouldReportFailure`.
    pub async fn should_report_failure(&self) -> bool {
        self.report(|st| st.start_streak.should_report()).await
    }

    /// Go `ShouldReportListFailure`.
    pub async fn should_report_list_failure(&self) -> bool {
        self.report(|st| st.list_streak.should_report()).await
    }

    /// Go `ShouldReportRecoveryFailure`: only for toolsets that were working.
    pub async fn should_report_recovery_failure(&self) -> bool {
        self.report(|st| st.recovery_streak.should_report()).await
    }

    async fn report(&self, f: impl FnOnce(&mut St) -> bool) -> bool {
        self.mu.lock().await;
        let r = f(&mut self.st());
        self.unlock().await;
        r
    }

    pub(crate) fn begin_disposal(&self) -> Option<CancellationToken> {
        let mut l = self.listing.lock().unwrap();
        l.disposing = true;
        (l.listings != 0).then(|| l.done.clone()).flatten()
    }

    pub(crate) fn disposal_requested(&self) -> bool {
        self.listing.lock().unwrap().disposing
    }

    /// Go `(*StartableToolSet).Dispose`.
    pub async fn dispose(&self, ctx: &Context) -> Result<()> {
        let me: Arc<dyn ToolSet> = self.me.upgrade().expect("held in an Arc");
        crate::disposal::dispose(ctx, &[me]).await
    }
}

fn disposed_error() -> Error {
    Error::Other(anyhow::anyhow!("toolset is disposed"))
}

#[async_trait]
impl ToolSet for StartableToolSet {
    async fn tools(&self, ctx: &Context) -> Result<Vec<Tool>> {
        {
            let mut l = self.listing.lock().unwrap();
            if l.disposing {
                return Err(disposed_error());
            }
            if l.listings == 0 {
                l.done = Some(CancellationToken::new());
            }
            l.listings += 1;
        }
        let _guard = ListingGuard(&self.listing);

        let res = self.inner.tools(ctx).await;

        self.mu.lock().await;
        {
            let mut st = self.st();
            // Listing may create resources even after an earlier Stop.
            st.stopped = false;
            match &res {
                Ok(_) => st.list_streak.reset(),
                Err(_) => st.list_streak.fail(),
            }
        }
        self.unlock().await;
        res
    }

    fn provide(self: Arc<Self>, cap: TypeId) -> Option<Box<dyn Any + Send + Sync>> {
        crate::provide_caps!(self, cap, dyn Startable, dyn StartReporter, Self)
    }

    fn unwrap_toolset(&self) -> Option<Arc<dyn ToolSet>> {
        Some(self.inner.clone())
    }
}

#[async_trait]
impl Startable for StartableToolSet {
    async fn start(&self, ctx: &Context) -> Result<()> {
        StartableToolSet::start(self, ctx).await
    }
    async fn stop(&self, ctx: &Context) -> Result<()> {
        StartableToolSet::stop(self, ctx).await
    }
}

#[async_trait]
impl StartReporter for StartableToolSet {
    async fn is_started(&self) -> bool {
        StartableToolSet::is_started(self).await
    }
}

/// Go `startBackoffRetryable`: a crash-loop verdict or a retryable HTTP
/// status carried by a structured status error. Plain message text never arms.
fn start_backoff_retryable(err: &Error) -> bool {
    if find::<lifecycle::Error>(err).is_some_and(|e| e.is(Sentinel::CrashLooping)) {
        return true;
    }
    status_of(err).is_some_and(|(code, _)| retryable_status(code))
}

// Same list as Go `modelerrors.isRetryableStatusCode` (+429).
fn retryable_status(code: u16) -> bool {
    matches!(code, 408 | 429 | 500 | 502 | 503 | 504 | 529)
}

fn status_of(err: &Error) -> Option<(u16, Duration)> {
    use ruagent_support::modelerrors::StatusError;
    if let Some(se) = find::<StatusError>(err) {
        return Some((se.status_code, se.retry_after));
    }
    let found = std::cell::Cell::new(None);
    any_core(err, &|e| match e {
        Error::Status {
            status,
            retry_after,
            ..
        } => {
            found.set(Some((*status, retry_after.unwrap_or_default())));
            true
        }
        _ => false,
    });
    found.get()
}

fn retry_after_hint(err: &Error) -> Duration {
    status_of(err).map(|(_, d)| d).unwrap_or_default()
}

/// Go `computeStartBackoff`: base·2^(attempt-1) capped at max, then jitter.
pub fn compute_start_backoff(attempt: u32, jitter: Option<&(dyn Fn(Duration) -> Duration + Send + Sync)>) -> Duration {
    let attempt = attempt.max(1);
    let mut nominal = START_BACKOFF_BASE;
    for _ in 1..attempt {
        nominal *= 2;
        if nominal >= START_BACKOFF_MAX {
            nominal = START_BACKOFF_MAX;
            break;
        }
    }
    match jitter {
        Some(j) => j(nominal),
        None => additive_jitter(nominal),
    }
}

/// Go `additiveJitter`: d + U[0, d/5].
fn additive_jitter(d: Duration) -> Duration {
    let max = (d / 5).as_nanos() as u64;
    d + Duration::from_nanos(rand::thread_rng().gen_range(0..=max))
}

#[cfg(test)]
#[path = "startable_tests.rs"]
mod tests;
