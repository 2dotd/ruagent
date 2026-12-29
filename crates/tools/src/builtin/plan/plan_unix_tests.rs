//! Important-path port of `plan_unix_test.go`: a FIFO planted where a plan
//! or content file is expected must fail fast instead of hanging the open.

use std::ffi::CString;
use std::path::Path;
use std::time::Duration;

use ruagent_core::tools::NoopRuntime;

use super::*;

fn mkfifo(p: &Path) {
    let c = CString::new(p.to_str().unwrap()).unwrap();
    // SAFETY: a valid NUL-terminated path.
    assert_eq!(unsafe { libc::mkfifo(c.as_ptr(), 0o600) }, 0);
}

async fn fast<T>(what: &str, f: impl std::future::Future<Output = T>) -> T {
    tokio::time::timeout(Duration::from_secs(5), f)
        .await
        .unwrap_or_else(|_| panic!("{what} blocked on a FIFO"))
}

/// Go `TestFilesystemStorage_FIFOPlanFileFailsFast` and
/// `_UpsertRejectsFIFOPlanFileFast`.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn fifo_plan_file_fails_fast() {
    let dir = tempfile::tempdir().unwrap();
    let st = FilesystemStorage::new(dir.path());
    let ctx = Context::background();
    st.upsert(
        &ctx,
        UpsertRequest {
            name: "good".into(),
            content: Some("ok".into()),
            ..Default::default()
        },
    )
    .await
    .unwrap();
    mkfifo(&dir.path().join("wedged.json"));

    let e = fast("get", st.get(&ctx, "wedged")).await.unwrap_err();
    let c = crate::errors::find::<CorruptPlanError>(&e).expect("typed corrupt error");
    assert_eq!(c.file, "wedged.json");
    assert!(e.to_string().contains("not a regular file"), "{e}");

    let (plans, warnings) = fast("list", st.list(&ctx)).await.unwrap();
    assert_eq!(
        plans.iter().map(|p| p.name.as_str()).collect::<Vec<_>>(),
        ["good"]
    );
    assert!(
        warnings.len() == 1
            && warnings[0].contains("wedged")
            && warnings[0].contains("not a regular file"),
        "{warnings:?}"
    );

    let req = UpsertRequest {
        name: "wedged".into(),
        content: Some("x".into()),
        ..Default::default()
    };
    assert!(fast("upsert", st.upsert(&ctx, req)).await.is_err());
}

/// Go `TestPlanTool_UpdateFromFileRejectsNamedPipe` / `TestReadPlanFile_RejectsNamedPipe`.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn update_from_file_rejects_named_pipe() {
    let dir = tempfile::tempdir().unwrap();
    let fifo = dir.path().join("content.md");
    mkfifo(&fifo);
    let ts = PlanToolSet::with_storage(Arc::new(MemoryStorage::new()));
    let tools = ts.tools(&Context::background()).await.unwrap();
    let t = tools
        .iter()
        .find(|t| t.name == TOOL_NAME_UPDATE_PLAN_FROM_FILE)
        .unwrap();
    let args = json!({"name": "p", "path": fifo.to_str().unwrap()}).to_string();
    let call = ToolCall::function("1", TOOL_NAME_UPDATE_PLAN_FROM_FILE, args);
    let handler = t.handler.clone().unwrap();
    let r = fast(
        "update_plan_from_file",
        handler.call(&Context::background(), &call, &NoopRuntime),
    )
    .await
    .unwrap();
    assert!(
        r.is_error && r.output.contains("not a regular file"),
        "{}",
        r.output
    );
}
