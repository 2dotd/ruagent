//! Ports of the toolset parts of `plan_test.go`, `plan_change_test.go` and
//! `workspace_test.go`.

use std::sync::atomic::{AtomicUsize, Ordering::SeqCst};

use ruagent_core::tools::NoopRuntime;

use super::*;

fn ctx() -> Context {
    Context::background()
}

fn mem() -> Arc<PlanToolSet> {
    PlanToolSet::with_storage(Arc::new(MemoryStorage::new()))
}

async fn call(ts: &dyn ToolSet, name: &str, args: Value) -> ToolCallResult {
    let tools = ts.tools(&ctx()).await.unwrap();
    let t = tools.iter().find(|t| t.name == name).unwrap_or_else(|| panic!("{name} missing"));
    t.handler
        .clone()
        .unwrap()
        .call(&ctx(), &ToolCall::function("1", name, args.to_string()), &NoopRuntime)
        .await
        .unwrap()
}

fn out(r: &ToolCallResult) -> Value {
    serde_json::from_str(&r.output).unwrap_or(Value::Null)
}

#[tokio::test]
async fn tools_registered_with_display_names_and_object_params() {
    let ts = mem();
    let tools = ts.tools(&ctx()).await.unwrap();
    let names: Vec<_> = tools.iter().map(|t| t.name.as_str()).collect();
    assert_eq!(
        names,
        [TOOL_NAME_WRITE_PLAN, TOOL_NAME_READ_PLAN, TOOL_NAME_UPDATE_PLAN_FROM_FILE, TOOL_NAME_EXPORT_PLAN_TO_FILE, TOOL_NAME_SET_PLAN_STATUS, TOOL_NAME_GET_PLAN_STATUS, TOOL_NAME_LIST_PLANS, TOOL_NAME_DELETE_PLAN]
    );
    for t in &tools {
        assert_eq!(t.category, "plan");
        assert_eq!(t.parameters["type"], "object", "{}", t.name);
        assert!(!t.annotations.title.is_empty());
    }
    let delete = tools.iter().find(|t| t.name == TOOL_NAME_DELETE_PLAN).unwrap();
    assert_eq!(delete.annotations.destructive_hint, Some(true));
    let read = tools.iter().find(|t| t.name == TOOL_NAME_READ_PLAN).unwrap();
    assert_eq!(read.annotations.read_only_hint, Some(true));
}

#[test]
fn describe_and_instructions() {
    assert_eq!(mem().describe(), "plan(memory)");
    let fs = PlanToolSet::with_storage(Arc::new(FilesystemStorage::new("/plans")));
    assert_eq!(fs.describe(), "plan(dir=/plans)");
    struct Opaque;
    #[async_trait]
    impl Storage for Opaque {
        async fn get(&self, _: &Context, _: &str) -> Result<Option<Plan>> {
            Ok(None)
        }
        async fn upsert(&self, _: &Context, _: UpsertRequest) -> Result<Plan> {
            Err(ruagent_core::Error::Other(anyhow::anyhow!("backend down")))
        }
        async fn list(&self, _: &Context) -> Result<(Vec<Summary>, Vec<String>)> {
            Err(ruagent_core::Error::Other(anyhow::anyhow!("backend down")))
        }
        async fn delete(&self, _: &Context, _: &str, _: Option<i64>) -> Result<bool> {
            Ok(false)
        }
    }
    assert_eq!(PlanToolSet::with_storage(Arc::new(Opaque)).describe(), "plan");
    assert!(mem().instructions().starts_with("## Plan Tools"));
}

#[tokio::test]
async fn storage_errors_surface_as_is_error() {
    struct Down;
    #[async_trait]
    impl Storage for Down {
        async fn get(&self, _: &Context, _: &str) -> Result<Option<Plan>> {
            Err(ruagent_core::Error::Other(anyhow::anyhow!("backend down")))
        }
        async fn upsert(&self, _: &Context, _: UpsertRequest) -> Result<Plan> {
            Err(ruagent_core::Error::Other(anyhow::anyhow!("backend down")))
        }
        async fn list(&self, _: &Context) -> Result<(Vec<Summary>, Vec<String>)> {
            Err(ruagent_core::Error::Other(anyhow::anyhow!("backend down")))
        }
        async fn delete(&self, _: &Context, _: &str, _: Option<i64>) -> Result<bool> {
            Err(ruagent_core::Error::Other(anyhow::anyhow!("backend down")))
        }
    }
    let ts = PlanToolSet::with_storage(Arc::new(Down));
    for (tool, args) in [
        (TOOL_NAME_WRITE_PLAN, json!({"name": "p", "content": "x"})),
        (TOOL_NAME_READ_PLAN, json!({"name": "p"})),
        (TOOL_NAME_LIST_PLANS, json!({})),
        (TOOL_NAME_DELETE_PLAN, json!({"name": "p"})),
        (TOOL_NAME_SET_PLAN_STATUS, json!({"name": "p", "status": "x"})),
    ] {
        let r = call(&*ts, tool, args).await;
        assert!(r.is_error && r.output == "backend down", "{tool}: {}", r.output);
    }
}

#[tokio::test]
async fn write_read_list_delete_flow() {
    let ts = mem();
    let r = call(&*ts, TOOL_NAME_WRITE_PLAN, json!({"name": "release", "content": "v1", "title": "Release", "author": "alice"})).await;
    assert!(!r.is_error, "{}", r.output);
    assert_eq!(out(&r)["revision"], 1);
    let r = call(&*ts, TOOL_NAME_WRITE_PLAN, json!({"name": "release", "content": "v2"})).await;
    let p = out(&r);
    assert_eq!((p["revision"].as_i64(), p["title"].as_str(), p["author"].as_str()), (Some(2), Some("Release"), Some("alice")), "metadata preserved");
    let r = call(&*ts, TOOL_NAME_READ_PLAN, json!({"name": "release"})).await;
    assert_eq!(out(&r)["content"], "v2");
    let r = call(&*ts, TOOL_NAME_LIST_PLANS, json!({})).await;
    assert_eq!(out(&r)["plans"][0]["name"], "release");
    let r = call(&*ts, TOOL_NAME_DELETE_PLAN, json!({"name": "release"})).await;
    assert_eq!(out(&r), json!({"deleted": "release"}));
    let r = call(&*ts, TOOL_NAME_READ_PLAN, json!({"name": "release"})).await;
    assert!(r.is_error && r.output == "plan \"release\" not found");
    let r = call(&*ts, TOOL_NAME_DELETE_PLAN, json!({"name": "release"})).await;
    assert!(r.is_error);
}

#[tokio::test]
async fn list_empty_is_an_array() {
    let r = call(&*mem(), TOOL_NAME_LIST_PLANS, json!({})).await;
    assert_eq!(r.output, r#"{"plans":[]}"#);
}

#[tokio::test]
async fn write_validation_errors() {
    let ts = mem();
    let r = call(&*ts, TOOL_NAME_WRITE_PLAN, json!({"name": "p", "content": ""})).await;
    assert!(r.is_error && r.output == "content must not be empty");
    for bad in ["Bad", "../escape", "a b", "a.b"] {
        let r = call(&*ts, TOOL_NAME_WRITE_PLAN, json!({"name": bad, "content": "x"})).await;
        assert!(r.is_error && r.output.contains("invalid plan name"), "{bad}");
    }
}

#[tokio::test]
async fn status_tools() {
    let ts = mem();
    let r = call(&*ts, TOOL_NAME_SET_PLAN_STATUS, json!({"name": "p", "status": "x"})).await;
    assert!(r.is_error && r.output.contains("plan not found"));
    let r = call(&*ts, TOOL_NAME_SET_PLAN_STATUS, json!({"name": "p", "status": ""})).await;
    assert!(r.is_error && r.output == "status must not be empty");
    call(&*ts, TOOL_NAME_WRITE_PLAN, json!({"name": "p", "content": "body", "status": "draft"})).await;
    let r = call(&*ts, TOOL_NAME_SET_PLAN_STATUS, json!({"name": "p", "status": "done"})).await;
    assert_eq!(out(&r), json!({"name": "p", "status": "done", "revision": 2}), "token-light: no body");
    let r = call(&*ts, TOOL_NAME_GET_PLAN_STATUS, json!({"name": "p"})).await;
    assert_eq!(out(&r), json!({"name": "p", "status": "done", "revision": 2}));
    let r = call(&*ts, TOOL_NAME_GET_PLAN_STATUS, json!({"name": "nope"})).await;
    assert!(r.is_error);
    let r = call(&*ts, TOOL_NAME_LIST_PLANS, json!({})).await;
    assert_eq!(out(&r)["plans"][0]["status"], "done");
}

#[tokio::test]
async fn optimistic_lock_rows() {
    let ts = mem();
    call(&*ts, TOOL_NAME_WRITE_PLAN, json!({"name": "p", "content": "a"})).await;
    let r = call(&*ts, TOOL_NAME_WRITE_PLAN, json!({"name": "p", "content": "b", "last_known_revision": 1})).await;
    assert!(!r.is_error);
    for (tool, args) in [
        (TOOL_NAME_WRITE_PLAN, json!({"name": "p", "content": "c", "last_known_revision": 1})),
        (TOOL_NAME_SET_PLAN_STATUS, json!({"name": "p", "status": "x", "last_known_revision": 1})),
        (TOOL_NAME_DELETE_PLAN, json!({"name": "p", "last_known_revision": 1})),
    ] {
        let r = call(&*ts, tool, args).await;
        assert!(r.is_error && r.output.contains("version conflict"), "{tool}: {}", r.output);
    }
    let r = call(&*ts, TOOL_NAME_WRITE_PLAN, json!({"name": "new", "content": "x", "last_known_revision": 0})).await;
    assert!(!r.is_error, "create with version 0");
    let r = call(&*ts, TOOL_NAME_DELETE_PLAN, json!({"name": "p", "last_known_revision": 2})).await;
    assert!(!r.is_error);
}

#[tokio::test]
async fn export_and_update_from_file_round_trip() {
    let dir = tempfile::tempdir().unwrap();
    let ts = mem();
    call(&*ts, TOOL_NAME_WRITE_PLAN, json!({"name": "p", "content": "original body", "status": "draft"})).await;
    let path = dir.path().join("nested").join("p.md");
    let r = call(&*ts, TOOL_NAME_EXPORT_PLAN_TO_FILE, json!({"name": "p", "path": path.to_string_lossy()})).await;
    assert!(!r.is_error, "{}", r.output);
    assert_eq!(out(&r)["bytesWritten"], 13);
    assert!(!r.output.contains("original body"), "content must not be returned");
    assert_eq!(std::fs::read_to_string(&path).unwrap(), "original body");
    std::fs::write(&path, "edited body").unwrap();
    let r = call(&*ts, TOOL_NAME_UPDATE_PLAN_FROM_FILE, json!({"name": "p", "path": path.to_string_lossy()})).await;
    assert_eq!((out(&r)["content"].as_str(), out(&r)["status"].as_str(), out(&r)["revision"].as_i64()), (Some("edited body"), Some("draft"), Some(2)));
}

#[tokio::test]
async fn file_tool_errors() {
    let dir = tempfile::tempdir().unwrap();
    let ts = mem();
    call(&*ts, TOOL_NAME_WRITE_PLAN, json!({"name": "p", "content": "x"})).await;
    let p = |s: &str| dir.path().join(s).to_string_lossy().into_owned();
    std::fs::write(p("empty.md"), "").unwrap();
    std::fs::create_dir(p("d")).unwrap();
    let big = std::fs::File::create(p("big.md")).unwrap();
    big.set_len(MAX_PLAN_CONTENT_SIZE as u64 + 1).unwrap();
    let rows = [
        (TOOL_NAME_EXPORT_PLAN_TO_FILE, json!({"name": "p", "path": ""}), "path must not be empty"),
        (TOOL_NAME_EXPORT_PLAN_TO_FILE, json!({"name": "nope", "path": p("x.md")}), "not found"),
        (TOOL_NAME_UPDATE_PLAN_FROM_FILE, json!({"name": "p", "path": ""}), "path must not be empty"),
        (TOOL_NAME_UPDATE_PLAN_FROM_FILE, json!({"name": "p", "path": p("missing.md")}), "does not exist"),
        (TOOL_NAME_UPDATE_PLAN_FROM_FILE, json!({"name": "p", "path": p("empty.md")}), "file is empty"),
        (TOOL_NAME_UPDATE_PLAN_FROM_FILE, json!({"name": "p", "path": p("d")}), "is a directory"),
        (TOOL_NAME_UPDATE_PLAN_FROM_FILE, json!({"name": "p", "path": p("big.md")}), "too large"),
        (TOOL_NAME_EXPORT_PLAN_TO_FILE, json!({"name": "p", "path": p("d")}), "is a directory"),
    ];
    for (tool, args, want) in rows {
        let r = call(&*ts, tool, args.clone()).await;
        assert!(r.is_error && r.output.contains(want), "{tool} {args}: {}", r.output);
    }
}

#[tokio::test]
async fn update_from_file_at_size_cap_accepted() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("cap.md");
    std::fs::write(&path, "a".repeat(MAX_PLAN_CONTENT_SIZE)).unwrap();
    let r = call(&*mem(), TOOL_NAME_UPDATE_PLAN_FROM_FILE, json!({"name": "p", "path": path.to_string_lossy()})).await;
    assert!(!r.is_error, "{}", &r.output[..r.output.len().min(200)]);
}

// ---- plan_change_test.go ----

fn recorder(ts: &PlanToolSet) -> (Arc<Mutex<Vec<Change>>>, crate::capabilities::Unsubscribe) {
    let got = Arc::new(Mutex::new(Vec::new()));
    let g = got.clone();
    let unsub = ts.subscribe_changes(Some(Arc::new(move |c: &Change| g.lock().unwrap().push(c.clone()))));
    (got, unsub)
}

#[tokio::test]
async fn subscribe_changes_emits_on_success_only() {
    let dir = tempfile::tempdir().unwrap();
    let ts = mem();
    let (got, _u) = recorder(&ts);
    call(&*ts, TOOL_NAME_WRITE_PLAN, json!({"name": "p", "content": "x"})).await;
    let path = dir.path().join("p.md");
    std::fs::write(&path, "y").unwrap();
    call(&*ts, TOOL_NAME_UPDATE_PLAN_FROM_FILE, json!({"name": "p", "path": path.to_string_lossy()})).await;
    call(&*ts, TOOL_NAME_SET_PLAN_STATUS, json!({"name": "p", "status": "done"})).await;
    // Failures emit nothing.
    call(&*ts, TOOL_NAME_WRITE_PLAN, json!({"name": "p", "content": "z", "last_known_revision": 1})).await;
    call(&*ts, TOOL_NAME_DELETE_PLAN, json!({"name": "ghost"})).await;
    call(&*ts, TOOL_NAME_DELETE_PLAN, json!({"name": "p", "last_known_revision": 3})).await;
    call(&*ts, TOOL_NAME_WRITE_PLAN, json!({"name": "q", "content": "x"})).await;
    call(&*ts, TOOL_NAME_DELETE_PLAN, json!({"name": "q"})).await;
    let c = |n: &str, a, r| Change { name: n.into(), action: a, revision: r };
    assert_eq!(
        *got.lock().unwrap(),
        vec![
            c("p", CHANGE_ACTION_WRITE, 1),
            c("p", CHANGE_ACTION_WRITE, 2),
            c("p", CHANGE_ACTION_STATUS, 3),
            c("p", CHANGE_ACTION_DELETE, 3),
            c("q", CHANGE_ACTION_WRITE, 1),
            c("q", CHANGE_ACTION_DELETE, 0),
        ]
    );
}

#[tokio::test]
async fn unsubscribe_is_isolated_and_idempotent() {
    let ts = mem();
    let (a, unsub_a) = recorder(&ts);
    let (b, _ub) = recorder(&ts);
    call(&*ts, TOOL_NAME_WRITE_PLAN, json!({"name": "p", "content": "x"})).await;
    unsub_a();
    unsub_a();
    call(&*ts, TOOL_NAME_WRITE_PLAN, json!({"name": "p", "content": "y"})).await;
    assert_eq!(a.lock().unwrap().len(), 1);
    assert_eq!(b.lock().unwrap().len(), 2);
    let noop = ts.subscribe_changes(None);
    noop();
}

#[tokio::test]
async fn change_notifier_discoverable_through_wrapper() {
    let ts: Arc<dyn ToolSet> = mem();
    let named = crate::named::with_name(ts, "plans");
    assert!(crate::graph::as_::<dyn ChangeNotifier>(&named).is_some());
}

// ---- workspace_test.go ----

#[tokio::test]
async fn workspace_resolves_relative_paths_and_shares_notifier() {
    let dir = tempfile::tempdir().unwrap();
    let shared = mem();
    let ws: Arc<dyn ToolSet> = Arc::new(WorkspaceToolSet::new(shared.clone(), dir.path().to_path_buf()));
    let hits = Arc::new(AtomicUsize::new(0));
    let h = hits.clone();
    let _u = crate::graph::as_::<dyn ChangeNotifier>(&ws).unwrap().subscribe_changes(Some(Arc::new(move |_: &Change| {
        h.fetch_add(1, SeqCst);
    })));
    call(&*ws, TOOL_NAME_WRITE_PLAN, json!({"name": "p", "content": "body"})).await;
    let r = call(&*ws, TOOL_NAME_EXPORT_PLAN_TO_FILE, json!({"name": "p", "path": "out/p.md"})).await;
    assert!(!r.is_error, "{}", r.output);
    assert_eq!(std::fs::read_to_string(dir.path().join("out").join("p.md")).unwrap(), "body");
    std::fs::write(dir.path().join("in.md"), "new").unwrap();
    let r = call(&*ws, TOOL_NAME_UPDATE_PLAN_FROM_FILE, json!({"name": "p", "path": "in.md"})).await;
    assert_eq!(out(&r)["content"], "new");
    let abs = dir.path().join("abs.md");
    call(&*ws, TOOL_NAME_EXPORT_PLAN_TO_FILE, json!({"name": "p", "path": abs.to_string_lossy()})).await;
    assert!(abs.exists());
    assert_eq!(hits.load(SeqCst), 2, "workspace shares the shared notifier");
    assert!(Arc::ptr_eq(&(ws.unwrap_toolset().unwrap()), &(shared as Arc<dyn ToolSet>)));
}

#[test]
fn shared_tool_set_is_a_singleton_over_shared_storage() {
    assert!(Arc::ptr_eq(&shared_tool_set(), &shared_tool_set()));
    assert!(Arc::ptr_eq(shared_tool_set().storage(), &shared_storage()));
}

// ---- creator.go (`workspace_test.go` creator rows) ----

/// Go `TestPlanCreatorSharesStorageAndNotifier`.
#[tokio::test]
async fn plan_creator_shares_storage_and_notifier() {
    let shared = shared_tool_set();

    let mut workspaces = Vec::new();
    for _ in 0..2 {
        let dir = tempfile::tempdir().unwrap();
        let ts = workspace_tool_set(&dir.path().to_string_lossy()).unwrap();
        let ws = crate::graph::as_::<WorkspaceToolSet>(&ts).unwrap();
        // Go assert.Same(t, shared, workspace.shared): the creator wraps the
        // process-wide shared set, never a fresh one.
        assert!(Arc::ptr_eq(&ws.shared, &shared));
        assert!(Arc::ptr_eq(ws.shared.storage(), &shared_storage()));
        // Go `tools.FindAll[ChangeNotifier]` deduplicates across workspaces:
        // the notifier discoverable through the workspace IS the shared one.
        let notifier = crate::graph::as_::<dyn ChangeNotifier>(&ts)
            .expect("workspace exposes the shared notifier");
        let shared_ts: Arc<dyn ToolSet> = shared.clone();
        let shared_notifier = crate::graph::as_::<dyn ChangeNotifier>(&shared_ts)
            .expect("shared has notifier");
        assert!(
            Arc::ptr_eq(
                &(notifier as Arc<dyn ChangeNotifier>),
                &(shared_notifier as Arc<dyn ChangeNotifier>)
            ),
            "runtime subscriptions must deduplicate across workspaces"
        );
        // Go: GetInstructions(shared) == GetInstructions(ts).
        let ws_instructions = crate::graph::as_::<dyn Instructable>(&ts).unwrap().instructions();
        let shared_instructions =
            crate::graph::as_::<dyn Instructable>(&shared_ts).unwrap().instructions();
        assert_eq!(ws_instructions, shared_instructions);
        // Go mutates rc.WorkingDir after creation and re-asserts; the Rust
        // creator clones the working dir into the returned set, so capture is
        // structural — nothing mutable to re-check.
        workspaces.push(ts);
    }
    assert!(!Arc::ptr_eq(&workspaces[0], &workspaces[1]));
}

/// Go `TestPlanCreatorCapturesRelativeAndDefaultWorkingDirectory`.
///
/// Deviation: Go pins the process cwd with `t.Chdir`; Rust tests run in
/// parallel and cannot chdir, so the default/relative rows resolve against
/// the test process cwd instead.
#[test]
fn plan_creator_captures_working_directory() {
    let cwd = std::env::current_dir().unwrap();

    // Go "empty working directory" (and "nil config"): the absolute cwd.
    let ts = workspace_tool_set("").unwrap();
    let ws = crate::graph::as_::<WorkspaceToolSet>(&ts).unwrap();
    assert_eq!(ws.working_dir(), cwd);

    // Go "relative working directory": joined against the cwd.
    let ts = workspace_tool_set("workspace").unwrap();
    let ws = crate::graph::as_::<WorkspaceToolSet>(&ts).unwrap();
    assert_eq!(ws.working_dir(), cwd.join("workspace"));

    // Absolute paths stay absolute.
    let dir = tempfile::tempdir().unwrap();
    let ts = workspace_tool_set(&dir.path().to_string_lossy()).unwrap();
    let ws = crate::graph::as_::<WorkspaceToolSet>(&ts).unwrap();
    assert_eq!(ws.working_dir(), dir.path());
}
