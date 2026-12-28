//! Ports of the title cases from Go `pkg/app/title_generator_test.go`
//! (`TestTitleGeneratorContract`, `TestNilTitleGenerator` + the five
//! residual title-flow tests) and `session_lifecycle_test.go`
//! (`TestGenerateTitleKeepsOriginalSession`). Ledger: `docs/port/app.md`
//! (test map).

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use async_trait::async_trait;
use ruagent_core::chat::Message as ChatMessage;
use ruagent_core::context::Context;
use ruagent_core::tools::Tool;
use ruagent_core::{Error, Result};
use ruagent_runtime::runtime::{
    CurrentAgentInfo, ElicitationAction, Event, EventSink, ResumeRequest, Runtime,
};
use ruagent_runtime::session::store::{InMemorySessionStore, Store, Summary};
use ruagent_runtime::session::title::TitleChange;
use ruagent_runtime::session::{
    Error as SessionError, Item, Message, Session, SharedSession, Termination, TitleSource,
    TitleState,
};
use ruagent_runtime::sessiontitle::{Generator, Source};
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;

use crate::app::{App, Opt};
use crate::mock::MockRuntime;

use crate::tests::support::{test_session, wait_until, Gate};

/// Drives a future on a dedicated current-thread runtime (the store methods
/// are async; the App surface and these tests are synchronous). Same bridge
/// as `model_state.rs`.
fn block<T>(future: impl std::future::Future<Output = T>) -> T {
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("test bridge runtime");
    rt.block_on(future)
}

/// Go `recordingTitleGenerator` (title_generator_test.go:21).
struct RecordingTitleGenerator {
    title: String,
    err: Option<String>,
    calls: AtomicUsize,
    id: Mutex<String>,
    messages: Mutex<Vec<String>>,
}

#[async_trait]
impl Source for RecordingTitleGenerator {
    async fn generate(&self, _ctx: &Context, id: &str, messages: &[String]) -> Result<String> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        *self.id.lock().expect("id lock poisoned") = id.to_string();
        *self.messages.lock().expect("messages lock poisoned") = messages.to_vec();
        match &self.err {
            Some(msg) => Err(Error::Other(anyhow::anyhow!("{msg}"))),
            None => Ok(self.title.clone()),
        }
    }
}

/// Port of Go `TestTitleGeneratorContract` (title_generator_test.go:34):
/// RegenerateSessionTitle drives the recording generator exactly once with
/// the session ID and the initial conversation messages; the emitted
/// SessionTitle event and the session snapshot carry the generated title
/// (empty on failure).
///
/// DEVIATION (ledger): Go's `mockRuntime{}` carries a NIL store, so the
/// manual-title save is memory-only there; the Rust Runtime always exposes
/// a store and `InMemorySessionStore::update_title_state` requires the
/// session row — so the test seeds the session into the store first.
#[test]
fn title_generator_contract() {
    for (name, title, err) in [
        ("success", "Generated title", None),
        ("empty", "", None),
        ("failure", "", Some("generation failed")),
    ] {
        let ctx = Context::background();
        let sess = test_session();
        sess.write()
            .expect("session lock poisoned")
            .add_message(Message::user("hello"));
        let store: Arc<dyn Store> = Arc::new(InMemorySessionStore::new());
        let snapshot = sess.read().expect("session lock poisoned").clone();
        block(store.add_session(&snapshot)).expect("seed the session into the store");
        let gen = Arc::new(RecordingTitleGenerator {
            title: title.to_string(),
            err: err.map(str::to_string),
            calls: AtomicUsize::new(0),
            id: Mutex::new(String::new()),
            messages: Mutex::new(Vec::new()),
        });
        let gen_shared: Arc<RecordingTitleGenerator> = Arc::clone(&gen);
        let gen_arc: Arc<dyn Source> = gen_shared;
        let app = App::new(
            &ctx,
            Arc::new(MockRuntime::new().with_store(Arc::clone(&store))),
            Arc::clone(&sess),
            vec![Opt::with_title_generator(gen_arc)],
        );

        // Go: assert.Zero(t, gen.calls)
        assert_eq!(
            gen.calls.load(Ordering::SeqCst),
            0,
            "no generation before the request ({name})"
        );
        // Go: require.NoError(t, app.RegenerateSessionTitle(t.Context()))
        app.regenerate_session_title(&ctx)
            .expect("regenerate must be accepted");
        wait_until(
            || gen.calls.load(Ordering::SeqCst) == 1 && !app.is_title_generating(),
            "the title job to finish",
        );
        // Go: assert.Equal(t, 1, gen.calls)
        assert_eq!(gen.calls.load(Ordering::SeqCst), 1, "case {name}");
        // Go: assert.Equal(t, sess.ID, gen.id)
        assert_eq!(
            gen.id.lock().expect("id lock poisoned").as_str(),
            sess.read().expect("session lock poisoned").id.as_str(),
            "case {name}"
        );
        // Go: assert.Equal(t, []string{"hello"}, gen.messages)
        assert_eq!(
            *gen.messages.lock().expect("messages lock poisoned"),
            vec!["hello".to_string()],
            "case {name}"
        );
        // Go: assert.False(t, app.IsTitleGenerating())
        assert!(!app.is_title_generating(), "case {name}");
        // Go: event, ok := unwrappedTestEvent(<-app.events).(*runtime.SessionTitleEvent)
        //     want := tc.title; if tc.err != nil { want = "" }
        let want = if err.is_some() {
            String::new()
        } else {
            title.to_string()
        };
        let mut title_event = None;
        let deadline = Instant::now() + Duration::from_secs(2);
        while title_event.is_none() && Instant::now() < deadline {
            let Some(stamped) = app.bus_recv(Duration::from_millis(100)) else {
                continue;
            };
            if let Event::SessionTitle {
                title, session_id, ..
            } = stamped.event
            {
                title_event = Some((title, session_id));
            }
        }
        let (event_title, event_session) =
            title_event.expect("the SessionTitle event must be emitted");
        // Go: assert.Equal(t, sess.ID, event.SessionID); assert.Equal(t, want, event.Title)
        assert_eq!(event_session, sess.read().expect("session lock poisoned").id);
        assert_eq!(event_title, want, "case {name}");
        // Go: assert.Equal(t, want, sess.TitleSnapshot())
        assert_eq!(
            sess.read().expect("session lock poisoned").title_snapshot(),
            want,
            "case {name}"
        );
    }
}

/// Port of Go `TestNilTitleGenerator` (title_generator_test.go:73): an app
/// without a usable title generator refuses regeneration with "title
/// regeneration not available" and never reports generating.
///
/// DEVIATIONS (ledger): Go's typed-nil subtest
/// (`(*sessiontitle.Generator)(nil)`, normalized by Go's `WithTitleGenerator`)
/// has no Rust equivalent — `Arc<dyn Source>` cannot hold a typed nil. The
/// "no providers" case is covered by asserting `Generator::new(vec![])`
/// returns None (Go's `New()` nil return); the app-level refusal is the
/// no-generator case below.
#[test]
fn nil_title_generator() {
    // Go: {"nil", nil} — the app without a generator:
    let ctx = Context::background();
    let sess = test_session();
    let app = App::new(
        &ctx,
        Arc::new(MockRuntime::new()),
        Arc::clone(&sess),
        Vec::<Opt>::new(),
    );
    // Go: require.EqualError(t, app.RegenerateSessionTitle(t.Context()),
    //     "title regeneration not available")
    let err = app
        .regenerate_session_title(&ctx)
        .expect_err("an app without a generator must refuse");
    assert_eq!(err.to_string(), "title regeneration not available");
    // Go: assert.False(t, app.IsTitleGenerating())
    assert!(!app.is_title_generating());
    // Go: {"no providers", sessiontitle.New()} — Go's New() returns nil
    // without candidates; Rust's Generator::new mirrors that with an Option.
    assert!(Generator::new(vec![]).is_none());
    // Go: {"typed nil", ...} — no Rust equivalent (see doc).
}

/// Go `scriptedTitleGen` (title_generator_test.go:91): scripted generate +
/// refine functions with a refine-call counter. DEVIATION (ledger): Go's
/// `Refine` increments the counter before calling; same here. Go's
/// `SupportsRefinement` (`refineFn != nil`) maps to `supports_refinement`.
type GenFn = Arc<dyn Fn(&Context, &str, &[String]) -> Result<String> + Send + Sync>;
type RefineFn =
    Arc<dyn Fn(&Context, &str, &str, &[ChatMessage]) -> Result<(String, bool)> + Send + Sync>;

struct ScriptedTitleGen {
    gen_fn: Option<GenFn>,
    refine_fn: Option<RefineFn>,
    refine_calls: AtomicUsize,
}

#[async_trait]
impl Source for ScriptedTitleGen {
    async fn generate(&self, ctx: &Context, id: &str, messages: &[String]) -> Result<String> {
        // Go: `if g.genFn != nil { return g.genFn(...) }; return "", nil`
        match &self.gen_fn {
            Some(f) => f(ctx, id, messages),
            None => Ok(String::new()),
        }
    }

    fn supports_refinement(&self) -> bool {
        self.refine_fn.is_some()
    }

    async fn refine(
        &self,
        ctx: &Context,
        id: &str,
        current: &str,
        messages: &[ChatMessage],
    ) -> Result<(String, bool)> {
        self.refine_calls.fetch_add(1, Ordering::SeqCst);
        match &self.refine_fn {
            Some(f) => f(ctx, id, current, messages),
            None => Ok((String::new(), false)),
        }
    }
}

/// Go `blockingTitleGenerator` (session_lifecycle_test.go:214): Generate
/// blocks until released. DEVIATION (ledger): Go's `select` on `ctx.Done()`
/// becomes the `unblock` token — a failed test cannot leak the job thread.
struct BlockingTitleGenerator {
    started: Arc<Gate>,
    release: Arc<Gate>,
    unblock: CancellationToken,
}

#[async_trait]
impl Source for BlockingTitleGenerator {
    async fn generate(&self, _ctx: &Context, _id: &str, _messages: &[String]) -> Result<String> {
        self.started.open();
        self.release.wait(&self.unblock);
        Ok("Original title".to_string())
    }
}

/// Go `failingTitleRuntime` (title_generator_test.go:114): mockRuntime +
/// failing `UpdateSessionTitle` + a RunStream that emits StreamStarted
/// (when configured) and closes. DEVIATION (ledger): Go embeds mockRuntime;
/// the Rust wrapper delegates the frozen trait's required surface to an
/// inner MockRuntime.
struct FailingTitleRuntime {
    inner: MockRuntime,
    /// Go `failingTitleRuntime.updateErr` (presence only — the message is
    /// not asserted; "save failed" mirrors the Go test's error).
    update_err: bool,
    /// Go `failingTitleRuntime.streamStart`.
    stream_start: bool,
}

#[async_trait]
impl Runtime for FailingTitleRuntime {
    fn current_agent_info(&self, ctx: &Context) -> CurrentAgentInfo {
        self.inner.current_agent_info(ctx)
    }
    fn current_agent_name(&self, ctx: &Context) -> String {
        self.inner.current_agent_name(ctx)
    }
    fn set_current_agent(&self, ctx: &Context, agent_name: &str) -> Result<()> {
        self.inner.set_current_agent(ctx, agent_name)
    }
    async fn current_agent_tools(&self, ctx: &Context) -> Result<Vec<Tool>> {
        self.inner.current_agent_tools(ctx).await
    }
    async fn restart_toolset(&self, ctx: &Context, name: &str) -> Result<()> {
        self.inner.restart_toolset(ctx, name).await
    }
    async fn emit_startup_info(&self, ctx: &Context, sess: &SharedSession, events: &EventSink) {
        self.inner.emit_startup_info(ctx, sess, events).await
    }
    fn emit_agent_info(&self, ctx: &Context, events: &EventSink) {
        self.inner.emit_agent_info(ctx, events)
    }
    fn reset_startup_info(&self) {
        self.inner.reset_startup_info()
    }
    fn run_stream(&self, _ctx: &Context, sess: SharedSession) -> mpsc::UnboundedReceiver<Event> {
        // Go: `ch := make(chan runtime.Event, 2)`; optional StreamStarted;
        // close(ch).
        let (tx, rx) = mpsc::unbounded_channel();
        if self.stream_start {
            let id = sess.read().expect("session lock poisoned").id.clone();
            let _ = tx.send(Event::stream_started(&id, "root"));
        }
        drop(tx);
        rx
    }
    async fn run(&self, ctx: &Context, sess: SharedSession) -> Result<Vec<Message>> {
        self.inner.run(ctx, sess).await
    }
    fn resume(&self, ctx: &Context, req: ResumeRequest) {
        self.inner.resume(ctx, req)
    }
    fn resume_elicitation(
        &self,
        ctx: &Context,
        action: ElicitationAction,
        content: serde_json::Map<String, serde_json::Value>,
        elicitation_id: Option<&str>,
    ) -> Result<()> {
        self.inner
            .resume_elicitation(ctx, action, content, elicitation_id)
    }
    fn session_store(&self) -> Arc<dyn Store> {
        self.inner.session_store()
    }
    async fn summarize(
        &self,
        ctx: &Context,
        sess: &SharedSession,
        additional_prompt: &str,
        events: &EventSink,
    ) {
        self.inner
            .summarize(ctx, sess, additional_prompt, events)
            .await
    }
    async fn update_session_title(
        &self,
        ctx: &Context,
        sess: &SharedSession,
        title: &str,
    ) -> Result<()> {
        // Go: `if r.updateErr != nil { return r.updateErr }` — otherwise the
        // embedded mock applies the title.
        if self.update_err {
            return Err(Error::Other(anyhow::anyhow!("save failed")));
        }
        self.inner.update_session_title(ctx, sess, title).await
    }
}

/// Go `failingAutoStore` (title_generator_test.go:137): UpdateTitleState
/// fails ("sqlite busy"). DEVIATIONS (ledger): Go delegates the rest of the
/// Store surface to an embedded InMemorySessionStore; the port fails every
/// method — the test only ever reaches UpdateTitleState (the claim) and the
/// failure surfaces identically. `gate` delays the failing write so the
/// StreamStarted forward lands first deterministically (Go's synctest
/// guarantees that ordering by monopolizing the Run goroutine; real threads
/// need a seam).
struct FailingAutoStore {
    gate: Arc<Gate>,
    unblock: CancellationToken,
}

fn store_failed() -> Error {
    Error::Other(anyhow::anyhow!("store failed"))
}

#[async_trait]
impl Store for FailingAutoStore {
    async fn add_session(&self, _s: &Session) -> Result<()> {
        Err(store_failed())
    }
    async fn get_session(&self, _id: &str) -> Result<Session> {
        Err(store_failed())
    }
    async fn get_sessions(&self) -> Result<Vec<Session>> {
        Err(store_failed())
    }
    async fn get_session_summaries(&self) -> Result<Vec<Summary>> {
        Err(store_failed())
    }
    async fn delete_session(&self, _id: &str) -> Result<()> {
        Err(store_failed())
    }
    async fn update_session(&self, _s: &Session) -> Result<()> {
        Err(store_failed())
    }
    async fn set_session_starred(&self, _id: &str, _starred: bool) -> Result<()> {
        Err(store_failed())
    }
    async fn add_message(&self, _session_id: &str, _msg: &Message) -> Result<i64> {
        Err(store_failed())
    }
    async fn update_message(
        &self,
        _session_id: &str,
        _message_id: i64,
        _msg: &Message,
    ) -> Result<()> {
        Err(store_failed())
    }
    async fn add_sub_session(&self, _parent_id: &str, _sub: &Session) -> Result<()> {
        Err(store_failed())
    }
    async fn add_summary(&self, _session_id: &str, _item: &Item) -> Result<()> {
        Err(store_failed())
    }
    async fn add_evaluation(
        &self,
        _session_id: &str,
        _e: &ruagent_runtime::session::Evaluation,
    ) -> Result<()> {
        Err(store_failed())
    }
    async fn persist_compaction(
        &self,
        _s: &Session,
        _input: i64,
        _output: i64,
        _item: &Item,
    ) -> Result<()> {
        Err(store_failed())
    }
    async fn add_error(&self, _session_id: &str, _e: &SessionError) -> Result<()> {
        Err(store_failed())
    }
    async fn add_termination(&self, _session_id: &str, _t: &Termination) -> Result<()> {
        Err(store_failed())
    }
    async fn update_session_tokens(
        &self,
        _session_id: &str,
        _input: i64,
        _output: i64,
        _cost: f64,
    ) -> Result<()> {
        Err(store_failed())
    }
    async fn update_session_title(&self, _session_id: &str, _title: &str) -> Result<()> {
        Err(store_failed())
    }
    async fn update_title_state(
        &self,
        _id: &str,
        _origin: &str,
        _change: TitleChange,
    ) -> Result<(TitleState, bool)> {
        self.gate.wait(&self.unblock);
        Err(Error::Other(anyhow::anyhow!("sqlite busy")))
    }
}

/// Seeds the session row into `store`. DEVIATION (ledger): Go's
/// `mockRuntime{}` carries a NIL store (memory-only persistence); the Rust
/// Runtime always exposes a store and the stores require the row.
fn seed_store(store: &Arc<dyn Store>, sess: &SharedSession) {
    let snapshot = sess.read().expect("session lock poisoned").clone();
    block(store.add_session(&snapshot)).expect("seed the session into the store");
}

/// Port of Go `TestApp_TitleRefinementAndManualSupersession`
/// (title_generator_test.go:147): the initial auto title lands on turn 1,
/// the one-time refinement fires on turn 3 (the refinement threshold), and
/// never again. DEVIATION (ledger): Go's synctest.Wait quiescence becomes
/// bounded waits; turn 2's "no refinement yet" assertion is backed by the
/// turn-3/turn-4 catches (Go monopolizes the bubble; Rust has real threads).
#[test]
fn app_title_refinement_and_manual_supersession() {
    let ctx = Context::background();
    let store: Arc<dyn Store> = Arc::new(InMemorySessionStore::new());
    let sess = test_session();
    seed_store(&store, &sess);
    let gen = Arc::new(ScriptedTitleGen {
        gen_fn: Some(Arc::new(|_, _, _| Ok("Initial Auto".to_string()))),
        refine_fn: Some(Arc::new(|_, _, _, _| {
            Ok(("Refined Auto".to_string(), true))
        })),
        refine_calls: AtomicUsize::new(0),
    });
    let gen_concrete: Arc<ScriptedTitleGen> = Arc::clone(&gen);
    let app = App::new(
        &ctx,
        Arc::new(MockRuntime::new().with_store(Arc::clone(&store))),
        Arc::clone(&sess),
        vec![Opt::with_title_generator(gen_concrete)],
    );

    // Go: Turn 1 -> initial auto title.
    app.run(&ctx, "hello 1", &[]);
    wait_until(
        || sess.read().expect("session lock poisoned").title_snapshot() == "Initial Auto",
        "the initial auto title",
    );
    // Go: assert.Equal(t, session.TitleSourceAuto, sess.TitleState().Source)
    assert_eq!(
        sess.read()
            .expect("session lock poisoned")
            .title_state()
            .source,
        TitleSource::Auto
    );

    // Go: Turn 2 -> no refinement yet.
    app.run(&ctx, "hello 2", &[]);
    wait_until(
        || {
            sess.read()
                .expect("session lock poisoned")
                .get_all_messages()
                .len()
                == 2
        },
        "turn 2's message",
    );
    assert_eq!(
        gen.refine_calls.load(Ordering::SeqCst),
        0,
        "turn 2 must not refine"
    );

    // Go: Turn 3 -> one-time refinement.
    app.run(&ctx, "hello 3", &[]);
    wait_until(
        || {
            gen.refine_calls.load(Ordering::SeqCst) == 1
                && sess.read().expect("session lock poisoned").title_snapshot() == "Refined Auto"
        },
        "the one-time refinement",
    );
    // Go: assert.True(t, sess.TitleState().Refined)
    assert!(
        sess.read()
            .expect("session lock poisoned")
            .title_state()
            .refined,
        "the refinement must be marked"
    );

    // Go: Turn 4 -> no second refinement.
    app.run(&ctx, "hello 4", &[]);
    wait_until(
        || {
            sess.read()
                .expect("session lock poisoned")
                .get_all_messages()
                .len()
                == 4
        },
        "turn 4's message",
    );
    assert_eq!(
        gen.refine_calls.load(Ordering::SeqCst),
        1,
        "turn 4 must not refine again"
    );

    ctx.cancel.cancel();
}

/// Port of Go `TestApp_RefinesWhenInitialTitleLandsAfterRefinementTurn`
/// (title_generator_test.go:188): a session seeded with two turns refines
/// immediately on the third — the initial generation lands and the tail
/// refine hook chains the refinement within the same run.
#[test]
fn app_refines_when_initial_title_lands_after_refinement_turn() {
    let ctx = Context::background();
    let store: Arc<dyn Store> = Arc::new(InMemorySessionStore::new());
    let sess = test_session();
    {
        let mut guard = sess.write().expect("session lock poisoned");
        guard.add_message(Message::user("hello 1"));
        guard.add_message(Message::user("hello 2"));
    }
    seed_store(&store, &sess);
    let gen = Arc::new(ScriptedTitleGen {
        gen_fn: Some(Arc::new(|_, _, _| Ok("Initial Auto".to_string()))),
        refine_fn: Some(Arc::new(|_, _, _, _| {
            Ok(("Refined Auto".to_string(), true))
        })),
        refine_calls: AtomicUsize::new(0),
    });
    let gen_concrete: Arc<ScriptedTitleGen> = Arc::clone(&gen);
    let app = App::new(
        &ctx,
        Arc::new(MockRuntime::new().with_store(Arc::clone(&store))),
        Arc::clone(&sess),
        vec![Opt::with_title_generator(gen_concrete)],
    );

    // Go: app.Run(t.Context(), func() {}, "hello 3", nil)
    app.run(&ctx, "hello 3", &[]);
    wait_until(
        || {
            gen.refine_calls.load(Ordering::SeqCst) == 1
                && sess.read().expect("session lock poisoned").title_snapshot() == "Refined Auto"
        },
        "the chained refinement",
    );

    ctx.cancel.cancel();
}

/// Port of Go `TestApp_FailedManualSavePreservesJobAndFailedPersistClearsSpinner`
/// (title_generator_test.go:210): (1) a failed manual save must not cancel
/// the running auto job; (2) a failed initial claim emits a spinner-clear
/// title event after StreamStarted without ever calling the generator.
/// DEVIATIONS (ledger): part 1's session is seeded (Go's nil-store mock is
/// memory-only); part 2's failing store fails every Store method (Go
/// delegates the rest — the test only reaches the claim); the
/// StreamStarted-before-claim-failure ordering Go gets from synctest becomes
/// a gate seam.
#[test]
fn app_failed_manual_save_preserves_job_and_failed_persist_clears_spinner() {
    // Go: Failed manual save must not cancel the running job.
    let ctx = Context::background();
    let started = Gate::new();
    let release = Gate::new();
    let started_job = Arc::clone(&started);
    let release_job = Arc::clone(&release);
    let gen = Arc::new(ScriptedTitleGen {
        gen_fn: Some(Arc::new(move |ctx: &Context, _: &str, _: &[String]| {
            started_job.open();
            release_job.wait(&ctx.cancel);
            // Go: `select { case <-release: return "Auto Winner", nil;
            // case <-ctx.Done(): return "", ctx.Err() }`
            if ctx.is_cancelled() && !release_job.is_open() {
                Err(Error::Other(anyhow::anyhow!("context canceled")))
            } else {
                Ok("Auto Winner".to_string())
            }
        })),
        refine_fn: None,
        refine_calls: AtomicUsize::new(0),
    });
    let gen_concrete: Arc<ScriptedTitleGen> = Arc::clone(&gen);
    let store: Arc<dyn Store> = Arc::new(InMemorySessionStore::new());
    let sess = test_session();
    seed_store(&store, &sess);
    let app = App::new(
        &ctx,
        Arc::new(FailingTitleRuntime {
            inner: MockRuntime::new().with_store(Arc::clone(&store)),
            update_err: true,
            stream_start: true,
        }),
        Arc::clone(&sess),
        vec![Opt::with_title_generator(gen_concrete)],
    );
    // Go: app.Run(t.Context(), func() {}, "first", nil)
    app.run(&ctx, "first", &[]);
    // Go: <-started
    wait_until(|| started.is_open(), "the title job to start");
    // Go: require.Error(t, app.UpdateSessionTitle(t.Context(), "Manual Attempt"))
    let err = app
        .update_session_title(&ctx, "Manual Attempt")
        .expect_err("the failing runtime must refuse the save");
    assert!(
        err.to_string().contains("save failed"),
        "unexpected error: {err}"
    );
    // Go: assert.True(t, app.IsTitleGenerating())
    assert!(
        app.is_title_generating(),
        "a failed manual save must not cancel the running job"
    );
    // Go: close(release); synctest.Wait()
    release.open();
    wait_until(
        || {
            !app.is_title_generating()
                && sess.read().expect("session lock poisoned").title_snapshot() == "Auto Winner"
        },
        "the auto job to finish",
    );
    // Go: assert.Equal(t, "Auto Winner", sess.TitleSnapshot())
    assert_eq!(
        sess.read().expect("session lock poisoned").title_snapshot(),
        "Auto Winner"
    );
    // Go: assert.False(t, app.IsTitleGenerating())
    assert!(!app.is_title_generating());

    // Go: Initial persistence failure must emit a spinner-clear event
    // after StreamStartedEvent.
    let gate = Gate::new();
    let unblock = CancellationToken::new();
    let bad_store = FailingAutoStore {
        gate: Arc::clone(&gate),
        unblock: unblock.clone(),
    };
    let sess2 = test_session();
    let gen2 = Arc::new(RecordingTitleGenerator {
        title: "Won't Persist".to_string(),
        err: None,
        calls: AtomicUsize::new(0),
        id: Mutex::new(String::new()),
        messages: Mutex::new(Vec::new()),
    });
    let gen2_concrete: Arc<RecordingTitleGenerator> = Arc::clone(&gen2);
    let app2 = App::new(
        &ctx,
        Arc::new(FailingTitleRuntime {
            inner: MockRuntime::new().with_store(Arc::new(bad_store)),
            update_err: false,
            stream_start: true,
        }),
        Arc::clone(&sess2),
        vec![Opt::with_title_generator(gen2_concrete)],
    );
    // Go: app2.Run(t.Context(), func() {}, "hello", nil)
    app2.run(&ctx, "hello", &[]);
    // Go drains app2.events after synctest.Wait; the port drains the bus,
    // opening the gate once StreamStarted lands (Go's ordering guarantee).
    let mut seen: Vec<String> = Vec::new();
    let deadline = Instant::now() + Duration::from_secs(5);
    while Instant::now() < deadline && !seen.iter().any(|s| s == "title:") {
        let Some(stamped) = app2.bus_recv(Duration::from_millis(50)) else {
            continue;
        };
        match stamped.event {
            Event::StreamStarted { .. } => seen.push("start".to_string()),
            Event::SessionTitle { title, .. } => seen.push(format!("title:{title}")),
            _ => {}
        }
        if seen.iter().any(|s| s == "start") && !gate.is_open() {
            gate.open();
        }
    }
    // Go: assert.Zero(t, gen2.calls)
    assert_eq!(
        gen2.calls.load(Ordering::SeqCst),
        0,
        "a failed claim must skip the generator"
    );
    // Go: require.Contains(t, seen, "start")
    assert!(
        seen.iter().any(|s| s == "start"),
        "StreamStarted must forward: {seen:?}"
    );
    // Go: assert.Equal(t, "title:", seen[len(seen)-1])
    assert_eq!(
        seen.last().map(String::as_str),
        Some("title:"),
        "the spinner-clear event lands last: {seen:?}"
    );

    unblock.cancel();
    ctx.cancel.cancel();
}

/// Port of Go `TestApp_RegenerateRespectsConcurrentManualEdit`
/// (title_generator_test.go:272): a successful manual edit supersedes an
/// in-flight /title regeneration — the stale result never lands.
#[test]
fn app_regenerate_respects_concurrent_manual_edit() {
    let ctx = Context::background();
    let store: Arc<dyn Store> = Arc::new(InMemorySessionStore::new());
    let sess = test_session();
    sess.write()
        .expect("session lock poisoned")
        .add_message(Message::user("hello"));
    seed_store(&store, &sess);
    let started = Gate::new();
    let release = Gate::new();
    let started_job = Arc::clone(&started);
    let release_job = Arc::clone(&release);
    let gen = Arc::new(ScriptedTitleGen {
        gen_fn: Some(Arc::new(move |ctx: &Context, _: &str, _: &[String]| {
            started_job.open();
            release_job.wait(&ctx.cancel);
            // Go: select on release / ctx.Done (the superseded job's cancel).
            if ctx.is_cancelled() && !release_job.is_open() {
                Err(Error::Other(anyhow::anyhow!("context canceled")))
            } else {
                Ok("Stale Regen".to_string())
            }
        })),
        refine_fn: None,
        refine_calls: AtomicUsize::new(0),
    });
    let gen_concrete: Arc<ScriptedTitleGen> = Arc::clone(&gen);
    let app = App::new(
        &ctx,
        Arc::new(MockRuntime::new().with_store(Arc::clone(&store))),
        Arc::clone(&sess),
        vec![Opt::with_title_generator(gen_concrete)],
    );
    // Go: require.NoError(t, app.RegenerateSessionTitle(t.Context()))
    app.regenerate_session_title(&ctx)
        .expect("regenerate must be accepted");
    // Go: <-started
    wait_until(|| started.is_open(), "the regeneration to start");
    // Go: Manual edit succeeds and cancels/supersedes /title regeneration.
    app.update_session_title(&ctx, "User Chosen")
        .expect("the manual edit must succeed");
    // Go: close(release); synctest.Wait()
    release.open();
    wait_until(
        || sess.read().expect("session lock poisoned").title_snapshot() == "User Chosen",
        "the manual title to hold",
    );
    // Go: assert.Equal(t, "User Chosen", sess.TitleSnapshot())
    assert_eq!(
        sess.read().expect("session lock poisoned").title_snapshot(),
        "User Chosen"
    );

    ctx.cancel.cancel();
}

/// Port of Go `TestRegenerateReplacesAutoJob` (title_generator_test.go:306):
/// a manual regeneration supersedes a running auto job — the superseded job
/// persists nothing and emits nothing; the manual result lands carrying the
/// auto claim's attempt count.
#[test]
fn app_regenerate_replaces_auto_job() {
    let ctx = Context::background();
    let sess = test_session();
    sess.write()
        .expect("session lock poisoned")
        .add_message(Message::user("hello"));
    let store: Arc<dyn Store> = Arc::new(InMemorySessionStore::new());
    seed_store(&store, &sess);
    let auto = Gate::new();
    let manual = Gate::new();
    let auto_unblock = CancellationToken::new();
    let manual_unblock = CancellationToken::new();
    let calls = Arc::new(AtomicUsize::new(0));
    let calls_job = Arc::clone(&calls);
    let auto_job = Arc::clone(&auto);
    let manual_job = Arc::clone(&manual);
    let auto_unblock_job = auto_unblock.clone();
    let manual_unblock_job = manual_unblock.clone();
    let gen = Arc::new(ScriptedTitleGen {
        gen_fn: Some(Arc::new(move |_: &Context, _: &str, _: &[String]| {
            // Go: calls++; call 1 waits on `auto`, call 2 waits on `manual`.
            if calls_job.fetch_add(1, Ordering::SeqCst) == 0 {
                auto_job.wait(&auto_unblock_job);
                Ok("Superseded".to_string())
            } else {
                manual_job.wait(&manual_unblock_job);
                Ok("Requested".to_string())
            }
        })),
        refine_fn: None,
        refine_calls: AtomicUsize::new(0),
    });
    let gen_concrete: Arc<ScriptedTitleGen> = Arc::clone(&gen);
    let app = App::new(
        &ctx,
        Arc::new(MockRuntime::new().with_store(Arc::clone(&store))),
        Arc::clone(&sess),
        vec![Opt::with_title_generator(gen_concrete)],
    );
    // Go: app.maybeStartAutoTitle(ctx, sess)
    app.maybe_start_auto_title(&ctx, &sess);
    // Go: synctest.Wait() — the auto job claims before generating.
    wait_until(
        || calls.load(Ordering::SeqCst) == 1,
        "the auto job to claim",
    );
    // Go: require.NoError(t, app.RegenerateSessionTitle(ctx))
    app.regenerate_session_title(&ctx)
        .expect("regenerate must be accepted");
    wait_until(
        || calls.load(Ordering::SeqCst) == 2,
        "the manual job to start",
    );
    // Go: close(auto); synctest.Wait()
    auto.open();
    // Go: assert.True(t, app.IsTitleGenerating())
    assert!(app.is_title_generating(), "the manual job must still run");
    // Go: assert.Empty(t, app.events)
    assert!(
        app.bus_recv(Duration::from_millis(50)).is_none(),
        "the superseded job must emit nothing"
    );
    // Go: assert.Empty(t, sess.TitleSnapshot())
    assert!(
        sess.read()
            .expect("session lock poisoned")
            .title_snapshot()
            .is_empty(),
        "the superseded job must persist nothing"
    );
    // Go: close(manual); synctest.Wait()
    manual.open();
    wait_until(|| !app.is_title_generating(), "the manual job to finish");
    // Go: assert.False(t, app.IsTitleGenerating())
    assert!(!app.is_title_generating());
    // Go: the stored state carries the manual title + the claim's attempt count.
    let stored = block(store.get_session(&sess.read().expect("session lock poisoned").id.clone()))
        .expect("the session must be stored");
    let want = TitleState {
        title: "Requested".to_string(),
        source: TitleSource::Manual,
        version: 1,
        auto_attempts: 1,
        refined: false,
    };
    assert_eq!(stored.title_state(), want, "the stored title state");
    // Go: assert.Equal(t, stored.TitleState(), sess.TitleState())
    assert_eq!(
        sess.read().expect("session lock poisoned").title_state(),
        stored.title_state()
    );

    auto_unblock.cancel();
    manual_unblock.cancel();
    ctx.cancel.cancel();
}

/// Port of Go `TestGenerateTitleKeepsOriginalSession`
/// (session_lifecycle_test.go:224): a title job started on the old session
/// persists to the old session and emits for it even after ReplaceSession
/// swapped the App's session. DEVIATIONS (ledger): Go builds `&App{}` with
/// a raw events channel; the port uses `App::new` + `bus_recv` (the same
/// observation point). Go's nil store becomes the seeded store (the
/// contract-test deviation).
#[test]
fn generate_title_keeps_original_session() {
    let ctx = Context::background();
    let generator_started = Gate::new();
    let generator_release = Gate::new();
    let unblock = CancellationToken::new();
    let gen = Arc::new(BlockingTitleGenerator {
        started: Arc::clone(&generator_started),
        release: Arc::clone(&generator_release),
        unblock: unblock.clone(),
    });
    let store: Arc<dyn Store> = Arc::new(InMemorySessionStore::new());
    let old_session = test_session();
    old_session
        .write()
        .expect("session lock poisoned")
        .add_message(Message::user("hello"));
    seed_store(&store, &old_session);
    let gen_concrete: Arc<BlockingTitleGenerator> = Arc::clone(&gen);
    let app = App::new(
        &ctx,
        Arc::new(MockRuntime::new().with_store(Arc::clone(&store))),
        Arc::clone(&old_session),
        vec![Opt::with_title_generator(gen_concrete)],
    );
    // Go: app.maybeStartAutoTitle(t.Context(), oldSession)
    app.maybe_start_auto_title(&ctx, &old_session);
    // Go: <-generator.started
    wait_until(|| generator_started.is_open(), "the generator to start");
    let new_session = test_session();
    // Go: app.ReplaceSession(t.Context(), newSession)
    app.replace_session(&ctx, Arc::clone(&new_session));
    // Go: close(generator.release); synctest.Wait()
    generator_release.open();
    wait_until(
        || {
            old_session
                .read()
                .expect("session lock poisoned")
                .title_snapshot()
                == "Original title"
        },
        "the title job to finish",
    );
    // Go: assert.Equal(t, "Original title", oldSession.TitleSnapshot())
    assert_eq!(
        old_session
            .read()
            .expect("session lock poisoned")
            .title_snapshot(),
        "Original title"
    );
    // Go: assert.Empty(t, newSession.TitleSnapshot())
    assert!(
        new_session
            .read()
            .expect("session lock poisoned")
            .title_snapshot()
            .is_empty(),
        "the new session must stay untouched"
    );
    // Go: titleEvent := <-app.events; assert.Equal(t, oldSession.ID, titleEvent.SessionID)
    let old_id = old_session
        .read()
        .expect("session lock poisoned")
        .id
        .clone();
    let mut title_event = None;
    let deadline = Instant::now() + Duration::from_secs(2);
    while title_event.is_none() && Instant::now() < deadline {
        let Some(stamped) = app.bus_recv(Duration::from_millis(100)) else {
            continue;
        };
        if let Event::SessionTitle {
            session_id, title, ..
        } = stamped.event
        {
            title_event = Some((session_id, title));
        }
    }
    let (event_session, _) = title_event.expect("the SessionTitle event must be emitted");
    assert_eq!(
        event_session, old_id,
        "the event must carry the original session"
    );

    unblock.cancel();
    ctx.cancel.cancel();
}
