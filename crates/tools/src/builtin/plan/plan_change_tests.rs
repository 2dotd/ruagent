//! Port of `plan_change_test.go`, 1:1 (the merged rows in `plan_tests.rs`
//! predate this file).

use std::sync::atomic::{AtomicI64, Ordering::SeqCst};

use ruagent_core::tools::NoopRuntime;

use super::*;

fn new_test_plan_tool() -> Arc<PlanToolSet> {
    PlanToolSet::with_storage(Arc::new(MemoryStorage::new()))
}

async fn call(ts: &PlanToolSet, name: &str, args: Value) -> ToolCallResult {
    let tools = ts.tools(&Context::background()).await.unwrap();
    let t = tools.iter().find(|t| t.name == name).unwrap();
    let call = ToolCall::function("1", name, args.to_string());
    t.handler
        .clone()
        .unwrap()
        .call(&Context::background(), &call, &NoopRuntime)
        .await
        .unwrap()
}

/// Go `changeRecorder`.
fn record(ts: &PlanToolSet) -> (Arc<Mutex<Vec<Change>>>, crate::capabilities::Unsubscribe) {
    let got = Arc::new(Mutex::new(Vec::new()));
    let g = got.clone();
    let unsub = ts.subscribe_changes(Some(Arc::new(move |c: &Change| {
        g.lock().unwrap().push(c.clone())
    })));
    (got, unsub)
}

fn change(action: &'static str, revision: i64) -> Change {
    Change {
        name: "p".into(),
        action,
        revision,
    }
}

async fn write(ts: &PlanToolSet, content: &str) -> ToolCallResult {
    call(
        ts,
        TOOL_NAME_WRITE_PLAN,
        json!({"name": "p", "content": content}),
    )
    .await
}

/// Go `TestSubscribeChanges_WriteEmitsOnSuccess`.
#[tokio::test]
async fn write_emits_on_success() {
    let ts = new_test_plan_tool();
    let (rec, _u) = record(&ts);
    assert!(!write(&ts, "v1").await.is_error);
    assert_eq!(*rec.lock().unwrap(), [change(CHANGE_ACTION_WRITE, 1)]);
    assert!(!write(&ts, "v2").await.is_error);
    assert_eq!(rec.lock().unwrap()[1], change(CHANGE_ACTION_WRITE, 2));
}

/// Go `TestSubscribeChanges_UpdateFromFileEmitsWrite`.
#[tokio::test]
async fn update_from_file_emits_write() {
    let ts = new_test_plan_tool();
    let (rec, _u) = record(&ts);
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("content.md");
    std::fs::write(&path, "content from file").unwrap();
    let r = call(
        &ts,
        TOOL_NAME_UPDATE_PLAN_FROM_FILE,
        json!({"name": "p", "path": path.to_string_lossy()}),
    )
    .await;
    assert!(!r.is_error, "{}", r.output);
    assert_eq!(*rec.lock().unwrap(), [change(CHANGE_ACTION_WRITE, 1)]);
}

/// Go `TestSubscribeChanges_SetStatusEmitsStatus`.
#[tokio::test]
async fn set_status_emits_status() {
    let ts = new_test_plan_tool();
    write(&ts, "v1").await;
    let (rec, _u) = record(&ts);
    let r = call(
        &ts,
        TOOL_NAME_SET_PLAN_STATUS,
        json!({"name": "p", "status": "done"}),
    )
    .await;
    assert!(!r.is_error);
    assert_eq!(*rec.lock().unwrap(), [change(CHANGE_ACTION_STATUS, 2)]);
}

/// Go `TestSubscribeChanges_DeleteEmitsDelete`.
#[tokio::test]
async fn delete_emits_delete() {
    let ts = new_test_plan_tool();
    write(&ts, "v1").await;
    let (rec, _u) = record(&ts);
    let r = call(
        &ts,
        TOOL_NAME_DELETE_PLAN,
        json!({"name": "p", "last_known_revision": 1}),
    )
    .await;
    assert!(!r.is_error);
    assert_eq!(*rec.lock().unwrap(), [change(CHANGE_ACTION_DELETE, 1)]);
}

/// Go `TestSubscribeChanges_UnguardedDeleteEmitsZeroRevision`.
#[tokio::test]
async fn unguarded_delete_emits_zero_revision() {
    let ts = new_test_plan_tool();
    write(&ts, "v1").await;
    let (rec, _u) = record(&ts);
    assert!(
        !call(&ts, TOOL_NAME_DELETE_PLAN, json!({"name": "p"}))
            .await
            .is_error
    );
    assert_eq!(*rec.lock().unwrap(), [change(CHANGE_ACTION_DELETE, 0)]);
}

/// Go `TestSubscribeChanges_NoEmissionOnFailure`.
#[tokio::test]
async fn no_emission_on_failure() {
    let ts = new_test_plan_tool();
    write(&ts, "v1").await;
    let (rec, _u) = record(&ts);
    assert!(write(&ts, "").await.is_error, "empty content");
    let stale = json!({"name": "p", "content": "v2", "last_known_revision": 42});
    assert!(call(&ts, TOOL_NAME_WRITE_PLAN, stale).await.is_error);
    let stale = json!({"name": "p", "status": "done", "last_known_revision": 42});
    assert!(call(&ts, TOOL_NAME_SET_PLAN_STATUS, stale).await.is_error);
    assert!(
        call(&ts, TOOL_NAME_DELETE_PLAN, json!({"name": "missing"}))
            .await
            .is_error
    );
    assert!(
        rec.lock().unwrap().is_empty(),
        "failed writes must not notify"
    );
}

/// Go `TestSubscribeChanges_MultipleSubscribersEachReceiveOnce`.
#[tokio::test]
async fn multiple_subscribers_each_receive_once() {
    let ts = new_test_plan_tool();
    let recs: Vec<_> = (0..3).map(|_| record(&ts)).collect();
    assert!(!write(&ts, "v1").await.is_error);
    for (i, (rec, _)) in recs.iter().enumerate() {
        assert_eq!(
            *rec.lock().unwrap(),
            [change(CHANGE_ACTION_WRITE, 1)],
            "subscriber {i}"
        );
    }
}

/// Go `TestSubscribeChanges_UnsubscribeIsIsolatedAndIdempotent`.
#[tokio::test]
async fn unsubscribe_is_isolated_and_idempotent_go() {
    let ts = new_test_plan_tool();
    let (a, unsub_a) = record(&ts);
    let (b, unsub_b) = record(&ts);
    write(&ts, "v1").await;
    assert_eq!((a.lock().unwrap().len(), b.lock().unwrap().len()), (1, 1));
    unsub_a();
    unsub_a();
    write(&ts, "v2").await;
    assert_eq!((a.lock().unwrap().len(), b.lock().unwrap().len()), (1, 2));
    unsub_b();
    write(&ts, "v3").await;
    assert_eq!(b.lock().unwrap().len(), 2);
}

/// Go `TestSubscribeChanges_NilCallbackIsSafe`.
#[tokio::test]
async fn nil_callback_is_safe() {
    let ts = new_test_plan_tool();
    assert!(!write(&ts, "v1").await.is_error);
    let unsub = ts.subscribe_changes(None);
    unsub();
    unsub();
    assert!(!write(&ts, "v2").await.is_error);
}

/// Go `TestSubscribeChanges_ConcurrentSubscribeUnsubscribeNotify`.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn concurrent_subscribe_unsubscribe_notify() {
    const WRITERS: usize = 4;
    const WRITES: usize = 10;
    let ts = new_test_plan_tool();
    let steady = Arc::new(AtomicI64::new(0));
    let s = steady.clone();
    let _unsub = ts.subscribe_changes(Some(Arc::new(move |_: &Change| {
        s.fetch_add(1, SeqCst);
    })));
    let mut hs = Vec::new();
    for w in 0..WRITERS {
        let ts = ts.clone();
        hs.push(tokio::spawn(async move {
            for i in 0..WRITES {
                let args = json!({"name": format!("plan-{w}"), "content": format!("v{i}")});
                assert!(!call(&ts, TOOL_NAME_WRITE_PLAN, args).await.is_error);
            }
        }));
    }
    for _ in 0..4 {
        let ts = ts.clone();
        hs.push(tokio::spawn(async move {
            for _ in 0..25 {
                let unsub = ts.subscribe_changes(Some(Arc::new(|_: &Change| {})));
                unsub();
                unsub();
            }
        }));
    }
    for h in hs {
        h.await.unwrap();
    }
    assert_eq!(
        steady.load(SeqCst),
        (WRITERS * WRITES) as i64,
        "the steady subscriber sees every write once"
    );
}

/// Go `TestChangeNotifier_DiscoverableThroughWrapper`.
#[tokio::test]
async fn change_notifier_discoverable_through_wrapper_go() {
    let ts: Arc<dyn ToolSet> = new_test_plan_tool();
    let wrapped = crate::named::with_name(ts, "plans");
    let notifier = crate::graph::as_::<dyn ChangeNotifier>(&wrapped).expect("discoverable");
    let hits = Arc::new(AtomicI64::new(0));
    let h = hits.clone();
    let _u = notifier.subscribe_changes(Some(Arc::new(move |_: &Change| {
        h.fetch_add(1, SeqCst);
    })));
    let tools = wrapped.tools(&Context::background()).await.unwrap();
    let t = tools
        .iter()
        .find(|t| t.name == TOOL_NAME_WRITE_PLAN)
        .unwrap();
    let call = ToolCall::function(
        "1",
        TOOL_NAME_WRITE_PLAN,
        json!({"name": "p", "content": "x"}).to_string(),
    );
    t.handler
        .clone()
        .unwrap()
        .call(&Context::background(), &call, &NoopRuntime)
        .await
        .unwrap();
    assert_eq!(hits.load(SeqCst), 1);
}
