//! Port of `add_git_status_test.go`.

use super::support::*;
use crate::builtins::ADD_GIT_STATUS;
use crate::types::EventType;

#[tokio::test]
async fn add_git_status_reports_untracked_files() {
    let Some(dir) = init_git_repo() else { return };
    write_file(dir.path(), "NEWFILE.txt", "hello");

    let out = call(&lookup(ADD_GIT_STATUS), session(&path_str(dir.path())), &[])
        .await
        .unwrap()
        .unwrap();
    let hso = out.hook_specific_output.unwrap();
    assert_eq!(
        hso.hook_event_name,
        EventType::TURN_START,
        "add_git_status must target turn_start, not session_start"
    );
    assert_eq!(hso.instruction_context.len(), 1);
    assert_eq!(hso.instruction_context[0].key, "core/git-status");
    assert!(
        hso.instruction_context[0].content.contains("NEWFILE.txt"),
        "git status output must mention the untracked file"
    );
}

#[tokio::test]
async fn add_git_status_no_cwd_is_noop() {
    let out = call(&lookup(ADD_GIT_STATUS), session(""), &[]).await.unwrap();
    assert!(out.is_none());
    // Go's nil-input call is not representable in Rust.
}

#[tokio::test]
async fn add_git_status_not_a_repo_is_noop() {
    let tmp = tempfile::tempdir().unwrap();
    let out = call(&lookup(ADD_GIT_STATUS), session(&path_str(tmp.path())), &[])
        .await
        .unwrap()
        .unwrap();
    let ics = out.hook_specific_output.unwrap().instruction_context;
    assert_eq!(ics.len(), 1);
    assert!(ics[0].removed);
}
