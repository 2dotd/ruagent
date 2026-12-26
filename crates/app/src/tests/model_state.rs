//! Ports of docker-agent `pkg/app/model_state_test.go`
//! (`TestAppModelStateSwitching`, `TestAppModelStateRejectedSwitch`,
//! `TestAppModelStateConcurrentReaders`). Ledger: `docs/port/app.md`.
//!
//! Go's `modelStateRuntime` (mockRuntime + `SupportsModelSwitching`/
//! `SetAgentModel` overrides) collapses into the shared `MockRuntime`'s
//! `model_state`/`with_store` builders (ledger DEVIATIONS). Go's
//! `sync.WaitGroup` + start channel become a `Barrier`; Go's direct
//! `store.GetSession`/`UpdateSession` calls are async in Rust, so the tests
//! drive them on a dedicated current-thread runtime.

use std::sync::{Arc, Barrier};

use ruagent_core::context::Context;
use ruagent_runtime::runtime::{unsupported, Runtime};
use ruagent_runtime::session::{store::InMemorySessionStore, store::Store, Session};

use crate::app::{App, Opt};
use crate::mock::MockRuntime;

/// Drives a future on a dedicated current-thread runtime (the store methods
/// are async; the App surface and these tests are synchronous).
fn block<T>(future: impl std::future::Future<Output = T>) -> T {
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("test bridge runtime");
    rt.block_on(future)
}

/// Go `TestAppModelStateSwitching`: SetCurrentAgentModel round-trips through
/// the runtime, the session overrides, custom-model history and the store,
/// and AvailableModels/TrackCurrentAgentModel reflect the current selection.
#[test]
fn app_model_state_switching() {
    let ctx = Context::background();
    let store: Arc<dyn Store> = Arc::new(InMemorySessionStore::new());
    let mut sess = Session::new();
    sess.set_agent_model_override("other", "named-model");
    let session_id = sess.id.clone();
    let rt = MockRuntime::new().model_state(None).with_store(Arc::clone(&store));
    let runtime: Arc<dyn Runtime> = Arc::new(rt);
    let app = App::new(&ctx, runtime, sess.shared(), Vec::<Opt>::new());
    let app_sess = app.session();

    for r in [
        "openai/model-a",
        "openai/model-a",
        "named-model",
        "openai/model-b",
        "",
    ] {
        app.set_current_agent_model(&ctx, r).expect("set model");
        assert_eq!(app.current_agent_model(&ctx), r);
        let (overrides, custom) = app_sess
            .read()
            .expect("session lock poisoned")
            .model_state_snapshot();
        assert_eq!(
            overrides.get("other").map(String::as_str),
            Some("named-model")
        );
        if r.is_empty() {
            assert!(!overrides.contains_key("mock"));
        } else {
            assert_eq!(overrides.get("mock").map(String::as_str), Some(r));
        }
        // Go: the persisted session carries the same model state.
        let persisted = block(store.get_session(&session_id)).expect("get session");
        let (persisted_overrides, persisted_custom) = persisted.model_state_snapshot();
        assert_eq!(overrides, persisted_overrides);
        assert_eq!(custom, persisted_custom);
    }
    let (_overrides, custom) = app_sess
        .read()
        .expect("session lock poisoned")
        .model_state_snapshot();
    assert_eq!(
        custom,
        vec!["openai/model-a".to_string(), "openai/model-b".to_string()]
    );

    let models = app.available_models(&ctx);
    assert_eq!(models.len(), 2);
    assert!(!models[0].is_current);
    assert!(!models[1].is_current);

    app.set_current_agent_model(&ctx, "openai/model-b")
        .expect("set model");
    let models = app.available_models(&ctx);
    assert_eq!(models.len(), 2);
    assert!(!models[0].is_current);
    assert!(models[1].is_current);

    app.track_current_agent_model("tracked");
    assert_eq!(app.current_agent_model(&ctx), "tracked");
}

/// Go `TestAppModelStateRejectedSwitch`: a rejected SetAgentModel leaves the
/// session's model state untouched (both a plain error and
/// `runtime.ErrUnsupported`).
#[test]
fn app_model_state_rejected_switch() {
    let errors = [
        ruagent_core::Error::Other(anyhow::anyhow!("invalid model")),
        unsupported(),
    ];
    for err in errors {
        let name = err.to_string();
        let ctx = Context::background();
        let mut sess = Session::new();
        sess.set_agent_model_override("mock", "openai/original");
        let rt = MockRuntime::new().model_state(Some(err));
        let runtime: Arc<dyn Runtime> = Arc::new(rt);
        let app = App::new(&ctx, runtime, sess.shared(), Vec::<Opt>::new());

        assert!(
            app.set_current_agent_model(&ctx, "openai/rejected").is_err(),
            "{name}: the rejected switch must surface an error"
        );
        let (overrides, custom) = app
            .session()
            .read()
            .expect("session lock poisoned")
            .model_state_snapshot();
        assert_eq!(
            overrides.get("mock").map(String::as_str),
            Some("openai/original"),
            "{name}: the override must stay untouched"
        );
        assert_eq!(
            custom,
            vec!["openai/original".to_string()],
            "{name}: the custom-model history must stay untouched"
        );
    }
}

/// Go `TestAppModelStateConcurrentReaders`: a persistence reader
/// (store.UpdateSession) or a model picker (AvailableModels) hammers the
/// session concurrently with SetCurrentAgentModel; the final state must be
/// consistent (empty overrides, custom history intact).
#[test]
fn app_model_state_concurrent_readers() {
    for reader in ["persistence", "model picker"] {
        let ctx = Context::background();
        let store: Arc<dyn Store> = Arc::new(InMemorySessionStore::new());
        let rt = MockRuntime::new().model_state(None).with_store(Arc::clone(&store));
        let runtime: Arc<dyn Runtime> = Arc::new(rt);
        let app = App::new(&ctx, runtime, Session::new().shared(), Vec::<Opt>::new());

        // Go: start channel + WaitGroup; the Barrier releases both sides
        // together so the reads genuinely overlap the writes.
        let barrier = Arc::new(Barrier::new(2));
        let reader_barrier = Arc::clone(&barrier);
        let reader_app = if reader == "model picker" {
            Some(Arc::clone(&app))
        } else {
            None
        };
        let reader_session = app.session();
        let reader_store = Arc::clone(&store);
        let reader_ctx = ctx.clone();
        let handle = std::thread::Builder::new()
            .name("model-state-reader".into())
            .spawn(move || {
                reader_barrier.wait();
                for _ in 0..200 {
                    if reader == "persistence" {
                        // Go: store.UpdateSession(ctx, sess) on the live
                        // session; the Rust store API takes &Session, so the
                        // read guard is held across the call.
                        let guard = reader_session.read().expect("session lock poisoned");
                        block(reader_store.update_session(&guard)).expect("update session");
                    } else {
                        let app = reader_app.as_ref().expect("picker app");
                        let _ = app.available_models(&reader_ctx);
                    }
                }
            })
            .expect("spawn reader thread");

        barrier.wait();
        for _ in 0..200 {
            for r in ["openai/model-a", "openai/model-b", ""] {
                app.set_current_agent_model(&ctx, r).expect("set model");
            }
        }
        handle.join().expect("reader thread panicked");

        let (overrides, custom) = app
            .session()
            .read()
            .expect("session lock poisoned")
            .model_state_snapshot();
        assert!(overrides.is_empty(), "{reader}: overrides must be cleared");
        assert_eq!(
            custom,
            vec!["openai/model-a".to_string(), "openai/model-b".to_string()],
            "{reader}: the custom-model history must survive the race"
        );
    }
}