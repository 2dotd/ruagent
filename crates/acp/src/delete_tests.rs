//! Port of docker-agent `pkg/acp/delete_test.go` (`session/delete`).
//!
//! A child of `load_tests` to share its fixtures (`LoadFixture`,
//! `CommandRuntime`, `capture_replay`). Go's `synctest.Wait()` becomes a
//! short settle sleep before `assert_pending`, or a poll for the deletion
//! slot to clear.
//!
//! Adapted / skipped (docs/port/acp.md):
//! - `TestStopJoinsDeletionStoreCall`: the Rust store takes no ctx, so
//!   Stop's cancel abandons the parked store call instead of waiting for
//!   it; the outcome (Canceled, history kept, Stop ok) is asserted.
//! - `TestDeleteFailuresPreserveHistory/cleanup`: the sticky lifecycle
//!   cleanup error (second delete and Stop fail too) is not ported.
//! - `TestDeleteIgnoresFailedUnpersistedNewRoot` and
//!   `TestDeleteStopsClientMCPBackgroundWork` are not ported (sticky
//!   lifecycle errors; background sub-agent + client MCP helper).

use tokio::task::JoinHandle;

use super::*;
use crate::test_support::{next_response, send_request, DeletionStore, Latch};

type DeleteResult = Result<UnstableDeleteSessionResponse, RequestError>;

const SETTLE: Duration = Duration::from_millis(50);

fn delete_async(agent: &Arc<Agent>, ctx: Context, sid: &str) -> JoinHandle<DeleteResult> {
    let agent = Arc::clone(agent);
    let req = UnstableDeleteSessionRequest {
        meta: None,
        session_id: sid.to_string(),
    };
    tokio::spawn(async move { agent.unstable_delete_session(ctx, req).await })
}

async fn join<T>(handle: JoinHandle<T>) -> T {
    tokio::time::timeout(WAIT, handle)
        .await
        .expect("task finished within timeout")
        .expect("task did not panic")
}

/// Go `assertPending` after `synctest.Wait()`.
async fn assert_pending<T>(handle: &JoinHandle<T>) {
    tokio::time::sleep(SETTLE).await;
    assert!(!handle.is_finished(), "operation completed before cleanup");
}

async fn wait_deletion_idle(agent: &Agent) {
    tokio::time::timeout(WAIT, async {
        while agent.deletion.lock().unwrap().is_some() {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .expect("deletion finished");
}

/// Go `newResumeFixture` with `a.sessionStore` swapped for a
/// `deletionStore`; the session is persisted like Go's fixture.
async fn delete_fixture(
    rt: Arc<dyn Runtime>,
    hook: Option<WriteHook>,
    gated: bool,
) -> (LoadFixture, Arc<DeletionStore>) {
    let base: Arc<dyn Store> = Arc::new(InMemorySessionStore::new());
    let store = Arc::new(if gated {
        DeletionStore::gated(base)
    } else {
        DeletionStore::new(base)
    });
    let fx = LoadFixture::with_store(rt, hook, 0, Arc::clone(&store) as Arc<dyn Store>);
    fx.persist().await;
    fx.agent.bind_self();
    (fx, store)
}

async fn is_stored(store: &dyn Store, id: &str) -> bool {
    match store.get_session(id).await {
        Ok(_) => true,
        Err(err) if ruagent_runtime::session::store::is_not_found(&err) => false,
        Err(err) => panic!("unexpected store error: {err}"),
    }
}

fn barrier(rt: &Arc<CommandRuntime>) -> &CloseBarrier {
    rt.barrier_ref()
}

/// Go `TestDeleteSessionSQLiteTreeAndIdempotency` (delete_test.go:61).
#[tokio::test]
async fn delete_session_sqlite_tree_and_idempotency() {
    let db = tempfile::tempdir().unwrap();
    let store = Arc::new(SqliteSessionStore::open(db.path().join("sessions.db")).unwrap());
    let wd = tempfile::tempdir().unwrap();
    let wd_str = path_str(&wd);
    let file = wd.path().join("keep.txt");
    std::fs::write(&file, "workspace").unwrap();
    let root = RuntimeSession::new()
        .with_working_dir(&wd_str)
        .with_user_message("root history");
    store.add_session(&root).await.unwrap();
    let child = RuntimeSession::new()
        .with_parent_id(&root.id)
        .with_working_dir(&wd_str);
    store.add_sub_session(&root.id, &child).await.unwrap();

    let (agent, slot) = new_agent(Arc::clone(&store) as Arc<dyn Store>);
    *slot.lock().unwrap() = lifecycle_loader();
    agent.bind_self();
    let _capture = capture_replay(&agent, None);
    let resume = |sid: &str| ResumeSessionRequest {
        meta: None,
        additional_directories: Vec::new(),
        cwd: wd_str.clone(),
        mcp_servers: Vec::new(),
        session_id: sid.to_string(),
    };
    agent
        .resume_session(Context::background(), resume(&root.id))
        .await
        .expect("resume");
    for _ in 0..2 {
        join(delete_async(&agent, Context::background(), &root.id))
            .await
            .expect("delete");
    }
    for id in [&root.id, &child.id] {
        assert!(!is_stored(&*store, id).await, "{id} still stored");
    }
    let listed = agent
        .list_sessions(Context::background(), ListSessionsRequest::default())
        .await
        .unwrap();
    assert!(listed.sessions.is_empty());
    let load = LoadSessionRequest {
        meta: None,
        additional_directories: Vec::new(),
        cwd: wd_str.clone(),
        mcp_servers: Some(Vec::new()),
        session_id: root.id.clone(),
    };
    assert!(agent
        .load_session(Context::background(), load)
        .await
        .is_err());
    assert!(agent
        .resume_session(Context::background(), resume(&root.id))
        .await
        .is_err());
    assert!(file.exists());
    agent.stop(&Context::background()).await.expect("stop");
}

/// Go `TestDeleteWaitsForDrainAndBlocksReconnectionThroughStoreCall`
/// (delete_test.go:102).
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn delete_waits_for_drain_and_blocks_reconnection_through_store_call() {
    let rt = Arc::new(CommandRuntime::barrier());
    let (fx, store) = delete_fixture(rt.clone(), None, true).await;
    let deleted = delete_async(&fx.agent, Context::background(), &fx.s.id);
    barrier(&rt).started.wait().await;
    assert_pending(&deleted).await;
    assert_eq!(store.calls(), 0);
    barrier(&rt).release.open();
    store.started.as_ref().unwrap().wait().await;

    let err = fx
        .agent
        .load_session(Context::background(), fx.request())
        .await
        .unwrap_err();
    assert!(err.to_string().contains("deletion in progress"), "{err}");
    let err = fx
        .agent
        .resume_session(Context::background(), resume_request(&fx.s))
        .await
        .unwrap_err();
    assert!(err.to_string().contains("deletion in progress"), "{err}");
    let err = fx
        .agent
        .new_session(&Context::background(), fx.s.working_dir.clone())
        .await
        .unwrap_err();
    assert!(err.to_string().contains("deletion in progress"), "{err}");

    let joined = delete_async(&fx.agent, Context::background(), &fx.s.id);
    assert_pending(&joined).await;
    let err = join(delete_async(&fx.agent, Context::background(), "other"))
        .await
        .unwrap_err();
    assert!(
        err.to_string().contains("another session deletion"),
        "{err}"
    );
    store.release.as_ref().unwrap().open();
    join(deleted).await.expect("owner");
    join(joined).await.expect("joined waiter");
    assert_eq!(store.calls(), 1);
    assert!(!is_stored(&*store, &fx.s.id).await);
    fx.agent.stop(&Context::background()).await.expect("stop");
}

/// Go `TestDeleteCancelsPromptAndDrainsBeforeDeletion` (delete_test.go:137).
#[tokio::test]
async fn delete_cancels_prompt_and_drains_before_deletion() {
    let (started_tx, mut started) = mpsc::unbounded_channel();
    let release = Arc::new(Notify::new());
    let rt = Arc::new(CommandRuntime {
        drain: Some(Drain {
            started: started_tx,
            stopped: Arc::new(AtomicBool::new(false)),
            release: Arc::clone(&release),
        }),
        ..Default::default()
    });
    let (fx, store) = delete_fixture(rt, None, false).await;
    let prompted = {
        let agent = Arc::clone(&fx.agent);
        let req = prompt_request(&fx.s.id, "work");
        tokio::spawn(async move { agent.prompt(Context::background(), req).await })
    };
    tokio::time::timeout(WAIT, started.recv())
        .await
        .expect("run started");
    let deleted = delete_async(&fx.agent, Context::background(), &fx.s.id);
    assert_pending(&deleted).await;
    assert_eq!(store.calls(), 0);
    release.notify_one();
    join(prompted).await.expect("prompt");
    join(deleted).await.expect("delete");
    assert_eq!(store.calls(), 1);
}

/// Go `TestDeleteCanceledOwnerDrainsButRetainsHistory` (delete_test.go:164).
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn delete_canceled_owner_drains_but_retains_history() {
    let rt = Arc::new(CommandRuntime::barrier());
    let (fx, store) = delete_fixture(rt.clone(), None, false).await;
    let ctx = Context::background();
    let deleted = delete_async(&fx.agent, ctx.clone(), &fx.s.id);
    barrier(&rt).started.wait().await;
    ctx.cancel.cancel();
    let err = join(deleted).await.unwrap_err();
    assert_eq!(err.code, crate::prompt::cancel_error().code, "{err}");
    let err = fx
        .agent
        .resume_session(Context::background(), resume_request(&fx.s))
        .await
        .unwrap_err();
    assert!(err.to_string().contains("deletion in progress"), "{err}");
    barrier(&rt).release.open();
    wait_deletion_idle(&fx.agent).await;
    assert_eq!(store.calls(), 0);
    assert!(is_stored(&*store, &fx.s.id).await);
    join(delete_async(&fx.agent, Context::background(), &fx.s.id))
        .await
        .expect("second delete");
}

/// Go `TestDeleteWaiterCancellationDoesNotCancelOwner` (delete_test.go:189).
#[tokio::test]
async fn delete_waiter_cancellation_does_not_cancel_owner() {
    let (fx, store) = delete_fixture(Arc::new(CommandRuntime::default()), None, true).await;
    let owner = delete_async(&fx.agent, Context::background(), &fx.s.id);
    store.started.as_ref().unwrap().wait().await;
    let ctx = Context::background();
    let waiter = delete_async(&fx.agent, ctx.clone(), &fx.s.id);
    tokio::time::sleep(SETTLE).await;
    ctx.cancel.cancel();
    let err = join(waiter).await.unwrap_err();
    assert_eq!(err.code, crate::prompt::cancel_error().code, "{err}");
    store.release.as_ref().unwrap().open();
    join(owner).await.expect("owner");
    assert!(!is_stored(&*store, &fx.s.id).await);
}

/// Go `TestStopJoinsDeletionStoreCall` (delete_test.go:209), adapted
/// (module docs).
#[tokio::test]
async fn stop_joins_deletion_store_call() {
    let (fx, store) = delete_fixture(Arc::new(CommandRuntime::default()), None, true).await;
    let deleted = delete_async(&fx.agent, Context::background(), &fx.s.id);
    store.started.as_ref().unwrap().wait().await;
    fx.agent.stop(&Context::background()).await.expect("stop");
    let err = join(deleted).await.unwrap_err();
    assert_eq!(err.code, crate::prompt::cancel_error().code, "{err}");
    store.release.as_ref().unwrap().open();
    assert!(is_stored(&*store, &fx.s.id).await);
}

/// Go `TestDeleteFailuresPreserveHistory` (delete_test.go:229): both
/// subtests' first half (module docs).
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn delete_failures_preserve_history() {
    for cleanup in [false, true] {
        let rt = Arc::new(if cleanup {
            let mut rt = CommandRuntime::barrier();
            rt.close.as_mut().unwrap().err = Some("cleanup failed");
            rt.barrier_ref().release.open();
            rt
        } else {
            CommandRuntime::default()
        });
        let (fx, store) = delete_fixture(rt, None, false).await;
        if !cleanup {
            *store.failure.lock().unwrap() = Some("store failed".into());
        }
        let err = join(delete_async(&fx.agent, Context::background(), &fx.s.id))
            .await
            .unwrap_err();
        let want = if cleanup {
            "cleanup failed"
        } else {
            "store failed"
        };
        assert!(err.to_string().contains(want), "cleanup={cleanup}: {err}");
        assert!(is_stored(&*store, &fx.s.id).await, "cleanup={cleanup}");
        if cleanup {
            assert_eq!(store.calls(), 0);
        } else {
            *store.failure.lock().unwrap() = None;
            join(delete_async(&fx.agent, Context::background(), &fx.s.id))
                .await
                .expect("retry delete");
        }
    }
}

/// Go `TestDeleteRejectsLoadedDescendantsAndDirectChildren`
/// (delete_test.go:273).
#[tokio::test]
async fn delete_rejects_loaded_descendants_and_direct_children() {
    let (fx, store) = delete_fixture(Arc::new(CommandRuntime::default()), None, false).await;
    let wd = fx.s.working_dir.clone();
    let child = RuntimeSession::new()
        .with_parent_id(&fx.s.id)
        .with_working_dir(&wd);
    let grandchild = RuntimeSession::new()
        .with_parent_id(&child.id)
        .with_working_dir(&wd);
    store.add_session(&child).await.unwrap();
    store.add_session(&grandchild).await.unwrap();
    let grandchild_id = grandchild.id.clone();
    let loaded = acp_session(
        grandchild.shared(),
        Arc::new(CommandRuntime::default()),
        &wd,
        &[],
    );
    register(&fx.agent, &loaded);
    let err = join(delete_async(&fx.agent, Context::background(), &fx.s.id))
        .await
        .unwrap_err();
    assert!(err.to_string().contains("descendant"), "{err}");
    let err = join(delete_async(&fx.agent, Context::background(), &child.id))
        .await
        .unwrap_err();
    assert!(err.to_string().contains("root session"), "{err}");
    assert!(Arc::ptr_eq(&fx.agent.get_session(&fx.s.id).unwrap(), &fx.s));
    close_session(&fx.agent, &grandchild_id)
        .await
        .expect("close");
    join(delete_async(&fx.agent, Context::background(), &fx.s.id))
        .await
        .expect("delete root");
}

/// Go `TestDeleteCancelsSameSessionConstructor` (delete_test.go:292).
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn delete_cancels_same_session_constructor() {
    let (fx, _store) = delete_fixture(Arc::new(CommandRuntime::default()), None, false).await;
    fx.close().await.expect("close");
    let entered = Latch::new();
    let release = Latch::new();
    {
        let (entered, release) = (Arc::clone(&entered), Arc::clone(&release));
        fx.set_load_team(Arc::new(move || {
            entered.open();
            release.wait_blocking();
            Ok(loaded_lifecycle_team(StreamBuilder::new()))
        }));
    }
    let resumed = {
        let agent = Arc::clone(&fx.agent);
        let req = resume_request(&fx.s);
        tokio::spawn(async move { agent.resume_session(Context::background(), req).await })
    };
    entered.wait().await;
    let deleted = delete_async(&fx.agent, Context::background(), &fx.s.id);
    assert_pending(&deleted).await;
    release.open();
    assert!(join(resumed).await.is_err());
    join(deleted).await.expect("delete");
    assert!(fx.sessions_empty());
}

/// Go `TestDeleteRejectsUnknownConcurrentConstructor` (delete_test.go:322).
#[tokio::test]
async fn delete_rejects_unknown_concurrent_constructor() {
    let (fx, _store) = delete_fixture(Arc::new(CommandRuntime::default()), None, false).await;
    let (_ctx, op) = fx
        .agent
        .start_operation(&Context::background(), "possible-child");
    let err = join(delete_async(&fx.agent, Context::background(), &fx.s.id))
        .await
        .unwrap_err();
    assert!(
        err.to_string().contains("construction in progress"),
        "{err}"
    );
    drop(op);
    join(delete_async(&fx.agent, Context::background(), &fx.s.id))
        .await
        .expect("delete");
}

/// Go `TestDeleteWireAndCapability` (delete_test.go:333).
#[tokio::test]
async fn delete_wire_and_capability() {
    let agent = Arc::new(
        Agent::new(
            None,
            Default::default(),
            Arc::new(InMemorySessionStore::new()),
        )
        .with_load_team(|_, _| async { Ok(loaded_lifecycle_team(StreamBuilder::new())) }),
    );
    let init = agent
        .initialize(Context::background(), InitializeRequest::default())
        .await
        .expect("initialize");
    assert!(init
        .agent_capabilities
        .session_capabilities
        .delete
        .is_some());
    let (agent_write, client_read) = duplex(1 << 20);
    let (client_write, agent_read) = duplex(1 << 20);
    let conn = Arc::new(AgentSideConnection::new(
        Arc::clone(&agent) as Arc<dyn SdkAgent>,
        agent_write,
        agent_read,
    ));
    agent.set_agent_connection(&conn);
    let mut writer = tokio::io::BufWriter::new(client_write);
    let mut reader = BufReader::new(client_read);
    for (i, id) in ["", "missing", "missing"].iter().enumerate() {
        let rpc_id = i as i64;
        send_request(
            &mut writer,
            rpc_id,
            "session/delete",
            json!({"sessionId": id}),
        )
        .await;
        let resp = next_response(&mut reader, rpc_id).await;
        assert_eq!(resp["id"], rpc_id);
        if id.is_empty() {
            assert_eq!(resp["error"]["code"], -32602, "{resp}");
        } else {
            assert!(resp.get("error").is_none(), "{resp}");
            assert_eq!(resp["result"], json!({}));
        }
    }
    agent.stop(&Context::background()).await.expect("stop");
}

/// Go `TestDeleteJoinsLoadReplay` (delete_test.go:392).
#[tokio::test]
async fn delete_joins_load_replay() {
    let gate = Arc::new(Gate::default());
    let (fx, store) = delete_fixture(
        Arc::new(CommandRuntime::default()),
        Some(gate_first(&gate)),
        false,
    )
    .await;
    let fx = Arc::new(fx);
    fx.add(Message::user("history"));
    let loaded = {
        let fx = Arc::clone(&fx);
        tokio::spawn(async move { fx.load(fx.request()).await })
    };
    gate.wait_entered().await;
    let deleted = delete_async(&fx.agent, Context::background(), &fx.s.id);
    assert_pending(&deleted).await;
    assert_eq!(store.calls(), 0);
    gate.release();
    assert!(join(loaded).await.is_err());
    join(deleted).await.expect("delete");
    assert_eq!(store.calls(), 1);
}

/// Go `TestDeleteRejectsClosingDescendant` (delete_test.go:422).
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn delete_rejects_closing_descendant() {
    let (fx, store) = delete_fixture(Arc::new(CommandRuntime::default()), None, false).await;
    let wd = fx.s.working_dir.clone();
    let child = RuntimeSession::new()
        .with_parent_id(&fx.s.id)
        .with_working_dir(&wd);
    store.add_session(&child).await.unwrap();
    let child_id = child.id.clone();
    let rt = Arc::new(CommandRuntime::barrier());
    let owned = acp_session(child.shared(), rt.clone(), &wd, &[]);
    register(&fx.agent, &owned);
    let closed = {
        let agent = Arc::clone(&fx.agent);
        let sid = child_id.clone();
        tokio::spawn(async move { close_session(&agent, &sid).await })
    };
    barrier(&rt).started.wait().await;
    let err = join(delete_async(&fx.agent, Context::background(), &fx.s.id))
        .await
        .unwrap_err();
    assert!(err.to_string().contains("descendant"), "{err}");
    barrier(&rt).release.open();
    join(closed).await.expect("close");
    join(delete_async(&fx.agent, Context::background(), &fx.s.id))
        .await
        .expect("delete root");
}
