//! Port of `pkg/server/session_release_test.go` (all eight slice-1 tests;
//! Go's ninth, `TestRunSession_RecordsTeamForRelease`, lands with
//! RunSession in slice 2).
//!
//! Timing deviation (docs/port/server.md §5): Go's tests use wall-clock
//! `require.Eventually` / `assert.Never`; these run on the default real-time
//! Tokio clock (not `start_paused`) because the release path's
//! `spawn_blocking` Close is not governed by a paused clock — Go's tests
//! hit the same wall-clock constraint through `Eventually`.

use std::any::{Any, TypeId};
use std::sync::atomic::{AtomicBool, AtomicI32, Ordering};
use std::sync::{Arc, RwLock};
use std::time::Duration;

use async_trait::async_trait;
use ruagent_configload::config::{RuntimeConfig, Sources};
use ruagent_core::tools::{Tool, ToolSet};
use ruagent_core::{Context, Result};
use ruagent_runtime::agent::Agent;
use ruagent_runtime::runtime::{
    CurrentAgentInfo, ElicitationAction, Event, EventSink, ResumeRequest, Runtime,
};
use ruagent_runtime::session::store::{InMemorySessionStore, Store};
use ruagent_runtime::session::{Message, Session, SharedSession};
use ruagent_runtime::team::Team;
use ruagent_tools::capabilities::Startable;
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;

use crate::seams::ServerRuntime;
use crate::session_manager::{new_session_manager, ActiveRuntimes, SessionManager};
use crate::session_release::{
    release_runtime_resources, release_runtime_resources_within,
};

// ---------------------------------------------------------------------------
// Fakes (Go: stopTrackingToolSet, closeTrackingRuntime, hangingCloseRuntime).
// ---------------------------------------------------------------------------

/// Go `stopTrackingToolSet`: counts Start and Stop calls, standing in for an
/// MCP toolset. Deviation: Rust's `dispose` stops leaf toolsets regardless of
/// started state (Go asserts `started == 1` after collecting the agent's
/// tools; ruagent's `Agent::tools()` does not start toolsets — see
/// docs/port/server.md §5), so only `stopped` is asserted here.
#[derive(Default)]
struct StopTrackingToolSet {
    started: AtomicI32,
    stopped: AtomicI32,
}

impl StopTrackingToolSet {
    /// Go's fake tracks Start too; the ruagent port drops the `started`
    /// assertion (dispose stops unstarted leaves — docs/port/server.md §5),
    /// so only the accessor remains for fake fidelity.
    #[allow(dead_code)]
    fn started(&self) -> i32 {
        self.started.load(Ordering::SeqCst)
    }
    fn stopped(&self) -> i32 {
        self.stopped.load(Ordering::SeqCst)
    }
}

#[async_trait]
impl ToolSet for StopTrackingToolSet {
    async fn tools(&self, _ctx: &Context) -> Result<Vec<Tool>> {
        Ok(Vec::new())
    }

    fn provide(self: Arc<Self>, cap: TypeId) -> Option<Box<dyn Any + Send + Sync>> {
        ruagent_tools::provide_caps!(self, cap, dyn Startable)
    }
}

#[async_trait]
impl Startable for StopTrackingToolSet {
    async fn start(&self, _ctx: &Context) -> Result<()> {
        self.started.fetch_add(1, Ordering::SeqCst);
        Ok(())
    }
    async fn stop(&self, _ctx: &Context) -> Result<()> {
        self.stopped.fetch_add(1, Ordering::SeqCst);
        Ok(())
    }
}

/// Go `closeTrackingRuntime`: records Close and tolerates the sink resets
/// `finishSessionDeletion` performs on server-owned runtimes (the Rust
/// `Runtime` trait's sink setters are no-op defaults, so nothing to
/// override). The `hanging` fields are Go's `hangingCloseRuntime` folded
/// in: Close blocks until the test drops the sender, or panics.
#[derive(Default)]
struct CloseTrackingRuntime {
    closed: AtomicI32,
    hanging: Option<HangingClose>,
    store: Arc<InMemorySessionStore>,
}

struct HangingClose {
    /// Go `unblock chan struct{}`: the test sets the flag to release the
    /// blocked Close. Go drops a sender channel; Rust uses a flag with a
    /// yield-spin because `std::sync::mpsc::Receiver` is !Sync and the
    /// runtime lives behind `Arc<dyn ServerRuntime>`.
    released: Arc<AtomicBool>,
    panics: bool,
}

impl CloseTrackingRuntime {
    /// Go `hangingCloseRuntime`: Close blocks until the test releases it
    /// (Go: `close(rt.unblock)` in `t.Cleanup`), or panics.
    fn hanging(released: Arc<AtomicBool>, panics: bool) -> Self {
        Self {
            hanging: Some(HangingClose { released, panics }),
            ..Self::default()
        }
    }

    fn closed(&self) -> i32 {
        self.closed.load(Ordering::SeqCst)
    }
}

#[async_trait]
impl Runtime for CloseTrackingRuntime {
    fn current_agent_info(&self, _ctx: &Context) -> CurrentAgentInfo {
        CurrentAgentInfo::default()
    }
    fn current_agent_name(&self, _ctx: &Context) -> String {
        // Go fakeRuntime.CurrentAgentName.
        "root".to_string()
    }
    fn set_current_agent(&self, _ctx: &Context, _agent_name: &str) -> Result<()> {
        Ok(())
    }
    async fn current_agent_tools(&self, _ctx: &Context) -> Result<Vec<Tool>> {
        Ok(Vec::new())
    }
    async fn restart_toolset(&self, _ctx: &Context, _name: &str) -> Result<()> {
        Ok(())
    }
    async fn emit_startup_info(&self, _ctx: &Context, _sess: &SharedSession, _events: &EventSink) {}
    fn emit_agent_info(&self, _ctx: &Context, _events: &EventSink) {}
    fn reset_startup_info(&self) {}
    fn run_stream(&self, _ctx: &Context, _sess: SharedSession) -> mpsc::UnboundedReceiver<Event> {
        // Sender dropped immediately: the stream ends at once. Slice-1
        // tests never consume it (Go's release chan keeps streams open only
        // for the RunSession tests, slice 2).
        let (_tx, rx) = mpsc::unbounded_channel();
        rx
    }
    async fn run(&self, _ctx: &Context, _sess: SharedSession) -> Result<Vec<Message>> {
        Ok(Vec::new())
    }
    fn resume(&self, _ctx: &Context, _req: ResumeRequest) {}
    fn resume_elicitation(
        &self,
        _ctx: &Context,
        _action: ElicitationAction,
        _content: serde_json::Map<String, serde_json::Value>,
        _elicitation_id: Option<&str>,
    ) -> Result<()> {
        Ok(())
    }
    fn session_store(&self) -> Arc<dyn Store> {
        self.store.clone()
    }
    async fn summarize(
        &self,
        _ctx: &Context,
        _sess: &SharedSession,
        _additional_prompt: &str,
        _events: &EventSink,
    ) {
    }
    async fn update_session_title(
        &self,
        _ctx: &Context,
        _sess: &SharedSession,
        _title: &str,
    ) -> Result<()> {
        Ok(())
    }
    fn close(&self) -> Result<()> {
        self.closed.fetch_add(1, Ordering::SeqCst);
        if let Some(h) = &self.hanging {
            if h.panics {
                panic!("close exploded"); // Go: panic("close exploded")
            }
            // Go: <-r.unblock — blocks until the test sets the release flag.
            while !h.released.load(Ordering::SeqCst) {
                std::thread::yield_now();
            }
        }
        Ok(())
    }
}

impl ServerRuntime for CloseTrackingRuntime {}

/// Go `newStartedTeam`: a one-agent team whose toolset counts Start/Stop.
fn new_started_team() -> (Team, Arc<StopTrackingToolSet>) {
    let ts = Arc::new(StopTrackingToolSet::default());
    let ts_cap: Arc<dyn ToolSet> = ts.clone();
    let root = Agent::builder("root", "root").with_tool_sets(vec![ts_cap]).build();
    let tm = Team::new(vec![root]);
    // Go additionally collects the agent's tools (starting its toolsets) and
    // asserts started == 1. ruagent's Agent::tools() does not start
    // toolsets (docs/port/server.md §5) and dispose stops unstarted leaves,
    // so the started assertion is dropped; stopped == 1 is still pinned.
    (tm, ts)
}

/// Go `NewSessionManager(ctx, config.Sources{}, store, 0, &config.RuntimeConfig{})`.
async fn test_manager(store: Arc<InMemorySessionStore>) -> Arc<SessionManager> {
    new_session_manager(
        &Context::background(),
        Sources::new(),
        store,
        Duration::ZERO,
        RuntimeConfig::default(),
        vec![],
    )
    .await
}

/// Go `require.Eventually` (10ms poll).
async fn eventually(timeout: Duration, cond: impl Fn() -> bool, msg: &str) {
    let deadline = tokio::time::sleep(timeout);
    tokio::pin!(deadline);
    let mut ticker = tokio::time::interval(Duration::from_millis(10));
    ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    loop {
        if cond() {
            return;
        }
        tokio::select! {
            _ = &mut deadline => {
                assert!(cond(), "{msg}");
                return;
            }
            _ = ticker.tick() => {},
        }
    }
}

/// Go `assert.Never`.
async fn never(duration: Duration, cond: impl Fn() -> bool, msg: &str) {
    let deadline = tokio::time::sleep(duration);
    tokio::pin!(deadline);
    let mut ticker = tokio::time::interval(Duration::from_millis(10));
    ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    loop {
        assert!(!cond(), "{msg}");
        tokio::select! {
            _ = &mut deadline => return,
            _ = ticker.tick() => {},
        }
    }
}

// ---------------------------------------------------------------------------
// Tests.
// ---------------------------------------------------------------------------

/// Go `TestDeleteSession_ReleasesServerOwnedRuntimeAndStopsTeamToolSets`:
/// deleting a session must close its runtime and stop its team's toolsets;
/// nothing else does.
#[tokio::test]
async fn delete_session_releases_server_owned_runtime_and_stops_team_toolsets() {
    let ctx = Context::background();
    let store = Arc::new(InMemorySessionStore::new());
    let sm = test_manager(store.clone()).await;

    let sess = Session::new();
    store.add_session(&sess).await.unwrap();

    let (team, ts) = new_started_team();
    let rt = Arc::new(CloseTrackingRuntime::default());
    let rt_seam: Arc<dyn ServerRuntime> = rt.clone();
    sm.runtime_sessions.store(
        sess.id.clone(),
        ActiveRuntimes::new(
            rt_seam,
            Some(Arc::new(team)),
            None, // Go: done == nil — server-owned
            Some(CancellationToken::new()),
            Some(Arc::new(RwLock::new(sess.clone()))),
        ),
    );

    sm.delete_session(&ctx, &sess.id).await.unwrap();

    eventually(
        Duration::from_secs(5),
        || ts.stopped() == 1 && rt.closed() == 1,
        "deleting a session must stop its team's toolsets and close its runtime",
    )
    .await;
}

/// Go `TestDeleteSession_LeavesAttachedRuntimeAlone`: attached runtimes
/// (done != nil) belong to their embedder.
#[tokio::test]
async fn delete_session_leaves_attached_runtime_alone() {
    let ctx = Context::background();
    let store = Arc::new(InMemorySessionStore::new());
    let sm = test_manager(store.clone()).await;

    let sess = Session::new();
    store.add_session(&sess).await.unwrap();

    let (team, ts) = new_started_team();
    let rt = Arc::new(CloseTrackingRuntime::default());
    let rt_seam: Arc<dyn ServerRuntime> = rt.clone();
    // Go: done := make(chan struct{}) — never closed by the manager.
    sm.runtime_sessions.store(
        sess.id.clone(),
        ActiveRuntimes::new(
            rt_seam,
            Some(Arc::new(team)),
            Some(CancellationToken::new()),
            Some(CancellationToken::new()),
            Some(Arc::new(RwLock::new(sess.clone()))),
        ),
    );

    sm.delete_session(&ctx, &sess.id).await.unwrap();

    never(
        Duration::from_millis(300),
        || ts.stopped() != 0 || rt.closed() != 0,
        "an embedder-owned runtime must not be closed by the session manager",
    )
    .await;
}

/// Go `TestDeleteSession_LeavesRuntimeFromAttachRuntimeAlone`: the real
/// AttachRuntime path must be left alone too, not only a hand-built entry.
#[tokio::test]
async fn delete_session_leaves_runtime_from_attach_runtime_alone() {
    let ctx = Context::background();
    let store = Arc::new(InMemorySessionStore::new());
    let sm = test_manager(store.clone()).await;

    let sess = Session::new();
    store.add_session(&sess).await.unwrap();

    let rt = Arc::new(CloseTrackingRuntime::default());
    let rt_seam: Arc<dyn ServerRuntime> = rt.clone();
    sm.attach_runtime(&ctx, &sess.id, rt_seam, Arc::new(RwLock::new(sess.clone())))
        .await;

    sm.delete_session(&ctx, &sess.id).await.unwrap();

    never(
        Duration::from_millis(300),
        || rt.closed() != 0,
        "an attached runtime must not be closed by the session manager",
    )
    .await;
}

/// Go `TestReleaseRuntimeResources_StopsToolSetsWhenCloseHangs`: a Close
/// that hangs must not prevent the toolsets from being stopped.
#[tokio::test]
async fn release_runtime_resources_stops_toolsets_when_close_hangs() {
    let (tm, ts) = new_started_team();
    let released = Arc::new(AtomicBool::new(false));
    let concrete = Arc::new(CloseTrackingRuntime::hanging(released.clone(), false));
    let rt: Arc<dyn ServerRuntime> = concrete.clone();
    release_runtime_resources_within(
        &Context::background(),
        "s",
        &rt,
        Some(&tm),
        Duration::from_millis(50),
    )
    .await;
    // Go: t.Cleanup(func() { close(rt.unblock) }) — setting the flag
    // releases the blocked Close, mirroring closing the unblock channel.
    released.store(true, Ordering::SeqCst);

    assert_eq!(concrete.closed(), 1);
    assert_eq!(
        ts.stopped(),
        1,
        "toolsets must be stopped even though Close never returned"
    );
}

/// Go `TestReleaseRuntimeResources_StopsToolSetsWhenClosePanics`: a Close
/// that panics must not prevent the toolsets from being stopped. Go's
/// `defer recover()` becomes the JoinError branch of the nested spawn.
#[tokio::test]
async fn release_runtime_resources_stops_toolsets_when_close_panics() {
    let (tm, ts) = new_started_team();
    let released = Arc::new(AtomicBool::new(false));
    let rt: Arc<dyn ServerRuntime> = Arc::new(CloseTrackingRuntime::hanging(released, true));

    release_runtime_resources_within(
        &Context::background(),
        "s",
        &rt,
        Some(&tm),
        Duration::from_secs(1),
    )
    .await;

    assert_eq!(
        ts.stopped(),
        1,
        "toolsets must be stopped even though Close panicked"
    );
}

/// Go `TestReleaseRuntimeResources_NilTeam`: a nil team is skipped and the
/// runtime is still closed.
#[tokio::test]
async fn release_runtime_resources_nil_team() {
    let rt = Arc::new(CloseTrackingRuntime::default());
    let rt_seam: Arc<dyn ServerRuntime> = rt.clone();
    release_runtime_resources(&Context::background(), "s", &rt_seam, None).await;
    assert_eq!(rt.closed(), 1);
}

/// Go `TestDeleteSession_WaitsForInFlightStreamBeforeRelease`: a running
/// stream must end before the runtime is released, so toolsets are not
/// stopped mid-turn.
#[tokio::test]
async fn delete_session_waits_for_in_flight_stream_before_release() {
    let ctx = Context::background();
    let store = Arc::new(InMemorySessionStore::new());
    let sm = test_manager(store.clone()).await;

    let sess = Session::new();
    store.add_session(&sess).await.unwrap();

    let (team, ts) = new_started_team();
    let rt = Arc::new(CloseTrackingRuntime::default());
    let rt_seam: Arc<dyn ServerRuntime> = rt.clone();
    let rs = ActiveRuntimes::new(
        rt_seam,
        Some(Arc::new(team)),
        None,
        Some(CancellationToken::new()),
        Some(Arc::new(RwLock::new(sess.clone()))),
    );
    sm.runtime_sessions.store(sess.id.clone(), rs.clone());

    rs.streaming.lock().await; // a turn is in flight
    sm.delete_session(&ctx, &sess.id).await.unwrap();

    never(
        Duration::from_millis(500),
        || ts.stopped() != 0 || rt.closed() != 0,
        "the runtime must not be released while its stream is running",
    )
    .await;

    rs.streaming.unlock(); // the turn ends

    eventually(
        Duration::from_secs(5),
        || ts.stopped() == 1 && rt.closed() == 1,
        "the runtime must be released once the stream has ended",
    )
    .await;
}

/// Go `TestBatchDeleteSessions_ReleasesServerOwnedRuntimes`: batch deletion
/// (trackStopped=false) must release too.
#[tokio::test]
async fn batch_delete_sessions_releases_server_owned_runtimes() {
    let ctx = Context::background();
    let store = Arc::new(InMemorySessionStore::new());
    let sm = test_manager(store.clone()).await;

    let mut ids = Vec::new();
    let mut toolsets = Vec::new();
    let mut runtimes = Vec::new();
    for _ in 0..3 {
        let sess = Session::new();
        store.add_session(&sess).await.unwrap();
        let (team, ts) = new_started_team();
        let rt = Arc::new(CloseTrackingRuntime::default());
        let rt_seam: Arc<dyn ServerRuntime> = rt.clone();
        sm.runtime_sessions.store(
            sess.id.clone(),
            ActiveRuntimes::new(
                rt_seam,
                Some(Arc::new(team)),
                None,
                Some(CancellationToken::new()),
                Some(Arc::new(RwLock::new(sess.clone()))),
            ),
        );
        ids.push(sess.id);
        toolsets.push(ts);
        runtimes.push(rt);
    }

    let (deleted, failed) = sm.batch_delete_sessions(&ctx, &ids).await;
    assert_eq!(deleted, 3);
    assert!(failed.is_empty());

    eventually(
        Duration::from_secs(5),
        || {
            (0..ids.len()).all(|i| {
                toolsets[i].stopped() == 1 && runtimes[i].closed() == 1
            })
        },
        "every batch-deleted session must be released",
    )
    .await;
}
