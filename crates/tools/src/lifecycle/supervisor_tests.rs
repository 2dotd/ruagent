//! Port of `supervisor_test.go`, `supervisor_resume_test.go`,
//! `stop_blocked_test.go`. Go `synctest` bubbles map to tokio's paused clock
//! would map to tokio's paused clock, but `test-util` isn't enabled for this
//! crate, so tests run on real time with millisecond budgets and
//! `synctest.Wait()` maps to [`settle`] (a short real sleep).

use std::sync::atomic::{AtomicBool, AtomicI32, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use ruagent_core::Context;
use tokio::sync::{mpsc, Notify};
use tokio_util::sync::CancellationToken;

use super::*;

// ---------- fakes ----------

struct FakeSession {
    closed: AtomicBool,
    closed_tok: CancellationToken,
    wait_done: AtomicBool,
    waiting: CancellationToken,
    fail_tx: mpsc::Sender<Option<Error>>,
    fail_rx: tokio::sync::Mutex<mpsc::Receiver<Option<Error>>>,
}

impl FakeSession {
    fn new() -> Arc<Self> {
        let (fail_tx, fail_rx) = mpsc::channel(1);
        Arc::new(Self {
            closed: AtomicBool::new(false),
            closed_tok: CancellationToken::new(),
            wait_done: AtomicBool::new(false),
            waiting: CancellationToken::new(),
            fail_tx,
            fail_rx: tokio::sync::Mutex::new(fail_rx),
        })
    }

    fn fail(&self, err: Option<Error>) {
        let _ = self.fail_tx.try_send(err);
    }

    async fn wait_parked(&self) {
        tokio::time::timeout(Duration::from_secs(1), self.waiting.cancelled())
            .await
            .expect("watcher did not enter wait()");
    }

    async fn wait_closed(&self) {
        tokio::time::timeout(Duration::from_secs(1), self.closed_tok.cancelled())
            .await
            .expect("session was not closed");
    }
}

#[async_trait]
impl Session for FakeSession {
    async fn wait(&self) -> Option<Error> {
        self.waiting.cancel();
        let err = self.fail_rx.lock().await.recv().await.flatten();
        self.wait_done.store(true, Ordering::SeqCst);
        err
    }

    async fn close(&self, _ctx: &Context) -> Result<()> {
        if !self.closed.swap(true, Ordering::SeqCst) {
            self.closed_tok.cancel();
            // Closed sessions return None from wait by convention.
            let _ = self.fail_tx.try_send(None);
        }
        Ok(())
    }
}

enum Step {
    Err(Error),
    Session(Arc<FakeSession>),
}

struct ScriptedConnector {
    scripts: Mutex<std::collections::VecDeque<Step>>,
    calls: AtomicI32,
}

impl ScriptedConnector {
    fn new(steps: Vec<Step>) -> Arc<Self> {
        Arc::new(Self {
            scripts: Mutex::new(steps.into()),
            calls: AtomicI32::new(0),
        })
    }
    fn calls(&self) -> i32 {
        self.calls.load(Ordering::SeqCst)
    }
}

#[async_trait]
impl Connector for ScriptedConnector {
    async fn connect(&self, _ctx: Context) -> Result<Arc<dyn Session>> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        match self.scripts.lock().unwrap().pop_front() {
            None => Err(Error::msg("scripted connector exhausted")),
            Some(Step::Err(e)) => Err(e),
            Some(Step::Session(s)) => Ok(s),
        }
    }
}

/// Blocks in connect until `release`, honouring ctx cancellation.
struct BlockingConnector {
    release: CancellationToken,
    session: Arc<FakeSession>,
    calls: AtomicI32,
}

impl BlockingConnector {
    fn new(session: Arc<FakeSession>) -> Arc<Self> {
        Arc::new(Self {
            release: CancellationToken::new(),
            session,
            calls: AtomicI32::new(0),
        })
    }
}

#[async_trait]
impl Connector for BlockingConnector {
    async fn connect(&self, ctx: Context) -> Result<Arc<dyn Session>> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        tokio::select! {
            _ = self.release.cancelled() => {}
            _ = ctx.cancelled() => return Err(Error::canceled()),
        }
        Ok(self.session.clone())
    }
}

fn fast_backoff() -> Backoff {
    Backoff {
        initial: Duration::from_millis(1),
        max: Duration::from_millis(2),
        multiplier: 2.0,
        jitter: 0.0,
    }
}

fn policy() -> Policy {
    Policy {
        backoff: fast_backoff(),
        ..Default::default()
    }
}

fn bg() -> Context {
    Context::background()
}

fn crash_err(msg: &str) -> Error {
    Error::wrap(Sentinel::ServerCrashed, Error::msg(msg))
}

/// Signal channel fed from a callback (Go's buffered `chan struct{}`).
fn signal() -> (
    mpsc::UnboundedSender<Option<Error>>,
    mpsc::UnboundedReceiver<Option<Error>>,
) {
    mpsc::unbounded_channel()
}

async fn recv2s<T>(rx: &mut mpsc::UnboundedReceiver<T>, what: &str) -> T {
    tokio::time::timeout(Duration::from_secs(2), rx.recv())
        .await
        .unwrap_or_else(|_| panic!("{what}"))
        .unwrap()
}

/// `synctest.Wait()`: under a paused clock, sleeping lets every other task run
/// until the runtime is idle.
async fn settle() {
    tokio::time::sleep(Duration::from_millis(50)).await;
}

async fn wait_for_state(s: &Arc<Supervisor>, want: State) {
    for _ in 0..400 {
        if s.state().state == want {
            return;
        }
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    panic!("supervisor state={} want={want}", s.state().state);
}

fn as_conn<C: Connector + 'static>(c: &Arc<C>) -> Arc<dyn Connector> {
    c.clone()
}

// ---------- supervisor_test.go ----------

#[tokio::test]
async fn start_failure_propagates() {
    let want = Error::msg("boom");
    let c = ScriptedConnector::new(vec![Step::Err(want.clone())]);
    let s = Supervisor::new("test", as_conn(&c), Policy::default());
    let err = s.start(&bg()).await.unwrap_err();
    assert!(err.is_same(&want));
    assert_eq!(s.state().state, State::STOPPED);
}

#[tokio::test]
async fn start_succeeds_and_readies() {
    let c = ScriptedConnector::new(vec![Step::Session(FakeSession::new())]);
    let s = Supervisor::new("test", as_conn(&c), Policy::default());
    s.start(&bg()).await.unwrap();
    assert_eq!(s.state().state, State::READY);
    assert!(s.is_ready());
    s.stop(&bg()).await.unwrap();
    assert_eq!(s.state().state, State::STOPPED);
}

#[tokio::test(start_paused = true)]
async fn start_times_out_on_slow_connect() {
    let c = BlockingConnector::new(FakeSession::new());
    let s = Supervisor::new(
        "test",
        as_conn(&c),
        Policy {
            startup_timeout: Duration::from_millis(20),
            ..Default::default()
        },
    );
    let err = s.start(&bg()).await.unwrap_err();
    assert!(err.is(Sentinel::InitTimeout));
    assert_eq!(s.state().state, State::STOPPED);
    assert_eq!(
        c.calls.load(Ordering::SeqCst),
        1,
        "only one connect launched"
    );
}

#[tokio::test(start_paused = true)]
async fn start_adopts_late_connect() {
    let c = BlockingConnector::new(FakeSession::new());
    let s = Supervisor::new(
        "test",
        as_conn(&c),
        Policy {
            startup_timeout: Duration::from_millis(20),
            ..Default::default()
        },
    );
    assert!(s.start(&bg()).await.unwrap_err().is(Sentinel::InitTimeout));
    c.release.cancel();
    settle().await;
    s.start(&bg()).await.unwrap();
    assert_eq!(s.state().state, State::READY);
    assert_eq!(c.calls.load(Ordering::SeqCst), 1);
    s.stop(&bg()).await.unwrap();
}

#[tokio::test(start_paused = true)]
async fn start_adopts_late_connect_after_first_ctx_cancelled() {
    let c = BlockingConnector::new(FakeSession::new());
    let s = Supervisor::new(
        "test",
        as_conn(&c),
        Policy {
            startup_timeout: Duration::from_millis(20),
            ..Default::default()
        },
    );
    let ctx = bg().child();
    assert!(s.start(&ctx).await.unwrap_err().is(Sentinel::InitTimeout));
    // Must not poison the detached in-flight connect.
    ctx.cancel.cancel();
    c.release.cancel();
    settle().await;
    s.start(&bg()).await.unwrap();
    assert_eq!(s.state().state, State::READY);
    assert_eq!(c.calls.load(Ordering::SeqCst), 1);
    s.stop(&bg()).await.unwrap();
}

#[tokio::test(start_paused = true)]
async fn stop_reaps_late_connect() {
    let sess = FakeSession::new();
    let c = BlockingConnector::new(sess.clone());
    let s = Supervisor::new(
        "test",
        as_conn(&c),
        Policy {
            startup_timeout: Duration::from_millis(20),
            ..Default::default()
        },
    );
    assert!(s.start(&bg()).await.unwrap_err().is(Sentinel::InitTimeout));
    s.stop(&bg()).await.unwrap();
    c.release.cancel();
    sess.wait_closed().await;
}

#[tokio::test]
async fn start_within_timeout_succeeds() {
    let c = BlockingConnector::new(FakeSession::new());
    c.release.cancel();
    let s = Supervisor::new(
        "test",
        as_conn(&c),
        Policy {
            startup_timeout: Duration::from_secs(1),
            ..Default::default()
        },
    );
    s.start(&bg()).await.unwrap();
    assert_eq!(s.state().state, State::READY);
    s.stop(&bg()).await.unwrap();
}

#[tokio::test]
async fn start_is_idempotent() {
    let c = ScriptedConnector::new(vec![Step::Session(FakeSession::new())]);
    let s = Supervisor::new("test", as_conn(&c), Policy::default());
    s.start(&bg()).await.unwrap();
    s.start(&bg()).await.unwrap();
    assert_eq!(c.calls(), 1);
    s.stop(&bg()).await.unwrap();
}

#[tokio::test(start_paused = true)]
async fn restart_after_disconnect() {
    let (s1, s2) = (FakeSession::new(), FakeSession::new());
    let c = ScriptedConnector::new(vec![Step::Session(s1.clone()), Step::Session(s2)]);
    let (tx, mut rx) = signal();
    let s = Supervisor::new(
        "test",
        as_conn(&c),
        policy().with_on_restart(move |_| {
            let tx = tx.clone();
            async move {
                let _ = tx.send(None);
            }
        }),
    );
    s.start(&bg()).await.unwrap();
    s1.fail(Some(Error::msg("crash")));
    recv2s(&mut rx, "supervisor did not restart").await;
    assert_eq!(s.state().state, State::READY);
    assert_eq!(c.calls(), 2);
    s.stop(&bg()).await.unwrap();
}

#[tokio::test(start_paused = true)]
async fn gives_up_after_max_attempts() {
    let s1 = FakeSession::new();
    let c = ScriptedConnector::new(vec![
        Step::Session(s1.clone()),
        Step::Err(Error::msg("fail-1")),
        Step::Err(Error::msg("fail-2")),
        Step::Err(Error::msg("fail-3")),
    ]);
    let (tx, mut rx) = signal();
    let s = Supervisor::new(
        "test",
        as_conn(&c),
        Policy {
            max_attempts: 3,
            ..policy()
        }
        .with_on_failed(move |e| {
            let tx = tx.clone();
            async move {
                let _ = tx.send(e);
            }
        }),
    );
    s.start(&bg()).await.unwrap();
    s1.fail(Some(Error::msg("crash")));
    recv2s(&mut rx, "supervisor did not call on_failed").await;
    assert_eq!(s.state().state, State::FAILED);
}

#[tokio::test(start_paused = true)]
async fn restart_never_goes_to_failed() {
    let s1 = FakeSession::new();
    let c = ScriptedConnector::new(vec![Step::Session(s1.clone())]);
    let (tx, mut rx) = signal();
    let s = Supervisor::new(
        "test",
        as_conn(&c),
        Policy {
            restart: Restart::Never,
            ..Default::default()
        }
        .with_on_failed(move |e| {
            let tx = tx.clone();
            async move {
                let _ = tx.send(e);
            }
        }),
    );
    s.start(&bg()).await.unwrap();
    s1.fail(Some(Error::msg("crash")));
    recv2s(&mut rx, "supervisor did not transition to Failed").await;
    assert_eq!(s.state().state, State::FAILED);
    assert_eq!(c.calls(), 1);
}

#[tokio::test(start_paused = true)]
async fn restart_and_wait() {
    let c = ScriptedConnector::new(vec![
        Step::Session(FakeSession::new()),
        Step::Session(FakeSession::new()),
    ]);
    let s = Supervisor::new("test", as_conn(&c), policy());
    s.start(&bg()).await.unwrap();
    s.restart_and_wait(&bg(), Duration::from_secs(2))
        .await
        .unwrap();
    assert_eq!(s.state().state, State::READY);
    s.stop(&bg()).await.unwrap();
}

#[tokio::test]
async fn stop_idempotent() {
    let c = ScriptedConnector::new(vec![Step::Session(FakeSession::new())]);
    let s = Supervisor::new("test", as_conn(&c), Policy::default());
    s.start(&bg()).await.unwrap();
    s.stop(&bg()).await.unwrap();
    s.stop(&bg()).await.unwrap();
}

#[tokio::test]
async fn stop_before_start() {
    let s = Supervisor::new(
        "test",
        as_conn(&ScriptedConnector::new(vec![])),
        Policy::default(),
    );
    s.stop(&bg()).await.unwrap();
}

#[tokio::test(start_paused = true)]
async fn stop_wakes_restart_and_wait() {
    let sess = FakeSession::new();
    let c = ScriptedConnector::new(vec![Step::Session(sess.clone())]);
    let s = Supervisor::new("test", as_conn(&c), policy());
    s.start(&bg()).await.unwrap();
    let s2 = s.clone();
    let h = tokio::spawn(async move { s2.restart_and_wait(&bg(), Duration::from_secs(30)).await });
    sess.wait_closed().await;
    s.stop(&bg()).await.unwrap();
    let res = tokio::time::timeout(Duration::from_secs(2), h)
        .await
        .expect("restart_and_wait did not return after stop");
    assert!(res.unwrap().is_err());
}

#[tokio::test(start_paused = true)]
async fn failed_wakes_restart_and_wait() {
    let s1 = FakeSession::new();
    let c = ScriptedConnector::new(vec![
        Step::Session(s1.clone()),
        Step::Err(Error::msg("fail-1")),
        Step::Err(Error::msg("fail-2")),
    ]);
    let s = Supervisor::new(
        "test",
        as_conn(&c),
        Policy {
            max_attempts: 2,
            ..policy()
        },
    );
    s.start(&bg()).await.unwrap();
    let s2 = s.clone();
    let h = tokio::spawn(async move { s2.restart_and_wait(&bg(), Duration::from_secs(30)).await });
    s1.wait_closed().await;
    s1.fail(Some(Error::msg("crash")));
    let res = tokio::time::timeout(Duration::from_secs(2), h)
        .await
        .expect("restart_and_wait did not return");
    assert!(res.unwrap().is_err());
    assert_eq!(s.state().state, State::FAILED);
}

#[tokio::test(start_paused = true)]
async fn recover_from_failed_via_start() {
    let s1 = FakeSession::new();
    let c = ScriptedConnector::new(vec![
        Step::Session(s1.clone()),
        Step::Err(Error::msg("r1")),
        Step::Err(Error::msg("r2")),
        Step::Session(FakeSession::new()),
        Step::Session(FakeSession::new()),
    ]);
    let s = Supervisor::new(
        "test",
        as_conn(&c),
        Policy {
            max_attempts: 2,
            ..policy()
        },
    );
    s.start(&bg()).await.unwrap();
    s1.fail(Some(Error::msg("crash")));
    wait_for_state(&s, State::FAILED).await;

    s.start(&bg()).await.unwrap();
    assert_eq!(s.state().state, State::READY);
    tokio::time::timeout(
        Duration::from_secs(3),
        s.restart_and_wait(&bg(), Duration::from_secs(2)),
    )
    .await
    .expect("restart_and_wait did not return")
    .expect("should reconnect, not return stale-Failed error");
    assert_eq!(s.state().state, State::READY);
    s.stop(&bg()).await.unwrap();
}

#[tokio::test(start_paused = true)]
async fn permanent_errors_dont_restart() {
    let s1 = FakeSession::new();
    let c = ScriptedConnector::new(vec![Step::Session(s1.clone())]);
    let (tx, mut rx) = signal();
    let s = Supervisor::new(
        "test",
        as_conn(&c),
        policy().with_on_failed(move |e| {
            let tx = tx.clone();
            async move {
                let _ = tx.send(e);
            }
        }),
    );
    s.start(&bg()).await.unwrap();
    s1.fail(Some(Sentinel::AuthRequired.into()));
    let got = recv2s(&mut rx, "did not fail").await.unwrap();
    assert!(got.is(Sentinel::AuthRequired));
    assert_eq!(c.calls(), 1, "must not retry on permanent error");
}

#[tokio::test(start_paused = true)]
async fn permanent_connect_error_does_not_retry() {
    let s1 = FakeSession::new();
    let c = ScriptedConnector::new(vec![
        Step::Session(s1.clone()),
        Step::Err(Sentinel::AuthRequired.into()),
    ]);
    let (tx, mut rx) = signal();
    let s = Supervisor::new(
        "test",
        as_conn(&c),
        Policy {
            max_attempts: 5,
            ..policy()
        }
        .with_on_failed(move |e| {
            let tx = tx.clone();
            async move {
                let _ = tx.send(e);
            }
        }),
    );
    s.start(&bg()).await.unwrap();
    s1.fail(Some(Error::msg("transport closed")));
    let got = recv2s(&mut rx, "did not call on_failed").await.unwrap();
    assert!(got.is(Sentinel::AuthRequired));
    assert_eq!(s.state().state, State::FAILED);
    assert_eq!(
        c.calls(),
        2,
        "must fail fast after one reconnect attempt on permanent error"
    );
}

#[tokio::test(start_paused = true)]
async fn clean_close_policy_boundary() {
    let s1 = FakeSession::new();
    let c = ScriptedConnector::new(vec![Step::Session(s1.clone())]);
    let (tx, mut rx) = signal();
    let s = Supervisor::new(
        "test",
        as_conn(&c),
        Policy {
            restart: Restart::OnFailure,
            ..policy()
        }
        .with_on_failed(move |e| {
            let tx = tx.clone();
            async move {
                let _ = tx.send(e);
            }
        }),
    );
    s.start(&bg()).await.unwrap();
    s1.fail(None);
    assert!(recv2s(&mut rx, "did not fail after clean close")
        .await
        .is_none());
    assert_eq!(s.state().state, State::FAILED);
    assert_eq!(c.calls(), 1, "on_failure must not reconnect clean closes");
}

#[tokio::test(start_paused = true)]
async fn restart_always_reconnects_clean_close_and_resets_budget() {
    let (s1, s2) = (FakeSession::new(), FakeSession::new());
    let c = ScriptedConnector::new(vec![
        Step::Session(s1.clone()),
        Step::Session(s2.clone()),
        Step::Session(FakeSession::new()),
    ]);
    let (tx, mut rx) = signal();
    let s = Supervisor::new(
        "test",
        as_conn(&c),
        Policy {
            restart: Restart::Always,
            max_attempts: 1,
            ..policy()
        }
        .with_on_restart(move |_| {
            let tx = tx.clone();
            async move {
                let _ = tx.send(None);
            }
        }),
    );
    s.start(&bg()).await.unwrap();
    s1.fail(None);
    recv2s(&mut rx, "no reconnect after first clean close").await;
    assert_eq!(s.state().state, State::READY);
    assert_eq!(c.calls(), 2);
    s2.fail(None);
    recv2s(&mut rx, "no reconnect after second clean close").await;
    assert_eq!(s.state().state, State::READY);
    assert_eq!(c.calls(), 3, "successful reconnect must reset the budget");
    s.stop(&bg()).await.unwrap();
}

#[tokio::test(start_paused = true)]
async fn restart_always_clean_close_still_honors_failed_reconnect_budget() {
    let s1 = FakeSession::new();
    let c = ScriptedConnector::new(vec![
        Step::Session(s1.clone()),
        Step::Err(Error::msg("fail-1")),
        Step::Err(Error::msg("fail-2")),
    ]);
    let (tx, mut rx) = signal();
    let s = Supervisor::new(
        "test",
        as_conn(&c),
        Policy {
            restart: Restart::Always,
            max_attempts: 2,
            ..policy()
        }
        .with_on_failed(move |e| {
            let tx = tx.clone();
            async move {
                let _ = tx.send(e);
            }
        }),
    );
    s.start(&bg()).await.unwrap();
    s1.fail(None);
    recv2s(&mut rx, "did not give up").await;
    assert_eq!(s.state().state, State::FAILED);
    assert_eq!(c.calls(), 3);
}

#[tokio::test(start_paused = true)]
async fn stop_waits_for_watcher() {
    let sess = FakeSession::new();
    let c = ScriptedConnector::new(vec![Step::Session(sess.clone())]);
    let s = Supervisor::new("test", as_conn(&c), Policy::default());
    s.start(&bg()).await.unwrap();
    sess.wait_parked().await;
    s.stop(&bg()).await.unwrap();
    assert_eq!(s.state().state, State::STOPPED);
    assert!(
        sess.wait_done.load(Ordering::SeqCst),
        "stop returned before watcher's wait() completed"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn stop_concurrent() {
    let sess = FakeSession::new();
    let c = ScriptedConnector::new(vec![Step::Session(sess.clone())]);
    let s = Supervisor::new("test", as_conn(&c), Policy::default());
    s.start(&bg()).await.unwrap();
    sess.wait_parked().await;
    let hs: Vec<_> = (0..4)
        .map(|_| {
            let s = s.clone();
            tokio::spawn(async move { s.stop(&bg()).await })
        })
        .collect();
    for h in hs {
        h.await.unwrap().unwrap();
    }
    assert_eq!(s.state().state, State::STOPPED);
    assert!(
        sess.wait_done.load(Ordering::SeqCst),
        "a stop returned before watcher's wait() completed"
    );
}

fn crash_loop_policy(window: Duration) -> Policy {
    Policy {
        crash_loop: CrashLoop {
            threshold: 3,
            window,
        },
        ..policy()
    }
}

#[tokio::test(start_paused = true)]
async fn crash_loop_stops_restarting_and_reports_on_start() {
    let sessions: Vec<_> = (0..4).map(|_| FakeSession::new()).collect();
    let c = ScriptedConnector::new(sessions.iter().map(|x| Step::Session(x.clone())).collect());
    let (rtx, mut rrx) = signal();
    let (ftx, mut frx) = signal();
    let s = Supervisor::new(
        "test",
        as_conn(&c),
        crash_loop_policy(Duration::from_secs(60))
            .with_on_restart(move |_| {
                let tx = rtx.clone();
                async move {
                    let _ = tx.send(None);
                }
            })
            .with_on_failed(move |e| {
                let tx = ftx.clone();
                async move {
                    let _ = tx.send(e);
                }
            }),
    );
    s.start(&bg()).await.unwrap();

    sessions[0].fail(Some(crash_err("boom")));
    recv2s(&mut rrx, "no restart after first crash").await;
    assert_eq!(
        s.state().state,
        State::READY,
        "a single crash must not trip the detector"
    );

    sessions[1].fail(Some(crash_err("boom again")));
    recv2s(&mut rrx, "no restart after second crash").await;
    assert_eq!(
        s.state().state,
        State::READY,
        "two crashes must not trip the detector"
    );

    sessions[2].fail(Some(crash_err("boom a third time")));
    let loop_err = recv2s(&mut frx, "no crash loop reported").await.unwrap();
    assert!(loop_err.is(Sentinel::CrashLooping));
    assert!(
        loop_err.is(Sentinel::ServerCrashed),
        "crash-looping must still match ServerCrashed"
    );
    assert_eq!(s.state().state, State::FAILED);
    assert_eq!(c.calls(), 3, "no reconnect once the loop is detected");

    assert!(s.start(&bg()).await.unwrap_err().is(Sentinel::CrashLooping));
    assert_eq!(c.calls(), 3, "the one-shot report must not itself connect");

    s.start(&bg()).await.unwrap();
    assert_eq!(c.calls(), 4);
    assert_eq!(s.state().state, State::READY);
    s.stop(&bg()).await.unwrap();
}

#[tokio::test(start_paused = true)]
async fn crash_loop_ignores_clean_disconnects() {
    let sessions: Vec<_> = (0..5).map(|_| FakeSession::new()).collect();
    let c = ScriptedConnector::new(sessions.iter().map(|x| Step::Session(x.clone())).collect());
    let (tx, mut rx) = signal();
    let s = Supervisor::new(
        "test",
        as_conn(&c),
        Policy {
            restart: Restart::Always,
            ..crash_loop_policy(Duration::from_secs(60))
        }
        .with_on_restart(move |_| {
            let tx = tx.clone();
            async move {
                let _ = tx.send(None);
            }
        }),
    );
    s.start(&bg()).await.unwrap();
    for (i, sess) in sessions.iter().take(4).enumerate() {
        sess.close(&bg()).await.unwrap();
        recv2s(&mut rx, &format!("no restart after clean close {}", i + 1)).await;
    }
    assert_eq!(s.state().state, State::READY);
    assert_eq!(c.calls(), 5);
    s.stop(&bg()).await.unwrap();
}

#[tokio::test(start_paused = true)]
async fn crash_loop_ignores_forced_restart() {
    let sessions: Vec<_> = (0..5).map(|_| FakeSession::new()).collect();
    let c = ScriptedConnector::new(sessions.iter().map(|x| Step::Session(x.clone())).collect());
    let s = Supervisor::new(
        "test",
        as_conn(&c),
        crash_loop_policy(Duration::from_secs(60)),
    );
    s.start(&bg()).await.unwrap();
    for sess in sessions.iter().take(4) {
        sess.wait_parked().await;
        s.restart_and_wait(&bg(), Duration::from_secs(2))
            .await
            .unwrap();
    }
    assert_eq!(s.state().state, State::READY);
    assert_eq!(c.calls(), 5);
    s.stop(&bg()).await.unwrap();
}

#[tokio::test(start_paused = true)]
async fn crash_loop_stop_is_clean() {
    let sessions: Vec<_> = (0..3).map(|_| FakeSession::new()).collect();
    let c = ScriptedConnector::new(sessions.iter().map(|x| Step::Session(x.clone())).collect());
    let (tx, mut rx) = signal();
    let s = Supervisor::new(
        "test",
        as_conn(&c),
        crash_loop_policy(Duration::from_secs(60)).with_on_failed(move |e| {
            let tx = tx.clone();
            async move {
                let _ = tx.send(e);
            }
        }),
    );
    s.start(&bg()).await.unwrap();
    for (i, sess) in sessions.iter().enumerate() {
        sess.fail(Some(crash_err(&format!("boom {i}"))));
    }
    recv2s(&mut rx, "no crash loop reported").await;
    assert_eq!(s.state().state, State::FAILED);
    s.stop(&bg()).await.unwrap();
    assert_eq!(s.state().state, State::STOPPED);
    assert!(s.pending_crash_loop_error().is_none());
    let err = s.start(&bg()).await.unwrap_err();
    assert!(
        err.to_string().contains("scripted connector exhausted"),
        "{err}"
    );
}

#[tokio::test(start_paused = true)]
async fn pending_crash_loop_error_is_non_consuming() {
    let sessions: Vec<_> = (0..4).map(|_| FakeSession::new()).collect();
    let c = ScriptedConnector::new(sessions.iter().map(|x| Step::Session(x.clone())).collect());
    let (tx, mut rx) = signal();
    let s = Supervisor::new(
        "test",
        as_conn(&c),
        crash_loop_policy(Duration::from_secs(60)).with_on_failed(move |e| {
            let tx = tx.clone();
            async move {
                let _ = tx.send(e);
            }
        }),
    );
    s.start(&bg()).await.unwrap();
    for (i, sess) in sessions.iter().take(3).enumerate() {
        sess.fail(Some(crash_err(&format!("boom {i}"))));
    }
    recv2s(&mut rx, "no crash loop reported").await;
    for _ in 0..3 {
        assert!(s
            .pending_crash_loop_error()
            .unwrap()
            .is(Sentinel::CrashLooping));
    }
    assert_eq!(c.calls(), 3, "peeking must never connect");
    assert!(s.start(&bg()).await.unwrap_err().is(Sentinel::CrashLooping));
    assert!(
        s.pending_crash_loop_error().is_none(),
        "start must consume the report"
    );
    assert_eq!(c.calls(), 3);
    s.start(&bg()).await.unwrap();
    assert_eq!(c.calls(), 4);
    s.stop(&bg()).await.unwrap();
}

#[tokio::test(start_paused = true)]
async fn crash_loop_window_prunes_old_crashes() {
    let sessions: Vec<_> = (0..5).map(|_| FakeSession::new()).collect();
    let c = ScriptedConnector::new(sessions.iter().map(|x| Step::Session(x.clone())).collect());
    let (tx, mut rx) = signal();
    let s = Supervisor::new(
        "test",
        as_conn(&c),
        crash_loop_policy(Duration::from_millis(20)).with_on_restart(move |_| {
            let tx = tx.clone();
            async move {
                let _ = tx.send(None);
            }
        }),
    );
    s.start(&bg()).await.unwrap();
    for (i, sess) in sessions.iter().take(4).enumerate() {
        sess.fail(Some(crash_err("boom")));
        recv2s(&mut rx, &format!("no restart after crash {}", i + 1)).await;
        tokio::time::sleep(Duration::from_millis(30)).await;
    }
    assert_eq!(s.state().state, State::READY);
    assert_eq!(c.calls(), 5);
    s.stop(&bg()).await.unwrap();
}

#[tokio::test(start_paused = true)]
async fn crash_loop_stop_winning_race_reports_stopped() {
    let sessions: Vec<_> = (0..3).map(|_| FakeSession::new()).collect();
    let c = ScriptedConnector::new(sessions.iter().map(|x| Step::Session(x.clone())).collect());
    let disconnected = Arc::new(Notify::new());
    let release = CancellationToken::new();
    let third = Arc::new(AtomicBool::new(false));
    let (tx, mut rx) = signal();
    let (d, r, t) = (disconnected.clone(), release.clone(), third.clone());
    let s = Supervisor::new(
        "test",
        as_conn(&c),
        crash_loop_policy(Duration::from_secs(60))
            .with_on_restart(move |_| {
                let tx = tx.clone();
                async move {
                    let _ = tx.send(None);
                }
            })
            .with_on_disconnect(move |_| {
                let (d, r, t) = (d.clone(), r.clone(), t.clone());
                async move {
                    // Parks the watcher between computing "looping" and
                    // recording it: the race window under test.
                    if t.load(Ordering::SeqCst) {
                        d.notify_one();
                        r.cancelled().await;
                    }
                }
            }),
    );
    s.start(&bg()).await.unwrap();
    sessions[0].fail(Some(crash_err("boom")));
    recv2s(&mut rx, "no restart after first crash").await;
    sessions[1].fail(Some(crash_err("boom again")));
    recv2s(&mut rx, "no restart after second crash").await;

    third.store(true, Ordering::SeqCst);
    sessions[2].fail(Some(crash_err("boom a third time")));
    disconnected.notified().await;

    let s2 = s.clone();
    let stop = tokio::spawn(async move { s2.stop(&bg()).await });
    settle().await;
    assert_eq!(s.state().state, State::STOPPED);
    release.cancel();
    tokio::time::timeout(Duration::from_secs(2), stop)
        .await
        .expect("stop did not return")
        .unwrap()
        .unwrap();
    assert_eq!(
        s.state().state,
        State::STOPPED,
        "stop winning the race must not be clobbered to Failed"
    );
}

// ---------- supervisor_resume_test.go ----------

#[tokio::test(start_paused = true)]
async fn start_after_stop() {
    for stop_first in [false, true] {
        let sessions: Vec<_> = (0..3).map(|_| FakeSession::new()).collect();
        let c = ScriptedConnector::new(sessions.iter().map(|x| Step::Session(x.clone())).collect());
        let s = Supervisor::new("test", as_conn(&c), Policy::default());
        if stop_first {
            s.stop(&bg()).await.unwrap();
        }
        for sess in &sessions {
            s.start(&bg()).await.unwrap();
            assert_eq!(s.state().state, State::READY, "stop_first={stop_first}");
            sess.wait_parked().await;
            s.stop(&bg()).await.unwrap();
            assert_eq!(s.state().state, State::STOPPED);
            sess.wait_closed().await;
        }
        assert_eq!(c.calls(), 3);
    }
}

#[tokio::test(start_paused = true)]
async fn start_waits_for_stopped_watcher() {
    let disconnected = Arc::new(Notify::new());
    let release = CancellationToken::new();
    let (first, second) = (FakeSession::new(), FakeSession::new());
    let c = ScriptedConnector::new(vec![Step::Session(first.clone()), Step::Session(second)]);
    let (d, r) = (disconnected.clone(), release.clone());
    let s = Supervisor::new(
        "test",
        as_conn(&c),
        Policy::default().with_on_disconnect(move |_| {
            let (d, r) = (d.clone(), r.clone());
            async move {
                d.notify_one();
                r.cancelled().await;
            }
        }),
    );
    s.start(&bg()).await.unwrap();
    first.fail(Some(Error::msg("disconnected")));
    disconnected.notified().await;

    let cancelled = bg().child();
    cancelled.cancel.cancel();
    assert!(s.stop(&cancelled).await.unwrap_err().is(Sentinel::Canceled));
    assert!(s
        .start(&cancelled)
        .await
        .unwrap_err()
        .is(Sentinel::Canceled));
    assert_eq!(c.calls(), 1);

    let s2 = s.clone();
    let resumed = tokio::spawn(async move { s2.start(&bg()).await });
    settle().await;
    assert_eq!(c.calls(), 1);
    release.cancel();
    resumed.await.unwrap().unwrap();
    assert_eq!(c.calls(), 2);
    s.stop(&bg()).await.unwrap();
}

/// First connect blocks until `release`; later ones sleep `delay`.
struct ResumeConnector {
    calls: AtomicI32,
    release: CancellationToken,
    first: Arc<FakeSession>,
    second: Arc<FakeSession>,
    delay: Duration,
}

#[async_trait]
impl Connector for ResumeConnector {
    async fn connect(&self, _ctx: Context) -> Result<Arc<dyn Session>> {
        if self.calls.fetch_add(1, Ordering::SeqCst) == 0 {
            self.release.cancelled().await;
            return Ok(self.first.clone());
        }
        tokio::time::sleep(self.delay).await;
        Ok(self.second.clone())
    }
}

fn resume_connector(delay: Duration) -> Arc<ResumeConnector> {
    Arc::new(ResumeConnector {
        calls: AtomicI32::new(0),
        release: CancellationToken::new(),
        first: FakeSession::new(),
        second: FakeSession::new(),
        delay,
    })
}

#[tokio::test(start_paused = true)]
async fn start_after_stop_waits_for_late_connect() {
    let c = resume_connector(Duration::ZERO);
    let s = Supervisor::new(
        "test",
        as_conn(&c),
        Policy {
            startup_timeout: Duration::from_millis(30),
            ..Default::default()
        },
    );
    assert!(s.start(&bg()).await.unwrap_err().is(Sentinel::InitTimeout));
    s.stop(&bg()).await.unwrap();
    let s2 = s.clone();
    let resumed = tokio::spawn(async move {
        // Long budget so the resume waits for the reaper rather than timing out.
        s2.start(&bg()).await
    });
    settle().await;
    assert_eq!(c.calls.load(Ordering::SeqCst), 1);
    c.release.cancel();
    // The 1ms startup budget expires while reaping; retry once reaped.
    let first = resumed.await.unwrap();
    if let Err(e) = &first {
        assert!(e.is(Sentinel::InitTimeout), "{e}");
        settle().await;
        s.start(&bg()).await.unwrap();
    }
    c.first.wait_closed().await;
    assert_eq!(c.calls.load(Ordering::SeqCst), 2);
    s.stop(&bg()).await.unwrap();
}

#[tokio::test(start_paused = true)]
async fn resume_timeout_while_reaping() {
    let c = resume_connector(Duration::ZERO);
    let s = Supervisor::new(
        "test",
        as_conn(&c),
        Policy {
            startup_timeout: Duration::from_millis(30),
            ..Default::default()
        },
    );
    assert!(s.start(&bg()).await.unwrap_err().is(Sentinel::InitTimeout));
    s.stop(&bg()).await.unwrap();
    for _ in 0..2 {
        let started = tokio::time::Instant::now();
        assert!(s.start(&bg()).await.unwrap_err().is(Sentinel::InitTimeout));
        assert!(
            started.elapsed() < Duration::from_millis(200),
            "budget must bound the wait"
        );
        assert_eq!(c.calls.load(Ordering::SeqCst), 1);
    }
    c.release.cancel();
    settle().await;
    s.start(&bg()).await.unwrap();
    assert_eq!(c.calls.load(Ordering::SeqCst), 2);
    s.stop(&bg()).await.unwrap();
}

#[tokio::test(start_paused = true)]
async fn resume_waits_for_shutdown() {
    let first = FakeSession::new();
    let c = ScriptedConnector::new(vec![
        Step::Session(first.clone()),
        Step::Session(FakeSession::new()),
    ]);
    let cleaning = Arc::new(Notify::new());
    let release = CancellationToken::new();
    let shutdowns = Arc::new(AtomicI32::new(0));
    let (cl, rl, sh) = (cleaning.clone(), release.clone(), shutdowns.clone());
    let s = Supervisor::new(
        "test",
        as_conn(&c),
        Policy {
            startup_timeout: Duration::from_millis(30),
            ..Default::default()
        }
        .with_shutdown(move |_ctx, teardown| {
            let (cl, rl, sh) = (cl.clone(), rl.clone(), sh.clone());
            async move {
                let res = teardown.await;
                if sh.fetch_add(1, Ordering::SeqCst) == 0 {
                    cl.notify_one();
                    rl.cancelled().await;
                }
                res
            }
        }),
    );
    s.start(&bg()).await.unwrap();
    first.wait_parked().await;
    let s2 = s.clone();
    let stopped = tokio::spawn(async move { s2.stop(&bg()).await });
    cleaning.notified().await;
    let s3 = s.clone();
    let joined = tokio::spawn(async move { s3.stop(&bg()).await });

    let cancelled = bg().child();
    cancelled.cancel.cancel();
    assert!(s
        .start(&cancelled)
        .await
        .unwrap_err()
        .is(Sentinel::Canceled));
    assert!(s.stop(&cancelled).await.unwrap_err().is(Sentinel::Canceled));
    assert!(s.start(&bg()).await.unwrap_err().is(Sentinel::InitTimeout));
    assert_eq!(c.calls(), 1);
    assert_eq!(shutdowns.load(Ordering::SeqCst), 1);

    release.cancel();
    stopped.await.unwrap().unwrap();
    // Go: a cancelled concurrent Stop interrupts the shared teardown; the
    // already-joined waiter still observes stop_done.
    joined.await.unwrap().unwrap();
    s.start(&bg()).await.unwrap();
    assert_eq!(c.calls(), 2);
    s.stop(&bg()).await.unwrap();
}

#[tokio::test(start_paused = true)]
async fn resume_shares_startup_budget() {
    let c = resume_connector(Duration::from_millis(60));
    c.release.cancel();
    let shutdowns = Arc::new(AtomicI32::new(0));
    let sh = shutdowns.clone();
    let s = Supervisor::new(
        "test",
        as_conn(&c),
        Policy {
            startup_timeout: Duration::from_millis(100),
            ..Default::default()
        }
        .with_shutdown(move |_ctx, teardown| {
            let sh = sh.clone();
            async move {
                let res = teardown.await;
                if sh.fetch_add(1, Ordering::SeqCst) == 0 {
                    tokio::time::sleep(Duration::from_millis(60)).await;
                }
                res
            }
        }),
    );
    s.start(&bg()).await.unwrap();
    c.first.wait_parked().await;
    let s2 = s.clone();
    let stopped = tokio::spawn(async move { s2.stop(&bg()).await });
    tokio::time::sleep(Duration::from_millis(5)).await;
    let started = tokio::time::Instant::now();
    assert!(s.start(&bg()).await.unwrap_err().is(Sentinel::InitTimeout));
    assert!(
        started.elapsed() < Duration::from_millis(200),
        "resume shares the startup budget"
    );
    stopped.await.unwrap().unwrap();
    tokio::time::sleep(Duration::from_millis(20)).await;
    s.start(&bg()).await.unwrap();
    assert_eq!(c.calls.load(Ordering::SeqCst), 2);
    s.stop(&bg()).await.unwrap();
}

// ---------- stop_blocked_test.go ----------

struct BlockedCloseSession {
    inner: Arc<FakeSession>,
    closing: Arc<Notify>,
    release: CancellationToken,
}

#[async_trait]
impl Session for BlockedCloseSession {
    async fn wait(&self) -> Option<Error> {
        self.inner.wait().await
    }
    async fn close(&self, ctx: &Context) -> Result<()> {
        self.closing.notify_one();
        self.release.cancelled().await;
        self.inner.close(ctx).await
    }
}

struct BlockedCloseConnector {
    first: Arc<BlockedCloseSession>,
    second: Arc<FakeSession>,
    calls: AtomicI32,
}

#[async_trait]
impl Connector for BlockedCloseConnector {
    async fn connect(&self, _ctx: Context) -> Result<Arc<dyn Session>> {
        if self.calls.fetch_add(1, Ordering::SeqCst) == 0 {
            Ok(self.first.clone())
        } else {
            Ok(self.second.clone())
        }
    }
}

#[tokio::test(start_paused = true)]
async fn stop_deadline_keeps_close_barrier() {
    let first = Arc::new(BlockedCloseSession {
        inner: FakeSession::new(),
        closing: Arc::new(Notify::new()),
        release: CancellationToken::new(),
    });
    let c = Arc::new(BlockedCloseConnector {
        first: first.clone(),
        second: FakeSession::new(),
        calls: AtomicI32::new(0),
    });
    let s = Supervisor::new("test", as_conn(&c), Policy::default());
    s.start(&bg()).await.unwrap();

    // Go uses a 1s deadline ctx; here a timer cancels the token.
    let ctx = bg().child();
    let timer = ctx.cancel.clone();
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_secs(1)).await;
        timer.cancel();
    });
    let s2 = s.clone();
    let stopped = tokio::spawn(async move { s2.stop(&ctx).await });
    first.closing.notified().await;
    assert!(stopped.await.unwrap().unwrap_err().is(Sentinel::Canceled));

    let s3 = s.clone();
    let resumed = tokio::spawn(async move { s3.start(&bg()).await });
    settle().await;
    assert_eq!(c.calls.load(Ordering::SeqCst), 1);
    first.release.cancel();
    resumed.await.unwrap().unwrap();
    assert_eq!(c.calls.load(Ordering::SeqCst), 2);
    s.stop(&bg()).await.unwrap();
}

// ---------- extra edge cases ----------

#[tokio::test]
async fn background_reconnect_marker() {
    assert!(!is_background_reconnect(&bg()));
}

#[tokio::test(start_paused = true)]
async fn restart_and_wait_after_stop_is_not_started() {
    let c = ScriptedConnector::new(vec![Step::Session(FakeSession::new())]);
    let s = Supervisor::new("test", as_conn(&c), policy());
    s.start(&bg()).await.unwrap();
    s.stop(&bg()).await.unwrap();
    assert!(s
        .restart_and_wait(&bg(), Duration::from_secs(1))
        .await
        .unwrap_err()
        .is(Sentinel::NotStarted));
}

#[tokio::test(start_paused = true)]
async fn restart_and_wait_times_out() {
    struct Hang;
    #[async_trait]
    impl Connector for Hang {
        async fn connect(&self, _ctx: Context) -> Result<Arc<dyn Session>> {
            std::future::pending().await
        }
    }
    struct Once(Mutex<Option<Arc<FakeSession>>>);
    #[async_trait]
    impl Connector for Once {
        async fn connect(&self, ctx: Context) -> Result<Arc<dyn Session>> {
            let first = self.0.lock().unwrap().take();
            match first {
                Some(s) => Ok(s),
                None => Hang.connect(ctx).await,
            }
        }
    }
    let c: Arc<dyn Connector> = Arc::new(Once(Mutex::new(Some(FakeSession::new()))));
    let s = Supervisor::new("test", c, policy());
    s.start(&bg()).await.unwrap();
    let err = s
        .restart_and_wait(&bg(), Duration::from_millis(50))
        .await
        .unwrap_err();
    assert_eq!(
        err.to_string(),
        "timed out waiting for supervisor reconnect"
    );
}

#[tokio::test(start_paused = true)]
async fn restart_and_wait_honours_cancellation() {
    let c = ScriptedConnector::new(vec![Step::Session(FakeSession::new())]);
    let s = Supervisor::new(
        "test",
        as_conn(&c),
        Policy {
            backoff: Backoff {
                initial: Duration::from_secs(3600),
                ..fast_backoff()
            },
            ..policy()
        },
    );
    s.start(&bg()).await.unwrap();
    let ctx = bg().child();
    ctx.cancel.cancel();
    assert!(s
        .restart_and_wait(&ctx, Duration::from_secs(10))
        .await
        .unwrap_err()
        .is(Sentinel::Canceled));
    s.stop(&bg()).await.unwrap();
}

#[tokio::test(start_paused = true)]
async fn stop_interrupts_long_backoff() {
    let s1 = FakeSession::new();
    let c = ScriptedConnector::new(vec![Step::Session(s1.clone())]);
    let s = Supervisor::new(
        "test",
        as_conn(&c),
        Policy {
            backoff: Backoff {
                initial: Duration::from_secs(3600),
                ..Default::default()
            },
            ..Default::default()
        },
    );
    s.start(&bg()).await.unwrap();
    s1.fail(Some(Error::msg("crash")));
    wait_for_state(&s, State::RESTARTING).await;
    let started = tokio::time::Instant::now();
    s.stop(&bg()).await.unwrap();
    assert!(
        started.elapsed() < Duration::from_secs(1),
        "stop must not wait out the backoff"
    );
    assert_eq!(c.calls(), 1);
}
