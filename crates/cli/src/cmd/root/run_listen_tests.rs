//! Port of `cmd/root/run_listen_test.go` (5 Go tests).
//!
//! Adaptations (documented in `docs/port/cli.md`):
//! - Go test 1 asserts the recall lands as a TUI `SendMsg` through the App's
//!   injector; `app::App::inject_user_message` is pending (app ledger PENDING
//!   #6), so the port asserts the recall routes through the session manager's
//!   follow-up injector instead — the same hop the App injector sits on.
//! - Go test 3's `WaitSessionAttached` assertion is skipped (the server crate
//!   has not ported that method).
//! - Go test 5 drives the real TUI supervisor + session spawner; those are not
//!   ported, so the port exercises the same lifecycle substance (per-session
//!   detach from the serving manager, last detach releases the manager, tab
//!   close is not session delete) by attaching a second session through the
//!   manager directly.

use std::sync::{Arc, Mutex};
use std::time::Duration;

use ruagent_configload::config::RuntimeConfig;
use ruagent_core::Context;
use ruagent_runtime::agent::Agent;
use ruagent_runtime::runtime::{LocalRuntime, QueuedMessage};
use ruagent_runtime::session::store::{InMemorySessionStore, Store};
use ruagent_runtime::session::Session;
use ruagent_runtime::team::Team;
use ruagent_server::session_manager::SessionManager;
use ruagent_support::runregistry::Registry;

use super::{start_session_coordinator, CoordinatorWiring, LocalRuntimeServer};
use crate::runner::printer::Printer;

fn test_team() -> Team {
    // The runtime builder requires a valid model on the default agent
    // (Go's fixture stubs the model surface; here a FakeProvider stands in).
    let prov = ruagent_runtime::testutil::FakeProvider::new("test/mock-model");
    Team::new(vec![Agent::builder("root", "").with_model(prov).build()])
}

/// Go `recallRuntime` over the real [`LocalRuntime`]: the fixture runtime the
/// coordinator attaches. The Go fake stubs the embedder surface; the real
/// LocalRuntime carries it (recall routing included).
struct Fixture {
    rt: Arc<LocalRuntime>,
    sess: Session,
}

async fn fixture() -> Fixture {
    let store: Arc<dyn Store> = Arc::new(InMemorySessionStore::new());
    let sess = Session::new();
    store.add_session(&sess).await.unwrap();
    let rt = Arc::new(
        LocalRuntime::builder(test_team())
            .with_session_store(Arc::clone(&store))
            .build()
            .unwrap(),
    );
    Fixture { rt, sess }
}

/// Go `testListenFlags`: control-plane flags with an isolated run registry —
/// the listener writes a discovery record under the data dir, and tests must
/// never advertise a fake live run (or leave a stale record) in the real one.
fn test_listen_flags(dir: &std::path::Path) -> (CoordinatorWiring, Arc<Registry>) {
    let registry = Arc::new(Registry::new(dir.to_path_buf()));
    let wiring = CoordinatorWiring {
        listen_addr: "127.0.0.1:0".into(),
        run_config: RuntimeConfig::default(),
        working_dir_root: String::new(),
        agent_name: String::new(),
        run_registry: Some(Arc::clone(&registry)),
    };
    (wiring, registry)
}

fn plain_wiring() -> CoordinatorWiring {
    CoordinatorWiring {
        listen_addr: String::new(),
        run_config: RuntimeConfig::default(),
        ..Default::default()
    }
}

/// Go `activeSessionIDs`: snapshots the control plane's active session IDs.
async fn active_session_ids(sm: &SessionManager) -> Vec<String> {
    let mut ids: Vec<String> = sm
        .get_active_sessions()
        .await
        .iter()
        .map(|s| s.id.clone())
        .collect();
    ids.sort();
    ids
}

/// Go `require.Eventually` / `assert.Eventually` for the async teardown.
async fn eventually_async<F, Fut>(mut cond: F, timeout: Duration) -> bool
where
    F: FnMut() -> Fut,
    Fut: std::future::Future<Output = bool>,
{
    let deadline = tokio::time::Instant::now() + timeout;
    loop {
        if cond().await {
            return true;
        }
        if tokio::time::Instant::now() >= deadline {
            return false;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
}

// Go TestStartSessionCoordinatorWithoutListenRoutesIdleRecallToApp.
#[tokio::test(flavor = "multi_thread")]
async fn start_session_coordinator_without_listen_routes_idle_recall() {
    let ctx = Context::background();
    let fx = fixture().await;
    let sess_id = fx.sess.id.clone();

    let coordinator = start_session_coordinator(
        &ctx,
        None,
        Arc::new(LocalRuntimeServer::new(Arc::clone(&fx.rt))),
        fx.sess.shared(),
        plain_wiring(),
    )
    .await
    .unwrap();
    assert!(!coordinator.exposed());

    // Go: `require.NotNil(t, rt.recallHandler)` — the attach installed the
    // manager's recall handler on the runtime; the observable proof is the
    // routing below (the handler is private to the runtime).
    let captured = Arc::new(Mutex::new(None::<String>));
    let capture = Arc::clone(&captured);
    coordinator.session_manager().register_follow_up_injector(
        &sess_id,
        Arc::new(move |_ctx, content| {
            *capture.lock().unwrap() = Some(content);
        }),
    );

    // Go: `rt.recallHandler(ctx, runtime.QueuedMessage{Content: "background
    // job finished"})` → App receives SendMsg. Here the recall rides the
    // runtime's own recall path into the manager's injector.
    fx.rt
        .recall(
            &ctx,
            QueuedMessage {
                content: "background job finished".into(),
                ..Default::default()
            },
        )
        .unwrap();

    assert_eq!(
        captured.lock().unwrap().as_deref(),
        Some("background job finished")
    );

    coordinator.detach().await;
}

// Go TestStartSessionCoordinatorRejectsNonLocalListener.
#[tokio::test(flavor = "multi_thread")]
async fn start_session_coordinator_rejects_non_local_listener() {
    let ctx = Context::background();
    let fx = fixture().await;
    let wiring = CoordinatorWiring {
        listen_addr: "0.0.0.0:0".into(),
        ..Default::default()
    };

    let err = start_session_coordinator(
        &ctx,
        None,
        Arc::new(LocalRuntimeServer::new(Arc::clone(&fx.rt))),
        fx.sess.shared(),
        wiring,
    )
    .await
    .unwrap_err();
    // Go: require.ErrorContains(err, "require --auth-token"); Nil(opt)/Nil(detach).
    assert!(
        err.to_string().contains("require --auth-token"),
        "unexpected error: {err}"
    );
}

// Go TestStartSessionCoordinatorListenUsesIsolatedRegistry.
#[tokio::test(flavor = "multi_thread")]
async fn start_session_coordinator_listen_uses_isolated_registry() {
    let dir = tempfile::tempdir().unwrap();
    let ctx = Context::background();
    let fx = fixture().await;
    let sess_id = fx.sess.id.clone();
    let (wiring, registry) = test_listen_flags(dir.path());

    let mut sink: Vec<u8> = Vec::new();
    let mut printer = Printer::new(&mut sink, false);
    let coordinator = start_session_coordinator(
        &ctx,
        Some(&mut printer),
        Arc::new(LocalRuntimeServer::new(Arc::clone(&fx.rt))),
        fx.sess.shared(),
        wiring,
    )
    .await
    .unwrap();
    assert!(coordinator.exposed());
    assert!(
        String::from_utf8_lossy(&sink).contains("Control plane listening on 127.0.0.1:"),
        "printer output: {}",
        String::from_utf8_lossy(&sink)
    );
    assert_eq!(
        active_session_ids(&coordinator.session_manager())
            .await
            .len(),
        1
    );

    // The record was written to the injected registry.
    let records = registry.list().unwrap();
    assert_eq!(
        records.len(),
        1,
        "the listener must advertise the run in the injected registry"
    );
    assert_eq!(records[0].session_id, sess_id);

    // Go: detach() then GetActiveSessions empty (+ WaitSessionAttached false,
    // not ported in the server crate — skipped).
    coordinator.detach().await;
    assert!(
        eventually_async(
            || async {
                active_session_ids(&coordinator.session_manager())
                    .await
                    .is_empty()
            },
            Duration::from_secs(5)
        )
        .await,
        "detaching must empty the active sessions"
    );

    // Cancelling the run removes the discovery record (Go's
    // context.AfterFunc(ctx, cleanup)).
    ctx.cancel.cancel();
    assert!(
        eventually_async(
            || async {
                registry
                    .list()
                    .map(|records| records.is_empty())
                    .unwrap_or(false)
            },
            Duration::from_secs(30)
        )
        .await,
        "cancelling the run must remove the discovery record"
    );

    coordinator.cleanup_registry();
    coordinator.stop_serving();
}

// Go TestDetachOnCloseRunsDetachOnceBeforeCleanup.
#[test]
fn detach_on_close_runs_detach_once_before_cleanup() {
    let order = Arc::new(Mutex::new(Vec::<String>::new()));
    let cleanup_log = Arc::clone(&order);
    let detach_log = Arc::clone(&order);
    let cleanup = super::detach_on_close(
        move || cleanup_log.lock().unwrap().push("cleanup".into()),
        move || detach_log.lock().unwrap().push("detach".into()),
    );

    cleanup();
    cleanup();

    assert_eq!(*order.lock().unwrap(), ["detach", "cleanup"]);
}

// Go TestInitialAndSpawnedTabCloseDetachFromListenManager (adapted: no TUI
// supervisor/spawner — the second tab's session attaches through the manager
// directly).
#[tokio::test(flavor = "multi_thread")]
async fn initial_and_spawned_session_close_detach_from_listen_manager() {
    let dir = tempfile::tempdir().unwrap();
    let ctx = Context::background();
    let store: Arc<dyn Store> = Arc::new(InMemorySessionStore::new());
    let sess_a = Session::new();
    let id_a = sess_a.id.clone();
    store.add_session(&sess_a).await.unwrap();
    let sess_b = Session::new();
    let id_b = sess_b.id.clone();
    store.add_session(&sess_b).await.unwrap();
    let rt_a = Arc::new(
        LocalRuntime::builder(test_team())
            .with_session_store(Arc::clone(&store))
            .build()
            .unwrap(),
    );
    let rt_b = Arc::new(
        LocalRuntime::builder(test_team())
            .with_session_store(Arc::clone(&store))
            .build()
            .unwrap(),
    );

    let (mut wiring, _registry) = test_listen_flags(dir.path());
    wiring.agent_name = "root".into();
    let coordinator = start_session_coordinator(
        &ctx,
        None,
        Arc::new(LocalRuntimeServer::new(Arc::clone(&rt_a))),
        sess_a.shared(),
        wiring,
    )
    .await
    .unwrap();
    let sm = coordinator.session_manager();

    // The "spawned tab": a second runtime + session attached to the serving
    // manager, exactly what the spawner's tab would do.
    let attachment_b = sm
        .attach_runtime(
            &ctx,
            &id_b,
            Arc::new(LocalRuntimeServer::new(Arc::clone(&rt_b))),
            sess_b.shared(),
        )
        .await;
    let mut expected = vec![id_a.clone(), id_b.clone()];
    expected.sort();
    assert_eq!(active_session_ids(&sm).await, expected);

    // Closing the initial tab while another tab is open must detach only it.
    coordinator.detach().await;
    assert!(
        eventually_async(
            || async { active_session_ids(&sm).await == vec![id_b.clone()] },
            Duration::from_secs(5)
        )
        .await,
        "closing the initial tab must detach it and leave the spawned tab attached"
    );

    // Tab close is not session delete: the initial session is still stored.
    assert!(
        store.get_session(&id_a).await.is_ok(),
        "closing the initial tab must not delete the session"
    );

    // Closing the last tab releases the manager completely.
    attachment_b.detach().await;
    assert!(
        eventually_async(
            || async { active_session_ids(&sm).await.is_empty() },
            Duration::from_secs(5)
        )
        .await,
        "closing the spawned tab must detach it"
    );

    coordinator.cleanup_registry();
    coordinator.stop_serving();
}

// Edge case (no Go counterpart): the unix-socket listener branch. Go's
// server.Listen dispatches on the "unix://" prefix; the bound address is the
// socket path, and the discovery record advertises "http://<path>" exactly as
// Go does for "http://" + ln.Addr().String().
#[cfg(unix)]
#[tokio::test(flavor = "multi_thread")]
async fn listen_unix_socket_writes_discovery_record() {
    let dir = tempfile::tempdir().unwrap();
    let sock = dir.path().join("control.sock");
    let ctx = Context::background();
    let fx = fixture().await;
    let (mut wiring, registry) = test_listen_flags(dir.path());
    wiring.listen_addr = format!("unix://{}", sock.display());

    let coordinator = start_session_coordinator(
        &ctx,
        None,
        Arc::new(LocalRuntimeServer::new(Arc::clone(&fx.rt))),
        fx.sess.shared(),
        wiring,
    )
    .await
    .unwrap();
    assert!(coordinator.exposed());

    let records = registry.list().unwrap();
    assert_eq!(records.len(), 1);
    assert_eq!(records[0].addr, format!("http://{}", sock.display()));

    coordinator.cleanup_registry();
    coordinator.stop_serving();
}

// Edge case (no Go counterpart): a run-registry write failure must not abort
// the control plane. Go logs the warning and keeps serving; the record is
// simply absent, so there is no cleanup to schedule.
#[tokio::test(flavor = "multi_thread")]
async fn registry_write_failure_still_serves() {
    let dir = tempfile::tempdir().unwrap();
    // A Registry whose "dir" is an existing regular file: create_dir_all fails.
    let blocker = dir.path().join("not-a-dir");
    std::fs::write(&blocker, b"").unwrap();
    let registry = Arc::new(Registry::new(&blocker));

    let ctx = Context::background();
    let fx = fixture().await;
    let wiring = CoordinatorWiring {
        listen_addr: "127.0.0.1:0".into(),
        run_config: RuntimeConfig::default(),
        working_dir_root: String::new(),
        agent_name: String::new(),
        run_registry: Some(Arc::clone(&registry)),
    };

    let coordinator = start_session_coordinator(
        &ctx,
        None,
        Arc::new(LocalRuntimeServer::new(Arc::clone(&fx.rt))),
        fx.sess.shared(),
        wiring,
    )
    .await
    .unwrap();
    // The control plane is up despite the registry failure.
    assert!(coordinator.exposed());
    assert_eq!(
        active_session_ids(&coordinator.session_manager())
            .await
            .len(),
        1
    );

    coordinator.cleanup_registry();
    coordinator.stop_serving();
}
