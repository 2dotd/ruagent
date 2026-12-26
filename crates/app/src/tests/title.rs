//! Ports of the title-contract cases from Go
//! `pkg/app/title_generator_test.go` (`TestTitleGeneratorContract`,
//! `TestNilTitleGenerator`). Ledger: `docs/port/app.md` (test map).

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use async_trait::async_trait;
use ruagent_core::context::Context;
use ruagent_core::{Error, Result};
use ruagent_runtime::runtime::Event;
use ruagent_runtime::session::store::{InMemorySessionStore, Store};
use ruagent_runtime::session::Message;
use ruagent_runtime::sessiontitle::{Generator, Source};

use crate::app::{App, Opt};
use crate::mock::MockRuntime;

use crate::tests::support::{test_session, wait_until};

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
