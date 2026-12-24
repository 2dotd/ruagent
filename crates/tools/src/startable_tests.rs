//! Ports of `startable_test.go`, `startable_backoff_test.go`,
//! `startable_backoff_regression_test.go`, `runnable_test.go`,
//! `runnable_probe_test.go` and `stop_result_test.go`. Go `synctest` bubbles
//! become tokio paused time.

use std::any::{Any, TypeId};
use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering::SeqCst};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use ruagent_core::context::Context;
use ruagent_core::tools::{Tool, ToolSet};
use ruagent_core::{Error, Result};
use ruagent_support::modelerrors::StatusError;
use tokio::time::Instant;
use tokio_util::sync::CancellationToken;

use super::*;
use crate::capabilities::{Describer, Restartable, Runnable, StartReporter, Startable};
use crate::errors::{find, is_canceled, is_deadline_exceeded};
use crate::interactive::{is_authorization_required, AuthorizationRequiredError};
use crate::lifecycle::{self, Sentinel};
use crate::named::{describe_toolset, with_name};
use crate::start_errors::{is_partial_start, PartialStartError, TotalStartError};

#[derive(Debug, thiserror::Error)]
#[error("{0}")]
struct E(&'static str);

fn msg_of(e: &Error) -> Option<&'static str> {
    find::<E>(e).map(|x| x.0)
}

/// Scripted error, built fresh per call (`core::Error` is not `Clone`).
#[derive(Clone)]
enum Spec {
    Plain(&'static str),
    Partial {
        msg: &'static str,
        lost: bool,
        auth_only: bool,
    },
    PartialOf(Vec<Spec>),
    Auth,
    Status(u16, Duration),
    Wrap(Sentinel),
    CrashLoop,
    Canceled,
}

fn make(s: &Spec) -> Error {
    match s {
        Spec::Plain(m) => anyhow::Error::new(E(m)).into(),
        Spec::Partial {
            msg,
            lost,
            auth_only,
        } => PartialStartError {
            err: crate::errors::join([make(&Spec::Plain(msg))]),
            auth_only: *auth_only,
            lost_after_start: *lost,
        }
        .into(),
        Spec::PartialOf(c) => PartialStartError::new(c.iter().map(make)).into(),
        Spec::Auth => AuthorizationRequiredError {
            url: "https://example.test/mcp".into(),
        }
        .into(),
        Spec::Status(code, ra) => {
            anyhow::Error::new(StatusError::new(*code, "status").with_retry_after(*ra)).into()
        }
        Spec::Wrap(s) => lifecycle::Error::wrap(*s, lifecycle::Error::msg("detail")).into(),
        Spec::CrashLoop => lifecycle::Error::wrap(
            Sentinel::CrashLooping,
            Sentinel::ServerCrashed.into(),
        )
        .into(),
        Spec::Canceled => Error::Cancelled,
    }
}

fn ctx() -> Context {
    Context::background()
}

fn cancelled_ctx() -> Context {
    let c = Context::background();
    c.cancel.cancel();
    c
}

fn new(inner: Arc<dyn ToolSet>) -> Arc<StartableToolSet> {
    StartableToolSet::new(inner, StartableOpts::default())
}

fn throttled(inner: Arc<dyn ToolSet>) -> Arc<StartableToolSet> {
    StartableToolSet::new(inner, StartableOpts::default().with_start_retry_jitter(|d| d))
}

fn tool(name: &str) -> Tool {
    Tool {
        name: name.into(),
        ..Default::default()
    }
}

macro_rules! toolset {
    ($t:ty, [$($cap:ty),*]) => {
        #[async_trait]
        impl ToolSet for $t {
            async fn tools(&self, _: &Context) -> Result<Vec<Tool>> {
                Ok(vec![tool(stringify!($t))])
            }
            fn provide(self: Arc<Self>, cap: TypeId) -> Option<Box<dyn Any + Send + Sync>> {
                crate::provide_caps!(self, cap, $($cap,)* Self)
            }
        }
    };
}

/// Startable with a scripted sequence of start results (Go `flappyToolSet`).
#[derive(Default)]
struct Flappy {
    errs: Mutex<VecDeque<Option<Spec>>>,
    startups: AtomicUsize,
}
impl Flappy {
    fn new(errs: Vec<Option<Spec>>) -> Arc<Self> {
        Arc::new(Self {
            errs: Mutex::new(errs.into()),
            ..Default::default()
        })
    }
}
toolset!(Flappy, [dyn Startable]);
#[async_trait]
impl Startable for Flappy {
    async fn start(&self, _: &Context) -> Result<()> {
        if let Some(Some(s)) = self.errs.lock().unwrap().pop_front() {
            return Err(make(&s));
        }
        self.startups.fetch_add(1, SeqCst);
        Ok(())
    }
    async fn stop(&self, _: &Context) -> Result<()> {
        Ok(())
    }
}

/// Go `listFlappyToolSet`: scripted `Tools` results, no lifecycle.
struct ListFlappy(Mutex<VecDeque<Option<&'static str>>>);
#[async_trait]
impl ToolSet for ListFlappy {
    async fn tools(&self, _: &Context) -> Result<Vec<Tool>> {
        if let Some(Some(m)) = self.0.lock().unwrap().pop_front() {
            return Err(make(&Spec::Plain(m)));
        }
        Ok(vec![tool("flappy_tool")])
    }
}

/// Go `reportingToolSet` / `recoveryFailingToolSet` / `reportingStartOnlyToolSet`.
#[derive(Default)]
struct Reporting {
    started: AtomicBool,
    start_calls: AtomicUsize,
    restart_calls: AtomicUsize,
    stops: AtomicUsize,
    restart_err: Mutex<Option<&'static str>>,
    // recoveryFailingToolSet leaves `started` untouched on a successful Restart.
    restart_keeps_state: bool,
}
toolset!(Reporting, [dyn Startable, dyn StartReporter, dyn Restartable]);
#[async_trait]
impl Startable for Reporting {
    async fn start(&self, _: &Context) -> Result<()> {
        self.start_calls.fetch_add(1, SeqCst);
        self.started.store(true, SeqCst);
        Ok(())
    }
    async fn stop(&self, _: &Context) -> Result<()> {
        self.stops.fetch_add(1, SeqCst);
        self.started.store(false, SeqCst);
        Ok(())
    }
}
#[async_trait]
impl StartReporter for Reporting {
    async fn is_started(&self) -> bool {
        self.started.load(SeqCst)
    }
}
#[async_trait]
impl Restartable for Reporting {
    async fn restart(&self, _: &Context) -> Result<()> {
        self.restart_calls.fetch_add(1, SeqCst);
        if let Some(m) = *self.restart_err.lock().unwrap() {
            return Err(make(&Spec::Plain(m)));
        }
        if !self.restart_keeps_state {
            self.started.store(true, SeqCst);
        }
        Ok(())
    }
}

#[derive(Default)]
struct StartOnly {
    started: AtomicBool,
    start_calls: AtomicUsize,
}
toolset!(StartOnly, [dyn Startable, dyn StartReporter]);
#[async_trait]
impl Startable for StartOnly {
    async fn start(&self, _: &Context) -> Result<()> {
        self.start_calls.fetch_add(1, SeqCst);
        self.started.store(true, SeqCst);
        Ok(())
    }
    async fn stop(&self, _: &Context) -> Result<()> {
        self.started.store(false, SeqCst);
        Ok(())
    }
}
#[async_trait]
impl StartReporter for StartOnly {
    async fn is_started(&self) -> bool {
        self.started.load(SeqCst)
    }
}

/// Go `partialFlappyToolSet`: reporter true only after a fully-successful Start.
#[derive(Default)]
struct PartialFlappy {
    errs: Mutex<VecDeque<Option<Spec>>>,
    starts: AtomicUsize,
    healthy: AtomicBool,
}
impl PartialFlappy {
    fn new(errs: Vec<Option<Spec>>) -> Arc<Self> {
        Arc::new(Self {
            errs: Mutex::new(errs.into()),
            ..Default::default()
        })
    }
}
toolset!(PartialFlappy, [dyn Startable, dyn StartReporter]);
#[async_trait]
impl Startable for PartialFlappy {
    async fn start(&self, _: &Context) -> Result<()> {
        self.starts.fetch_add(1, SeqCst);
        if let Some(Some(s)) = self.errs.lock().unwrap().pop_front() {
            self.healthy.store(false, SeqCst);
            return Err(make(&s));
        }
        self.healthy.store(true, SeqCst);
        Ok(())
    }
    async fn stop(&self, _: &Context) -> Result<()> {
        self.healthy.store(false, SeqCst);
        Ok(())
    }
}
#[async_trait]
impl StartReporter for PartialFlappy {
    async fn is_started(&self) -> bool {
        self.healthy.load(SeqCst)
    }
}

/// Go `blockingToolSet`: Start blocks until released.
#[derive(Default)]
struct Blocking {
    entered: CancellationToken,
    release: CancellationToken,
    start_err: Mutex<Option<&'static str>>,
    calls: AtomicUsize,
    stops: AtomicUsize,
}
impl Blocking {
    fn released() -> Arc<Self> {
        let b = Self::default();
        b.release.cancel();
        Arc::new(b)
    }
}
toolset!(Blocking, [dyn Startable]);
#[async_trait]
impl Startable for Blocking {
    async fn start(&self, _: &Context) -> Result<()> {
        self.calls.fetch_add(1, SeqCst);
        self.entered.cancel();
        self.release.cancelled().await;
        match *self.start_err.lock().unwrap() {
            Some(m) => Err(make(&Spec::Plain(m))),
            None => Ok(()),
        }
    }
    async fn stop(&self, _: &Context) -> Result<()> {
        self.stops.fetch_add(1, SeqCst);
        Ok(())
    }
}

/// Go `barrierReporterToolSet`: the reporter probe can be armed to block once.
#[derive(Default)]
struct Barrier {
    entered: CancellationToken,
    release: CancellationToken,
    armed: AtomicBool,
    started: AtomicBool,
    stops: AtomicUsize,
}
toolset!(Barrier, [dyn Startable, dyn StartReporter]);
#[async_trait]
impl Startable for Barrier {
    async fn start(&self, _: &Context) -> Result<()> {
        self.started.store(true, SeqCst);
        Ok(())
    }
    async fn stop(&self, _: &Context) -> Result<()> {
        self.stops.fetch_add(1, SeqCst);
        self.started.store(false, SeqCst);
        Ok(())
    }
}
#[async_trait]
impl StartReporter for Barrier {
    async fn is_started(&self) -> bool {
        if self.armed.swap(false, SeqCst) {
            self.entered.cancel();
            self.release.cancelled().await;
        }
        self.started.load(SeqCst)
    }
}

struct Stub;
#[async_trait]
impl ToolSet for Stub {
    async fn tools(&self, _: &Context) -> Result<Vec<Tool>> {
        Ok(vec![])
    }
}

struct Desc(&'static str);
toolset!(Desc, [dyn Describer]);
impl Describer for Desc {
    fn describe(&self) -> String {
        self.0.into()
    }
}

// ---- DescribeToolSet ----

#[test]
fn describe_toolset_uses_describer() {
    let ts: Arc<dyn ToolSet> = Arc::new(Desc("mcp(ref=docker:github-official)"));
    assert_eq!(describe_toolset(&ts), "mcp(ref=docker:github-official)");
}

#[test]
fn describe_toolset_unwraps_startable_and_uses_describer() {
    let ts: Arc<dyn ToolSet> = new(Arc::new(Desc("mcp(stdio cmd=python args=-m,srv)")));
    assert_eq!(describe_toolset(&ts), "mcp(stdio cmd=python args=-m,srv)");
}

// Go falls back to the `%T` type name; see Deviations in docs/port/tools.md.
#[test]
fn describe_toolset_falls_back_when_describe_empty() {
    let ts: Arc<dyn ToolSet> = new(Arc::new(Desc("")));
    assert_eq!(describe_toolset(&ts), "toolset");
}

// ---- failure streaks ----

#[tokio::test]
async fn should_report_failure_once_per_streak() {
    let f = Flappy::new(vec![Some(Spec::Plain("boom")), Some(Spec::Plain("boom")), None]);
    let s = new(f);
    assert!(s.start(&ctx()).await.is_err());
    assert!(s.should_report_failure().await);
    assert!(!s.should_report_failure().await);
    assert!(s.start(&ctx()).await.is_err());
    assert!(!s.should_report_failure().await, "duplicate failure must not report");
    assert!(s.start(&ctx()).await.is_ok());
    assert!(!s.should_report_failure().await);
}

#[tokio::test]
async fn recovery_resets_streak() {
    let s = new(Flappy::new(vec![Some(Spec::Plain("boom")), None, Some(Spec::Plain("boom"))]));
    assert!(s.start(&ctx()).await.is_err());
    assert!(s.should_report_failure().await);
    assert!(s.start(&ctx()).await.is_ok());
    assert!(s.stop(&ctx()).await.is_ok());
    assert!(s.start(&ctx()).await.is_err());
    assert!(s.should_report_failure().await, "fresh failure after recovery must warn");
}

#[tokio::test]
async fn stop_resets_failure_state() {
    let s = new(Flappy::new(vec![Some(Spec::Plain("boom")), Some(Spec::Plain("boom"))]));
    assert!(s.start(&ctx()).await.is_err());
    assert!(s.should_report_failure().await);
    assert!(s.stop(&ctx()).await.is_ok());
    assert!(s.start(&ctx()).await.is_err());
    assert!(s.should_report_failure().await);
}

#[tokio::test]
async fn should_report_list_failure_once_per_streak() {
    let s = new(Arc::new(ListFlappy(Mutex::new(
        vec![Some("toolset not started"), Some("toolset not started"), None].into(),
    ))));
    assert!(s.tools(&ctx()).await.is_err());
    assert!(s.should_report_list_failure().await);
    assert!(!s.should_report_list_failure().await);
    assert!(s.tools(&ctx()).await.is_err());
    assert!(!s.should_report_list_failure().await);
    assert!(s.tools(&ctx()).await.is_ok());
    assert!(!s.should_report_list_failure().await);
}

#[tokio::test]
async fn list_failure_recovery_resets_streak() {
    let s = new(Arc::new(ListFlappy(Mutex::new(
        vec![Some("x"), None, Some("x")].into(),
    ))));
    assert!(s.tools(&ctx()).await.is_err());
    assert!(s.should_report_list_failure().await);
    assert!(s.tools(&ctx()).await.is_ok());
    assert!(s.tools(&ctx()).await.is_err());
    assert!(s.should_report_list_failure().await);
}

// ---- explicit restart / recovery ----

#[tokio::test]
async fn explicit_restart_synchronizes_lifecycle_state() {
    let inner = Arc::new(Reporting::default());
    let s = new(inner.clone());
    s.start(&ctx()).await.unwrap();
    assert!(s.can_restart());
    s.restart_if_supported(&ctx()).await.unwrap();
    assert_eq!(inner.restart_calls.load(SeqCst), 1);
    assert!(s.is_started().await);
    s.stop_if_started(&ctx()).await.unwrap();
    assert_eq!(inner.stops.load(SeqCst), 1, "restart must leave the wrapper latched for shutdown");
    assert!(!inner.started.load(SeqCst));
}

#[tokio::test]
async fn explicit_restart_failure_synchronizes_lifecycle_state() {
    let inner = Arc::new(Reporting {
        restart_err: Mutex::new(Some("restart failed")),
        ..Default::default()
    });
    let s = new(inner);
    s.start(&ctx()).await.unwrap();
    let e = s.restart_if_supported(&ctx()).await.unwrap_err();
    assert_eq!(msg_of(&e), Some("restart failed"));
    assert!(!s.is_started().await);
    assert!(s.should_report_failure().await);
    assert!(s.should_report_recovery_failure().await);
}

#[tokio::test]
async fn explicit_restart_unsupported() {
    let s = new(Arc::new(Stub));
    assert!(!s.can_restart());
    let e = s.restart_if_supported(&ctx()).await.unwrap_err();
    assert!(e.to_string().contains("does not support restart"));
    assert!(!s.is_started().await);
}

#[tokio::test]
async fn recovers_dead_underlying_with_restart() {
    let inner = Arc::new(Reporting::default());
    let s = new(inner.clone());
    s.start(&ctx()).await.unwrap();
    assert!(s.is_started().await);
    assert_eq!(inner.start_calls.load(SeqCst), 1);
    inner.started.store(false, SeqCst);
    s.start(&ctx()).await.unwrap();
    assert!(s.is_started().await);
    assert_eq!(inner.start_calls.load(SeqCst), 1, "recovery should prefer Restart over Start");
    assert_eq!(inner.restart_calls.load(SeqCst), 1);
}

#[tokio::test]
async fn recovers_dead_underlying_with_start_fallback() {
    let inner = Arc::new(StartOnly::default());
    let s = new(inner.clone());
    s.start(&ctx()).await.unwrap();
    inner.started.store(false, SeqCst);
    s.start(&ctx()).await.unwrap();
    assert!(s.is_started().await);
    assert_eq!(inner.start_calls.load(SeqCst), 2);
}

#[tokio::test]
async fn no_start_reporter_preserves_latched_start() {
    let inner = Flappy::new(vec![]);
    let s = new(inner.clone());
    s.start(&ctx()).await.unwrap();
    s.start(&ctx()).await.unwrap();
    assert_eq!(inner.startups.load(SeqCst), 1);
}

fn recovery_failing() -> Arc<Reporting> {
    Arc::new(Reporting {
        restart_err: Mutex::new(Some("authentication required")),
        restart_keeps_state: true,
        ..Default::default()
    })
}

#[tokio::test]
async fn should_report_recovery_failure_once_per_streak() {
    let inner = recovery_failing();
    let s = new(inner.clone());
    s.start(&ctx()).await.unwrap();
    assert!(!s.should_report_recovery_failure().await);
    inner.started.store(false, SeqCst);
    assert!(s.start(&ctx()).await.is_err());
    assert!(s.should_report_recovery_failure().await);
    assert!(!s.should_report_recovery_failure().await);
}

#[tokio::test]
async fn should_report_recovery_failure_not_fired_for_initial_startup() {
    let s = new(Flappy::new(vec![Some(Spec::Plain("startup")), Some(Spec::Plain("startup"))]));
    assert!(s.start(&ctx()).await.is_err());
    assert!(!s.should_report_recovery_failure().await);
    assert!(s.start(&ctx()).await.is_err());
    assert!(!s.should_report_recovery_failure().await);
}

#[tokio::test]
async fn should_report_recovery_failure_resets_on_success() {
    let inner = recovery_failing();
    let s = new(inner.clone());
    s.start(&ctx()).await.unwrap();
    assert!(s.is_started().await);
    inner.started.store(false, SeqCst);
    assert!(s.start(&ctx()).await.is_err());
    assert!(s.should_report_recovery_failure().await);
    assert!(!s.should_report_recovery_failure().await);
    *inner.restart_err.lock().unwrap() = None;
    s.start(&ctx()).await.unwrap();
    assert!(s.is_started().await);
    assert!(!s.should_report_recovery_failure().await);
    *inner.restart_err.lock().unwrap() = Some("authentication required");
    inner.started.store(false, SeqCst);
    let _ = s.start(&ctx()).await;
    assert!(s.should_report_recovery_failure().await);
}

#[tokio::test]
async fn should_report_recovery_failure_resets_on_stop() {
    let inner = recovery_failing();
    let s = new(inner.clone());
    s.start(&ctx()).await.unwrap();
    inner.started.store(false, SeqCst);
    assert!(s.start(&ctx()).await.is_err());
    assert!(s.should_report_recovery_failure().await);
    s.stop(&ctx()).await.unwrap();
    inner.started.store(false, SeqCst);
    *inner.restart_err.lock().unwrap() = None;
    s.start(&ctx()).await.unwrap();
    inner.started.store(false, SeqCst);
    *inner.restart_err.lock().unwrap() = Some("authentication required");
    assert!(s.start(&ctx()).await.is_err());
    assert!(s.should_report_recovery_failure().await);
}

// ---- partial starts ----

fn partial(msg: &'static str) -> Option<Spec> {
    Some(Spec::Partial {
        msg,
        lost: false,
        auth_only: false,
    })
}

#[tokio::test]
async fn partial_start_latches_started_and_retries() {
    let inner = PartialFlappy::new(vec![partial("boom"), partial("boom"), None]);
    let s = new(inner.clone());
    let e = s.start(&ctx()).await.unwrap_err();
    assert!(is_partial_start(&e));
    assert!(s.is_started().await, "partial start must latch the wrapper");
    assert!(s.should_report_failure().await);
    assert_eq!(s.tools(&ctx()).await.unwrap().len(), 1);

    assert!(s.start(&ctx()).await.is_err());
    assert_eq!(inner.starts.load(SeqCst), 2, "degraded composite must be retried");
    assert!(s.is_started().await);
    assert!(!s.should_report_failure().await);

    s.start(&ctx()).await.unwrap();
    assert_eq!(inner.starts.load(SeqCst), 3);
    s.start(&ctx()).await.unwrap();
    assert_eq!(inner.starts.load(SeqCst), 3, "fully-started composite must not be re-started");

    inner.healthy.store(false, SeqCst);
    inner.errs.lock().unwrap().push_back(partial("boom"));
    assert!(s.start(&ctx()).await.is_err());
    assert!(s.should_report_failure().await);
}

#[tokio::test]
async fn non_partial_failure_stays_unstarted() {
    let s = new(Flappy::new(vec![Some(Spec::Plain("boom"))]));
    assert!(s.start(&ctx()).await.is_err());
    assert!(!s.is_started().await);
}

#[tokio::test]
async fn recovery_failure_via_start_marks_recovery_streak() {
    let inner = PartialFlappy::new(vec![None, Some(Spec::Plain("session lost"))]);
    let s = new(inner.clone());
    s.start(&ctx()).await.unwrap();
    assert!(!s.should_report_recovery_failure().await);
    inner.healthy.store(false, SeqCst);
    assert!(s.start(&ctx()).await.is_err());
    assert!(s.should_report_recovery_failure().await);
    assert!(!s.should_report_recovery_failure().await);
}

#[tokio::test]
async fn partial_start_initial_failure_never_marks_recovery_streak() {
    let p = Some(Spec::Partial {
        msg: "authorization deferred",
        lost: false,
        auth_only: true,
    });
    let s = new(PartialFlappy::new(vec![p.clone(), p.clone(), p]));
    for turn in 1..=3 {
        assert!(s.start(&ctx()).await.is_err(), "turn {turn}");
        assert!(!s.should_report_recovery_failure().await, "turn {turn}");
    }
    assert!(s.is_started().await);
}

#[tokio::test]
async fn partial_start_lost_after_start_marks_recovery_streak() {
    let lost = Some(Spec::Partial {
        msg: "session lost",
        lost: true,
        auth_only: false,
    });
    let inner = PartialFlappy::new(vec![None, lost]);
    let s = new(inner.clone());
    s.start(&ctx()).await.unwrap();
    inner.healthy.store(false, SeqCst);
    assert!(s.start(&ctx()).await.is_err());
    assert!(s.should_report_recovery_failure().await);
    assert!(!s.should_report_recovery_failure().await);
}

#[test]
fn partial_and_total_start_error_nil_safety() {
    assert_eq!(PartialStartError::default().to_string(), "partial toolset start failure");
    assert_eq!(TotalStartError::default().to_string(), "total toolset start failure");
}

fn auth_wrapped() -> Error {
    anyhow::Error::new(make(&Spec::Auth)).context("mcp(a)").into()
}

#[test]
fn is_authorization_required_partial_start_classification() {
    let auth_only: Error = PartialStartError::new([auth_wrapped()]).into();
    assert!(is_partial_start(&auth_only));
    assert!(is_authorization_required(&auth_only));
    let mixed: Error =
        PartialStartError::new([auth_wrapped(), make(&Spec::Plain("connection refused"))]).into();
    assert!(is_partial_start(&mixed));
    assert!(!is_authorization_required(&mixed));
    let rewrapped: Error = anyhow::Error::new(mixed).context("starting").into();
    assert!(!is_authorization_required(&rewrapped));
    assert_eq!(msg_of(&rewrapped), Some("connection refused"), "non-auth cause stays reachable");
    assert!(find::<AuthorizationRequiredError>(&rewrapped).is_some());
    let non_auth: Error = PartialStartError::new([make(&Spec::Plain("x"))]).into();
    assert!(!is_authorization_required(&non_auth));
    assert!(is_authorization_required(&auth_wrapped()));
}

#[test]
fn is_authorization_required_total_start_classification() {
    let auth_only: Error = TotalStartError::new([auth_wrapped()]).into();
    assert!(!is_partial_start(&auth_only));
    assert!(is_authorization_required(&auth_only));
    let mixed: Error =
        TotalStartError::new([auth_wrapped(), make(&Spec::Plain("connection refused"))]).into();
    assert!(!is_partial_start(&mixed));
    assert!(!is_authorization_required(&mixed));
    assert_eq!(msg_of(&mixed), Some("connection refused"));
    assert!(find::<AuthorizationRequiredError>(&mixed).is_some());
    assert!(!is_authorization_required(
        &TotalStartError::new([make(&Spec::Plain("x"))]).into()
    ));
}

// ---- non-blocking probes and shutdown ----

fn spawn_start(s: &Arc<StartableToolSet>) -> tokio::task::JoinHandle<Result<()>> {
    let s = s.clone();
    tokio::spawn(async move { s.start(&ctx()).await })
}

#[tokio::test]
async fn try_start_skips_in_flight_start() {
    let inner = Arc::new(Blocking::default());
    let s = new(inner.clone());
    assert!(!s.try_is_started().await);
    let h = spawn_start(&s);
    inner.entered.cancelled().await;
    assert!(!s.try_start(&ctx()).await.unwrap(), "TryStart must not join an in-flight start");
    assert_eq!(inner.calls.load(SeqCst), 1);
    assert!(!s.try_is_started().await);
    inner.release.cancel();
    h.await.unwrap().unwrap();
    assert!(!s.should_report_failure().await, "skipped TryStart must not record a failure");
    assert!(s.is_started().await);
    assert!(s.try_is_started().await);
    assert!(s.try_start(&ctx()).await.unwrap());
    assert_eq!(inner.calls.load(SeqCst), 1);
}

#[tokio::test]
async fn try_state() {
    let inner = Arc::new(Blocking::default());
    let s = new(inner.clone());
    assert_eq!(s.try_state().await, (false, false));
    let h = spawn_start(&s);
    inner.entered.cancelled().await;
    assert_eq!(s.try_state().await, (false, true));
    inner.release.cancel();
    h.await.unwrap().unwrap();
    assert_eq!(s.try_state().await, (true, false));
}

#[tokio::test]
async fn try_start_runs_start_logic() {
    let f = Flappy::new(vec![Some(Spec::Plain("boom")), None]);
    let s = new(f.clone());
    let e = s.try_start(&ctx()).await.unwrap_err();
    assert_eq!(msg_of(&e), Some("boom"));
    assert!(s.should_report_failure().await);
    assert!(s.try_start(&ctx()).await.unwrap());
    assert!(s.is_started().await);
    assert_eq!(f.startups.load(SeqCst), 1);
}

#[tokio::test(start_paused = true)]
async fn try_start_with_timeout_abandons_wedged_start() {
    let inner = Arc::new(Blocking::default());
    let s = new(inner.clone());
    let begin = Instant::now();
    let e = s.try_start_with_timeout(&ctx(), Duration::from_secs(1)).await.unwrap_err();
    assert!(is_deadline_exceeded(&e), "{e}");
    assert_eq!(begin.elapsed(), Duration::from_secs(1));
    assert!(!s.try_start_with_timeout(&ctx(), Duration::from_secs(1)).await.unwrap());
    assert_eq!(inner.calls.load(SeqCst), 1);
    inner.release.cancel();
    tokio::task::yield_now().await;
    assert!(s.is_started().await);
    assert!(s.try_start_with_timeout(&ctx(), Duration::from_secs(1)).await.unwrap());
    assert_eq!(inner.calls.load(SeqCst), 1);
}

#[tokio::test]
async fn stop_if_started_leaves_never_started_untouched() {
    let inner = Arc::new(Blocking::default());
    let s = new(inner.clone());
    s.stop_if_started(&ctx()).await.unwrap();
    assert_eq!(inner.stops.load(SeqCst), 0);
}

#[tokio::test]
async fn stop_if_started_stops_started() {
    let inner = Blocking::released();
    let s = new(inner.clone());
    s.start(&ctx()).await.unwrap();
    s.stop_if_started(&ctx()).await.unwrap();
    assert_eq!(inner.stops.load(SeqCst), 1);
    assert!(!s.is_started().await);
}

#[tokio::test]
async fn stop_if_started_expired_context_stops_responsive_toolset() {
    let inner = Blocking::released();
    let s = new(inner.clone());
    s.start(&ctx()).await.unwrap();
    s.stop_if_started(&cancelled_ctx()).await.unwrap();
    assert_eq!(inner.stops.load(SeqCst), 1);
    assert!(!s.is_started().await);
}

#[tokio::test]
async fn stop_if_started_honors_context() {
    let inner = Arc::new(Blocking::default());
    let s = new(inner.clone());
    let h = spawn_start(&s);
    inner.entered.cancelled().await;
    let e = s.stop_if_started(&cancelled_ctx()).await.unwrap_err();
    assert!(is_canceled(&e));
    assert_eq!(inner.stops.load(SeqCst), 0);
    inner.release.cancel();
    h.await.unwrap().unwrap();
    assert_eq!(inner.stops.load(SeqCst), 1, "late start must be reaped");
    assert!(!s.is_started().await);
    s.start(&ctx()).await.unwrap();
    assert!(s.is_started().await);
    assert_eq!(inner.stops.load(SeqCst), 1, "a later deliberate start must not be reaped");
}

#[tokio::test]
async fn stop_if_started_request_discarded_on_failed_start() {
    let inner = Arc::new(Blocking {
        start_err: Mutex::new(Some("boom")),
        ..Default::default()
    });
    let s = new(inner.clone());
    let h = spawn_start(&s);
    inner.entered.cancelled().await;
    assert!(is_canceled(&s.stop_if_started(&cancelled_ctx()).await.unwrap_err()));
    inner.release.cancel();
    assert_eq!(msg_of(&h.await.unwrap().unwrap_err()), Some("boom"));
    assert_eq!(inner.stops.load(SeqCst), 0);
    *inner.start_err.lock().unwrap() = None;
    s.start(&ctx()).await.unwrap();
    assert!(s.is_started().await);
    assert_eq!(inner.stops.load(SeqCst), 0);
}

#[tokio::test]
async fn stop_if_started_request_outlives_latched_start() {
    let inner = Arc::new(Barrier::default());
    let s = new(inner.clone());
    s.start(&ctx()).await.unwrap();
    inner.armed.store(true, SeqCst);
    let h = spawn_start(&s);
    inner.entered.cancelled().await;
    assert!(is_canceled(&s.stop_if_started(&cancelled_ctx()).await.unwrap_err()));
    assert_eq!(inner.stops.load(SeqCst), 0);
    inner.release.cancel();
    h.await.unwrap().unwrap();
    assert_eq!(inner.stops.load(SeqCst), 1);
    assert!(!s.is_started().await);
    s.start(&ctx()).await.unwrap();
    assert!(s.is_started().await);
    assert_eq!(inner.stops.load(SeqCst), 1);
}

#[tokio::test]
async fn try_start_reports_reaped_start() {
    let inner = Arc::new(Barrier::default());
    let s = new(inner.clone());
    s.start(&ctx()).await.unwrap();
    inner.armed.store(true, SeqCst);
    let s2 = s.clone();
    let h = tokio::spawn(async move { s2.try_start(&ctx()).await });
    inner.entered.cancelled().await;
    assert!(is_canceled(&s.stop_if_started(&cancelled_ctx()).await.unwrap_err()));
    inner.release.cancel();
    assert!(!h.await.unwrap().unwrap(), "reaped start must not report started");
    assert_eq!(inner.stops.load(SeqCst), 1);
    assert!(!s.is_started().await);
}

#[tokio::test]
async fn try_is_started_reports_reaped_start() {
    let inner = Blocking::released();
    let s = new(inner.clone());
    s.start(&ctx()).await.unwrap();
    s.publish_stop_request(&ctx());
    assert!(!s.try_is_started().await);
    assert_eq!(inner.stops.load(SeqCst), 1);
    assert!(!s.is_started().await);
}

#[tokio::test]
async fn try_state_reports_reaped_start() {
    let inner = Blocking::released();
    let s = new(inner.clone());
    s.start(&ctx()).await.unwrap();
    s.publish_stop_request(&ctx());
    assert_eq!(s.try_state().await, (false, false));
    assert_eq!(inner.stops.load(SeqCst), 1);
    assert!(!s.is_started().await);
}

#[tokio::test]
async fn concurrent_first_use_is_usable() {
    let s = new(Arc::new(Stub));
    let hs: Vec<_> = (0..4)
        .map(|_| {
            let s = s.clone();
            tokio::spawn(async move { s.is_started().await })
        })
        .collect();
    for h in hs {
        h.await.unwrap();
    }
    s.start(&ctx()).await.unwrap();
    assert!(s.is_started().await);
    assert!(s.try_start(&ctx()).await.unwrap());
    assert!(s.try_is_started().await);
    s.tools(&ctx()).await.unwrap();
    s.stop_if_started(&ctx()).await.unwrap();
    assert!(!s.is_started().await);
}

// ---- nested owners ----

#[tokio::test]
async fn nested_startable_recovers_unhealthy_tool() {
    let raw = Arc::new(Reporting::default());
    let inner = new(raw.clone());
    let outer = new(with_name(new(inner), "nested"));
    outer.start(&ctx()).await.unwrap();
    raw.started.store(false, SeqCst);
    assert!(outer.is_started().await, "latch remains set until recovery");
    assert!(!outer.try_is_healthy().await);
    outer.start(&ctx()).await.unwrap();
    assert_eq!(raw.start_calls.load(SeqCst), 1);
    assert_eq!(raw.restart_calls.load(SeqCst), 1);
    assert!(outer.try_is_healthy().await);
    raw.started.store(false, SeqCst);
    *raw.restart_err.lock().unwrap() = Some("restart failed");
    assert_eq!(msg_of(&outer.start(&ctx()).await.unwrap_err()), Some("restart failed"));
    *raw.restart_err.lock().unwrap() = None;
    outer.start(&ctx()).await.unwrap();
    assert_eq!(raw.restart_calls.load(SeqCst), 3);
    assert!(outer.try_is_healthy().await);
}

#[tokio::test]
async fn nested_startable_recovers_with_start_fallback() {
    let raw = Arc::new(StartOnly::default());
    let outer = new(new(raw.clone()));
    outer.start(&ctx()).await.unwrap();
    raw.started.store(false, SeqCst);
    outer.start(&ctx()).await.unwrap();
    assert_eq!(raw.start_calls.load(SeqCst), 2);
    assert!(outer.try_is_healthy().await);
}

#[tokio::test]
async fn nested_startable_retries_partial_start() {
    let p = Some(Spec::PartialOf(vec![Spec::Plain("unavailable")]));
    let raw = PartialFlappy::new(vec![p.clone(), p, None]);
    let outer = new(new(raw.clone()));
    assert!(is_partial_start(&outer.start(&ctx()).await.unwrap_err()));
    assert!(outer.is_started().await);
    assert!(!outer.try_is_healthy().await);
    assert_eq!(outer.tools(&ctx()).await.unwrap().len(), 1);
    assert!(!outer.should_report_recovery_failure().await);
    assert!(is_partial_start(&outer.start(&ctx()).await.unwrap_err()));
    assert_eq!(raw.starts.load(SeqCst), 2);
    assert!(!outer.should_report_recovery_failure().await);
    assert!(outer.is_started().await);
    outer.start(&ctx()).await.unwrap();
    assert_eq!(raw.starts.load(SeqCst), 3);
    assert!(outer.try_is_healthy().await);
}

// ---- backoff gate ----

/// Go `startErrToolSet` (+ reporter for `partialGateClearToolSet` /
/// `reporterRecoveryToolSet`, selected by `reporter`).
#[derive(Default)]
struct StartErr {
    err: Mutex<Option<Spec>>,
    starts: AtomicUsize,
    stable: AtomicBool,
}
impl StartErr {
    fn with(s: Spec) -> Arc<Self> {
        let t = Self::default();
        *t.err.lock().unwrap() = Some(s);
        Arc::new(t)
    }
    fn set(&self, s: Option<Spec>) {
        *self.err.lock().unwrap() = s;
    }
}
toolset!(StartErr, [dyn Startable]);
#[async_trait]
impl Startable for StartErr {
    async fn start(&self, _: &Context) -> Result<()> {
        self.starts.fetch_add(1, SeqCst);
        self.stable.store(false, SeqCst);
        if let Some(s) = self.err.lock().unwrap().clone() {
            return Err(make(&s));
        }
        self.stable.store(true, SeqCst);
        Ok(())
    }
    async fn stop(&self, _: &Context) -> Result<()> {
        self.stable.store(false, SeqCst);
        Ok(())
    }
}

/// `StartErr` plus a StartReporter (`partialGateClearToolSet`).
struct ReportingStartErr(Arc<StartErr>);
toolset!(ReportingStartErr, [dyn Startable, dyn StartReporter]);
#[async_trait]
impl Startable for ReportingStartErr {
    async fn start(&self, ctx: &Context) -> Result<()> {
        self.0.start(ctx).await
    }
    async fn stop(&self, ctx: &Context) -> Result<()> {
        self.0.stop(ctx).await
    }
}
#[async_trait]
impl StartReporter for ReportingStartErr {
    async fn is_started(&self) -> bool {
        self.0.stable.load(SeqCst)
    }
}

const BASE: Duration = START_BACKOFF_BASE;
const MS: Duration = Duration::from_millis(1);

fn retryable() -> Spec {
    Spec::Status(503, Duration::ZERO)
}
fn rate_limit() -> Spec {
    Spec::Status(429, Duration::ZERO)
}
fn non_retryable() -> Spec {
    Spec::Status(401, Duration::ZERO)
}

#[tokio::test(start_paused = true)]
async fn retryable_failure_backs_off() {
    let inner = StartErr::with(retryable());
    let s = throttled(inner.clone());
    assert!(s.try_start(&ctx()).await.is_err());
    assert_eq!(inner.starts.load(SeqCst), 1);
    assert!(s.try_start(&ctx()).await.is_err());
    assert_eq!(inner.starts.load(SeqCst), 1, "gate must not invoke Start within window");
    tokio::time::sleep(BASE + MS).await;
    assert!(s.try_start(&ctx()).await.is_err());
    assert_eq!(inner.starts.load(SeqCst), 2);
}

#[tokio::test(start_paused = true)]
async fn successful_start_clears_backoff() {
    let inner = StartErr::with(retryable());
    let s = throttled(inner.clone());
    let _ = s.try_start(&ctx()).await;
    tokio::time::sleep(BASE + MS).await;
    let _ = s.try_start(&ctx()).await;
    tokio::time::sleep(2 * BASE + MS).await;
    inner.set(None);
    assert!(s.try_start(&ctx()).await.unwrap());
    assert!(s.is_started().await);
    s.stop(&ctx()).await.unwrap();
    inner.set(Some(retryable()));
    let before = inner.starts.load(SeqCst);
    let _ = s.try_start(&ctx()).await;
    assert!(s.try_start(&ctx()).await.is_err());
    assert_eq!(inner.starts.load(SeqCst), before + 1);
}

#[tokio::test]
async fn no_backoff_for_non_retryable_failures() {
    let inner = StartErr::with(non_retryable());
    let s = throttled(inner.clone());
    for i in 1..=3 {
        assert!(s.try_start(&ctx()).await.is_err());
        assert_eq!(inner.starts.load(SeqCst), i);
    }
}

#[tokio::test]
async fn no_backoff_on_context_cancellation() {
    let inner = StartErr::with(Spec::Canceled);
    let s = throttled(inner.clone());
    let _ = s.try_start(&ctx()).await;
    let _ = s.try_start(&ctx()).await;
    assert_eq!(inner.starts.load(SeqCst), 2);
}

#[tokio::test(start_paused = true)]
async fn rate_limit_backs_off() {
    let inner = StartErr::with(rate_limit());
    let s = throttled(inner.clone());
    assert!(s.try_start(&ctx()).await.is_err());
    assert!(s.try_start(&ctx()).await.is_err());
    assert_eq!(inner.starts.load(SeqCst), 1);
}

#[tokio::test(start_paused = true)]
async fn stop_clears_backoff() {
    let inner = StartErr::with(retryable());
    let s = throttled(inner.clone());
    let _ = s.try_start(&ctx()).await;
    let _ = s.try_start(&ctx()).await;
    assert_eq!(inner.starts.load(SeqCst), 1);
    s.stop(&ctx()).await.unwrap();
    let _ = s.try_start(&ctx()).await;
    assert_eq!(inner.starts.load(SeqCst), 2);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn backoff_no_double_start_within_window() {
    let inner = StartErr::with(retryable());
    let s = throttled(inner.clone());
    let hs: Vec<_> = (0..20)
        .map(|_| {
            let s = s.clone();
            tokio::spawn(async move {
                let _ = s.try_start(&ctx()).await;
            })
        })
        .collect();
    for h in hs {
        h.await.unwrap();
    }
    assert_eq!(inner.starts.load(SeqCst), 1);
}

type Clock = Arc<Mutex<Instant>>;

fn clocked(inner: Arc<dyn ToolSet>, identity: bool) -> (Arc<StartableToolSet>, Clock) {
    let now: Clock = Arc::new(Mutex::new(Instant::now()));
    let c = now.clone();
    let mut opts = StartableOpts::default().with_start_retry_clock(move || *c.lock().unwrap());
    if identity {
        opts = opts.with_start_retry_jitter(|d| d);
    }
    (StartableToolSet::new(inner, opts), now)
}

#[tokio::test]
async fn backoff_at_boundary() {
    let inner = StartErr::with(retryable());
    let (s, now) = clocked(inner.clone(), true);
    let base = *now.lock().unwrap();
    assert!(s.try_start(&ctx()).await.is_err());
    *now.lock().unwrap() = base + BASE - Duration::from_nanos(1);
    assert!(s.try_start(&ctx()).await.is_err());
    assert_eq!(inner.starts.load(SeqCst), 1, "1ns before expiry is gated");
    *now.lock().unwrap() = base + BASE;
    assert!(s.try_start(&ctx()).await.is_err());
    assert_eq!(inner.starts.load(SeqCst), 2, "at expiry the gate opens");
}

#[test]
fn start_backoff_bounded_and_jittered() {
    for attempt in [1u32, 2, 3, 4, 5, 6, 7, 8, 100, 1000] {
        let mut nominal = BASE;
        for _ in 1..attempt {
            nominal *= 2;
            if nominal >= START_BACKOFF_MAX {
                nominal = START_BACKOFF_MAX;
                break;
            }
        }
        for _ in 0..20 {
            let d = compute_start_backoff(attempt, None);
            assert!(d >= nominal && d <= nominal + nominal / 5, "attempt {attempt}: {d:?}");
            assert!(d <= START_BACKOFF_MAX + START_BACKOFF_MAX / 5);
        }
    }
    let id = |d: Duration| d;
    assert_eq!(compute_start_backoff(1, Some(&id)), BASE);
    assert_eq!(compute_start_backoff(100, Some(&id)), START_BACKOFF_MAX);
    assert_eq!(compute_start_backoff(0, Some(&id)), BASE, "attempt 0 is treated as 1");
}

#[test]
fn start_backoff_exponential_growth() {
    let id = |d: Duration| d;
    let mut prev = Duration::ZERO;
    for attempt in 1..=8 {
        let d = compute_start_backoff(attempt, Some(&id));
        assert!(d >= prev && d <= START_BACKOFF_MAX);
        if prev > Duration::ZERO && prev < START_BACKOFF_MAX {
            assert!(d == prev * 2 || d == START_BACKOFF_MAX);
        }
        prev = d;
    }
}

#[tokio::test]
async fn backoff_dormant_for_plain_errors() {
    let rows = [
        "boom",
        "upstream: 503 Service Unavailable",
        "Post \"http://localhost:503/mcp\": connection refused",
        "chunk 429 of 812 failed",
    ];
    for m in rows {
        let inner = StartErr::with(Spec::Plain(m));
        let s = throttled(inner.clone());
        for i in 1..=3 {
            assert!(s.try_start(&ctx()).await.is_err());
            assert_eq!(inner.starts.load(SeqCst), i, "{m}");
        }
    }
}

#[tokio::test(start_paused = true)]
async fn non_retryable_partial_start_clears_backoff_gate() {
    let raw = StartErr::with(retryable());
    let s = throttled(Arc::new(ReportingStartErr(raw.clone())));
    let _ = s.try_start(&ctx()).await;
    assert_eq!(raw.starts.load(SeqCst), 1);
    tokio::time::sleep(BASE + MS).await;
    raw.set(partial("inner-b broken"));
    assert!(is_partial_start(&s.try_start(&ctx()).await.unwrap_err()));
    assert_eq!(raw.starts.load(SeqCst), 2);
    assert!(s.is_started().await);
    raw.set(Some(non_retryable()));
    let _ = s.try_start(&ctx()).await;
    assert_eq!(raw.starts.load(SeqCst), 3);
}

#[tokio::test(start_paused = true)]
async fn retryable_partial_start_arms_backoff_gate() {
    let raw = StartErr::with(Spec::PartialOf(vec![rate_limit()]));
    let s = throttled(Arc::new(ReportingStartErr(raw.clone())));
    assert!(is_partial_start(&s.try_start(&ctx()).await.unwrap_err()));
    assert_eq!(raw.starts.load(SeqCst), 1);
    assert!(s.is_started().await);
    assert!(
        is_partial_start(&s.try_start(&ctx()).await.unwrap_err()),
        "gate must still report the retained partial error"
    );
    assert_eq!(raw.starts.load(SeqCst), 1);
    assert!(s.is_started().await);
    tokio::time::sleep(BASE + MS).await;
    assert!(is_partial_start(&s.try_start(&ctx()).await.unwrap_err()));
    assert_eq!(raw.starts.load(SeqCst), 2);
}

#[tokio::test(start_paused = true)]
async fn mixed_auth_partial_start_arms_backoff_gate() {
    let raw = StartErr::with(Spec::PartialOf(vec![Spec::Auth, rate_limit()]));
    let s = throttled(Arc::new(ReportingStartErr(raw.clone())));
    let e = s.try_start(&ctx()).await.unwrap_err();
    assert!(is_partial_start(&e));
    assert!(!is_authorization_required(&e));
    assert!(s.try_start(&ctx()).await.is_err());
    assert_eq!(raw.starts.load(SeqCst), 1);
}

#[tokio::test]
async fn does_not_adopt_external_recovery() {
    let raw = StartErr::with(retryable());
    let s = throttled(Arc::new(ReportingStartErr(raw.clone())));
    assert!(!matches!(s.try_start(&ctx()).await, Ok(true)));
    raw.set(None);
    raw.stable.store(true, SeqCst);
    assert!(s.try_start(&ctx()).await.is_err(), "active retry gate stays authoritative");
    assert!(!s.is_started().await);
    assert_eq!(raw.starts.load(SeqCst), 1);
}

#[tokio::test]
async fn blocking_start_skips_gate() {
    let inner = StartErr::with(retryable());
    let (s, _now) = clocked(inner.clone(), true);
    assert!(s.try_start(&ctx()).await.is_err());
    assert!(s.start(&ctx()).await.is_err());
    assert_eq!(inner.starts.load(SeqCst), 2, "blocking Start bypasses the gate");
    assert!(s.try_start(&ctx()).await.is_err());
    assert_eq!(inner.starts.load(SeqCst), 2);
}

#[tokio::test]
async fn retry_after_honoured() {
    let hint = Duration::from_secs(60);
    let inner = StartErr::with(Spec::Status(429, hint));
    let (s, now) = clocked(inner.clone(), true);
    let base = *now.lock().unwrap();
    let _ = s.try_start(&ctx()).await;
    *now.lock().unwrap() = base + hint - Duration::from_secs(1);
    let _ = s.try_start(&ctx()).await;
    assert_eq!(inner.starts.load(SeqCst), 1);
    *now.lock().unwrap() = base + hint + MS;
    let _ = s.try_start(&ctx()).await;
    assert_eq!(inner.starts.load(SeqCst), 2);
}

#[tokio::test]
async fn retry_after_jittered() {
    let hint = Duration::from_secs(30);
    let midpoint = hint + hint / 10;
    let mut open = 0;
    for _ in 0..60 {
        let inner = StartErr::with(Spec::Status(429, hint));
        let (s, now) = clocked(inner.clone(), false);
        let base = *now.lock().unwrap();
        let _ = s.try_start(&ctx()).await;
        *now.lock().unwrap() = base + midpoint;
        let _ = s.try_start(&ctx()).await;
        if inner.starts.load(SeqCst) > 1 {
            open += 1;
        }
    }
    assert!(open > 5 && open < 55, "{open}/60 open");
}

#[tokio::test]
async fn retry_after_below_computed() {
    let inner = StartErr::with(Spec::Status(429, Duration::from_secs(5)));
    let (s, now) = clocked(inner.clone(), true);
    let base = *now.lock().unwrap();
    let _ = s.try_start(&ctx()).await;
    *now.lock().unwrap() = base + Duration::from_secs(6);
    let _ = s.try_start(&ctx()).await;
    assert_eq!(inner.starts.load(SeqCst), 1);
    *now.lock().unwrap() = base + BASE + MS;
    let _ = s.try_start(&ctx()).await;
    assert_eq!(inner.starts.load(SeqCst), 2);
}

#[tokio::test]
async fn retry_after_cap_at_max() {
    let inner = StartErr::with(Spec::Status(429, Duration::from_secs(24 * 3600)));
    let (s, now) = clocked(inner.clone(), true);
    let base = *now.lock().unwrap();
    let _ = s.try_start(&ctx()).await;
    *now.lock().unwrap() = base + START_BACKOFF_MAX - Duration::from_secs(1);
    let _ = s.try_start(&ctx()).await;
    assert_eq!(inner.starts.load(SeqCst), 1);
    *now.lock().unwrap() = base + START_BACKOFF_MAX + MS;
    let _ = s.try_start(&ctx()).await;
    assert_eq!(inner.starts.load(SeqCst), 2);
}

#[tokio::test]
async fn start_backoff_not_retryable_rows() {
    let rows = [
        ("server unavailable", Spec::Wrap(Sentinel::ServerUnavailable)),
        ("transport", Spec::Wrap(Sentinel::Transport)),
        ("auth required", Spec::Wrap(Sentinel::AuthRequired)),
        ("4xx status", Spec::Status(400, Duration::ZERO)),
        ("one-off crash", Spec::Wrap(Sentinel::ServerCrashed)),
    ];
    for (name, spec) in rows {
        let inner = StartErr::with(spec);
        let s = throttled(inner.clone());
        for _ in 0..3 {
            assert!(s.try_start(&ctx()).await.is_err());
        }
        assert_eq!(inner.starts.load(SeqCst), 3, "{name}");
    }
}

#[tokio::test(start_paused = true)]
async fn start_backoff_retryable_crash_looping() {
    let inner = StartErr::with(Spec::CrashLoop);
    let s = throttled(inner.clone());
    assert!(s.try_start(&ctx()).await.is_err());
    assert!(s.try_start(&ctx()).await.is_err());
    assert_eq!(inner.starts.load(SeqCst), 1);
    tokio::time::sleep(BASE + MS).await;
    assert!(s.try_start(&ctx()).await.is_err());
    assert_eq!(inner.starts.load(SeqCst), 2);
}

#[tokio::test(start_paused = true)]
async fn regression_http408_engages_gate_and_core_status_variant() {
    for spec in [Spec::Status(408, Duration::ZERO)] {
        let inner = StartErr::with(spec);
        let s = throttled(inner.clone());
        let _ = s.try_start(&ctx()).await;
        let _ = s.try_start(&ctx()).await;
        assert_eq!(inner.starts.load(SeqCst), 1);
    }
    // core::Error::Status (provider errors) arms the gate as well.
    let e = Error::Status {
        status: 503,
        retry_after: None,
        message: "x".into(),
    };
    assert!(super::start_backoff_retryable(&e));
}

#[tokio::test]
async fn regression_already_started_not_restarted() {
    let inner = StartErr::with(retryable());
    inner.set(None);
    let s = throttled(inner.clone());
    assert!(s.try_start(&ctx()).await.unwrap());
    for _ in 0..3 {
        assert!(s.try_start(&ctx()).await.unwrap());
    }
    assert_eq!(inner.starts.load(SeqCst), 1);
}

// ---- runnable ----

type RunFn = Arc<dyn Fn(Context) -> futures::future::BoxFuture<'static, ()> + Send + Sync>;

struct RunnableTs {
    run: RunFn,
    restarts: AtomicUsize,
    restartable: bool,
}
fn runnable(f: impl Fn(Context) -> futures::future::BoxFuture<'static, ()> + Send + Sync + 'static) -> Arc<RunnableTs> {
    Arc::new(RunnableTs {
        run: Arc::new(f),
        restarts: AtomicUsize::new(0),
        restartable: false,
    })
}
#[async_trait]
impl ToolSet for RunnableTs {
    async fn tools(&self, _: &Context) -> Result<Vec<Tool>> {
        Ok(vec![])
    }
    fn provide(self: Arc<Self>, cap: TypeId) -> Option<Box<dyn Any + Send + Sync>> {
        if self.restartable {
            crate::provide_caps!(self, cap, dyn Runnable, dyn Restartable, Self)
        } else {
            crate::provide_caps!(self, cap, dyn Runnable, Self)
        }
    }
}
#[async_trait]
impl Runnable for RunnableTs {
    async fn run(&self, ctx: Context) {
        (self.run)(ctx).await
    }
}
#[async_trait]
impl Restartable for RunnableTs {
    async fn restart(&self, _: &Context) -> Result<()> {
        self.restarts.fetch_add(1, SeqCst);
        Err(make(&Spec::Plain("restart failed")))
    }
}

#[derive(Clone)]
struct Key(&'static str);

#[tokio::test]
async fn runnable_detached_startup() {
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel::<Context>();
    let finished = CancellationToken::new();
    let f = finished.clone();
    let s = new(with_name(
        runnable(move |c| {
            let (tx, f) = (tx.clone(), f.clone());
            Box::pin(async move {
                tx.send(c.clone()).unwrap();
                c.cancelled().await;
                f.cancel();
            })
        }),
        "worker",
    ));
    let call_ctx = Context::background().with_value(Key("value")).child();
    assert!(s.try_start_with_timeout(&call_ctx, Duration::from_secs(1)).await.unwrap());
    let run_ctx = rx.recv().await.unwrap();
    call_ctx.cancel.cancel();
    tokio::task::yield_now().await;
    assert!(!run_ctx.is_cancelled(), "worker outlives the startup context");
    assert_eq!(run_ctx.value::<Key>().unwrap().0, "value");
    s.stop(&call_ctx).await.unwrap();
    finished.cancelled().await;
    assert!(run_ctx.is_cancelled());
    assert!(!s.is_started().await);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn runnable_concurrent_lifecycle() {
    let runs = Arc::new(AtomicUsize::new(0));
    let active = Arc::new(AtomicUsize::new(0));
    let overlap = Arc::new(AtomicBool::new(false));
    let (r, a, o) = (runs.clone(), active.clone(), overlap.clone());
    let inner = runnable(move |c| {
        let (r, a, o) = (r.clone(), a.clone(), o.clone());
        Box::pin(async move {
            if a.fetch_add(1, SeqCst) != 0 {
                o.store(true, SeqCst);
            }
            r.fetch_add(1, SeqCst);
            c.cancelled().await;
            a.fetch_sub(1, SeqCst);
        })
    });
    let s = new(with_name(new(inner), "worker"));
    for _ in 0..3 {
        let hs: Vec<_> = (0..20)
            .map(|_| {
                let s = s.clone();
                tokio::spawn(async move { s.start(&ctx()).await.unwrap() })
            })
            .collect();
        for h in hs {
            h.await.unwrap();
        }
        while active.load(SeqCst) == 0 {
            tokio::task::yield_now().await;
        }
        assert_eq!(active.load(SeqCst), 1);
        let hs: Vec<_> = (0..20)
            .map(|_| {
                let s = s.clone();
                tokio::spawn(async move { s.stop(&ctx()).await.unwrap() })
            })
            .collect();
        for h in hs {
            h.await.unwrap();
        }
        assert_eq!(active.load(SeqCst), 0);
    }
    assert_eq!(runs.load(SeqCst), 3);
    assert!(!overlap.load(SeqCst));
}

#[tokio::test]
async fn runnable_completion_updates_state() {
    let runs = Arc::new(AtomicUsize::new(0));
    let release = CancellationToken::new();
    let (r, rel) = (runs.clone(), release.clone());
    let s = new(runnable(move |_| {
        let (r, rel) = (r.clone(), rel.clone());
        Box::pin(async move {
            r.fetch_add(1, SeqCst);
            rel.cancelled().await;
        })
    }));
    s.stop_if_started(&ctx()).await.unwrap();
    assert_eq!(runs.load(SeqCst), 0);
    s.start(&ctx()).await.unwrap();
    assert!(s.is_started().await);
    release.cancel();
    tokio::time::sleep(Duration::from_millis(20)).await;
    assert!(!s.is_started().await);
    assert!(!s.try_is_started().await);
    assert!(!s.try_is_healthy().await);
    assert!(!s.try_is_available().await);
    assert_eq!(s.try_state().await, (false, false));
    s.start(&ctx()).await.unwrap();
    tokio::time::sleep(Duration::from_millis(20)).await;
    assert_eq!(runs.load(SeqCst), 2);
    s.stop_if_started(&ctx()).await.unwrap();
    s.stop_if_started(&ctx()).await.unwrap();
}

/// Go `bothLifecycleToolSet`: Startable wins over Runnable.
#[derive(Default)]
struct Both {
    starts: AtomicUsize,
    stops: AtomicUsize,
}
toolset!(Both, [dyn Startable, dyn Runnable]);
#[async_trait]
impl Startable for Both {
    async fn start(&self, _: &Context) -> Result<()> {
        self.starts.fetch_add(1, SeqCst);
        Ok(())
    }
    async fn stop(&self, _: &Context) -> Result<()> {
        self.stops.fetch_add(1, SeqCst);
        Ok(())
    }
}
#[async_trait]
impl Runnable for Both {
    async fn run(&self, _: Context) {
        panic!("Run must not bypass Startable");
    }
}

#[tokio::test]
async fn runnable_preserves_startable_ownership() {
    let inner = Arc::new(Both::default());
    let s = new(with_name(inner.clone(), "worker"));
    s.start(&ctx()).await.unwrap();
    s.start(&ctx()).await.unwrap();
    s.stop(&ctx()).await.unwrap();
    assert_eq!(inner.starts.load(SeqCst), 1);
    assert_eq!(inner.stops.load(SeqCst), 1);
}

#[tokio::test]
async fn runnable_pending_stop_handoff() {
    let started = CancellationToken::new();
    let finished = CancellationToken::new();
    let (st, fi) = (started.clone(), finished.clone());
    let s = new(runnable(move |c| {
        let (st, fi) = (st.clone(), fi.clone());
        Box::pin(async move {
            st.cancel();
            c.cancelled().await;
            fi.cancel();
        })
    }));
    s.start(&ctx()).await.unwrap();
    started.cancelled().await;
    s.publish_stop_request(&ctx());
    assert!(!s.try_is_started().await);
    finished.cancelled().await;
    s.stop_if_started(&ctx()).await.unwrap();
}

#[tokio::test]
async fn runnable_rejects_unowned_restart() {
    for pending in [false, true] {
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel::<Context>();
        let inner = Arc::new(RunnableTs {
            run: Arc::new(move |c: Context| {
                let tx = tx.clone();
                Box::pin(async move {
                    tx.send(c.clone()).unwrap();
                    c.cancelled().await;
                })
            }),
            restarts: AtomicUsize::new(0),
            restartable: true,
        });
        let s = new(inner.clone());
        s.start(&ctx()).await.unwrap();
        let run_ctx = rx.recv().await.unwrap();
        assert!(!s.can_restart());
        let e = s.restart_if_supported(&ctx()).await.unwrap_err();
        assert!(e.to_string().contains("does not support restart"));
        assert_eq!(inner.restarts.load(SeqCst), 0);
        assert!(s.is_started().await, "rejected restart must not lose the worker");
        if pending {
            s.publish_stop_request(&ctx());
            assert!(!s.try_is_started().await);
        } else {
            s.stop_if_started(&ctx()).await.unwrap();
        }
        assert!(run_ctx.is_cancelled());
        s.start(&ctx()).await.unwrap();
        let run_ctx = rx.recv().await.unwrap();
        assert!(!run_ctx.is_cancelled());
        s.stop(&ctx()).await.unwrap();
    }
}

#[tokio::test]
async fn runnable_nested_restart_ownership() {
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel::<Context>();
    let release = CancellationToken::new();
    let runs = Arc::new(AtomicUsize::new(0));
    let (rel, r) = (release.clone(), runs.clone());
    let inner = Arc::new(RunnableTs {
        run: Arc::new(move |c: Context| {
            let (tx, rel, r) = (tx.clone(), rel.clone(), r.clone());
            Box::pin(async move {
                let generation = r.fetch_add(1, SeqCst) + 1;
                tx.send(c.clone()).unwrap();
                if generation == 1 {
                    tokio::select! { _ = rel.cancelled() => {}, _ = c.cancelled() => {} }
                    return;
                }
                c.cancelled().await;
            })
        }),
        restarts: AtomicUsize::new(0),
        restartable: true,
    });
    let owner = new(inner.clone());
    let middle = new(with_name(owner.clone(), "worker"));
    let outer = new(middle.clone());
    outer.start(&ctx()).await.unwrap();
    let first = rx.recv().await.unwrap();
    assert!(!owner.can_restart());
    assert!(!outer.can_restart());
    assert!(outer
        .restart_if_supported(&ctx())
        .await
        .unwrap_err()
        .to_string()
        .contains("does not support restart"));
    assert!(outer.is_started().await);
    assert_eq!(inner.restarts.load(SeqCst), 0);
    release.cancel();
    tokio::time::sleep(Duration::from_millis(20)).await;
    assert!(first.is_cancelled());
    assert!(!middle.is_started().await);
    assert!(!outer.is_started().await);
    assert!(!outer.try_is_healthy().await);
    outer.start(&ctx()).await.unwrap();
    let second = rx.recv().await.unwrap();
    assert!(owner.is_started().await);
    assert!(outer.is_started().await);
    assert_eq!(runs.load(SeqCst), 2);
    outer.stop_if_started(&ctx()).await.unwrap();
    assert!(second.is_cancelled());
}

/// Go `blockingRestartToolSet`.
#[derive(Default)]
struct BlockingRestart {
    entered: CancellationToken,
    release: CancellationToken,
    calls: AtomicUsize,
}
toolset!(BlockingRestart, [dyn Startable, dyn Restartable]);
#[async_trait]
impl Startable for BlockingRestart {
    async fn start(&self, _: &Context) -> Result<()> {
        Ok(())
    }
    async fn stop(&self, _: &Context) -> Result<()> {
        Ok(())
    }
}
#[async_trait]
impl Restartable for BlockingRestart {
    async fn restart(&self, _: &Context) -> Result<()> {
        self.calls.fetch_add(1, SeqCst);
        self.entered.cancel();
        self.release.cancelled().await;
        Ok(())
    }
}

#[tokio::test]
async fn nested_lifecycle_busy_is_not_loss() {
    let inner = Arc::new(BlockingRestart::default());
    let owner = new(inner.clone());
    let middle = new(owner.clone());
    let outer = new(middle.clone());
    outer.start(&ctx()).await.unwrap();
    let o = owner.clone();
    let restarted = tokio::spawn(async move { o.restart_if_supported(&ctx()).await });
    inner.entered.cancelled().await;
    let started = spawn_start(&outer);
    tokio::time::sleep(Duration::from_millis(20)).await;
    assert!(!middle.try_is_healthy().await, "nonblocking probes must not wait for the inner lock");
    inner.release.cancel();
    restarted.await.unwrap().unwrap();
    started.await.unwrap().unwrap();
    assert_eq!(inner.calls.load(SeqCst), 1, "ordinary Start must not queue a redundant restart");
    outer.stop_if_started(&ctx()).await.unwrap();
}

// ---- stop_result_test.go ----

/// Go `stopResultToolset`.
#[derive(Default)]
struct StopResult {
    gate: Mutex<Option<(CancellationToken, CancellationToken)>>,
    fail: AtomicBool,
    stops: AtomicUsize,
}
toolset!(StopResult, [dyn Startable, dyn Restartable]);
#[async_trait]
impl Startable for StopResult {
    async fn start(&self, _: &Context) -> Result<()> {
        let gate = self.gate.lock().unwrap().clone();
        if let Some((entered, release)) = gate {
            entered.cancel();
            release.cancelled().await;
        }
        Ok(())
    }
    async fn stop(&self, _: &Context) -> Result<()> {
        self.stops.fetch_add(1, SeqCst);
        if self.fail.load(SeqCst) {
            return Err(make(&Spec::Plain("stop failed")));
        }
        Ok(())
    }
}
#[async_trait]
impl Restartable for StopResult {
    async fn restart(&self, _: &Context) -> Result<()> {
        Ok(())
    }
}

#[tokio::test]
async fn stop_if_started_retains_handoff_failure() {
    let (entered, release) = (CancellationToken::new(), CancellationToken::new());
    let inner = Arc::new(StopResult::default());
    *inner.gate.lock().unwrap() = Some((entered.clone(), release.clone()));
    inner.fail.store(true, SeqCst);
    let s = new(inner.clone());
    let started = spawn_start(&s);
    entered.cancelled().await;
    let s2 = s.clone();
    let stopped = tokio::spawn(async move { s2.stop_if_started(&ctx()).await });
    tokio::time::sleep(Duration::from_millis(20)).await;
    release.cancel();
    started.await.unwrap().unwrap();
    assert_eq!(msg_of(&stopped.await.unwrap().unwrap_err()), Some("stop failed"));
    assert_eq!(msg_of(&s.stop_if_started(&ctx()).await.unwrap_err()), Some("stop failed"));
    assert_eq!(inner.stops.load(SeqCst), 1);

    *inner.gate.lock().unwrap() = None;
    inner.fail.store(false, SeqCst);
    s.start(&ctx()).await.unwrap();
    assert!(s.st().stop_err.is_none());
    s.stop_if_started(&ctx()).await.unwrap();
    assert_eq!(inner.stops.load(SeqCst), 2);
}

#[tokio::test]
async fn successful_restart_clears_stop_failure() {
    let inner = Arc::new(StopResult::default());
    inner.fail.store(true, SeqCst);
    let s = new(inner);
    s.start(&ctx()).await.unwrap();
    assert_eq!(msg_of(&s.stop(&ctx()).await.unwrap_err()), Some("stop failed"));
    assert!(s.st().stop_err.is_some());
    s.restart_if_supported(&ctx()).await.unwrap();
    assert!(s.st().stop_err.is_none());
}
#[tokio::test]
async fn disposed_toolset_rejects_start_and_listing() {
    let s = new(Flappy::new(vec![]));
    s.dispose(&ctx()).await.unwrap();
    assert!(s.start(&ctx()).await.unwrap_err().to_string().contains("disposed"));
    assert!(s.tools(&ctx()).await.unwrap_err().to_string().contains("disposed"));
    assert!(s.restart_if_supported(&ctx()).await.unwrap_err().to_string().contains("disposed"));
}

#[test]
#[should_panic(expected = "Unlock of an unlocked lifecycleMutex")]
fn unlock_of_unlocked_mutex_panics() {
    LifecycleMutex::new().release();
}
