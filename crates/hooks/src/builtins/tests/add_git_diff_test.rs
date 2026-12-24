//! Port of `add_git_diff_test.go`.

use super::support::*;
use crate::builtins::ADD_GIT_DIFF;
use crate::types::EventType;

fn committed_repo(content: &str) -> Option<tempfile::TempDir> {
    let dir = init_git_repo()?;
    write_file(dir.path(), "README.md", content);
    run_git(dir.path(), &["add", "README.md"]);
    run_git(dir.path(), &["commit", "--quiet", "-m", "init"]);
    Some(dir)
}

#[tokio::test]
async fn add_git_diff_stat_mode_shows_touched_file() {
    let Some(dir) = committed_repo("first") else { return };
    write_file(dir.path(), "README.md", "second");

    let out = call(&lookup(ADD_GIT_DIFF), session(&path_str(dir.path())), &[])
        .await
        .unwrap()
        .unwrap();
    let hso = out.hook_specific_output.unwrap();
    assert_eq!(
        hso.hook_event_name,
        EventType::TURN_START,
        "add_git_diff must target turn_start, not session_start"
    );
    assert_eq!(hso.instruction_context.len(), 1);
    let ic = &hso.instruction_context[0];
    assert_eq!(ic.key, "core/git-diff");
    assert!(ic.content.contains("README.md"), "{}", ic.content);
    assert!(ic.content.contains("stat"), "default mode must announce itself as the stat view");
}

#[tokio::test]
async fn add_git_diff_full_mode_shows_hunks() {
    let Some(dir) = committed_repo("first\n") else { return };
    write_file(dir.path(), "README.md", "second\n");

    let out = call(&lookup(ADD_GIT_DIFF), session(&path_str(dir.path())), &["full"])
        .await
        .unwrap()
        .unwrap();
    let ics = out.hook_specific_output.unwrap().instruction_context;
    assert_eq!(ics.len(), 1);
    assert!(
        ics[0].content.contains("+second"),
        "full mode must include the unified-diff hunk lines: {}",
        ics[0].content
    );
}

#[tokio::test]
async fn add_git_diff_clean_tree_is_noop() {
    let Some(dir) = committed_repo("first") else { return };
    let out = call(&lookup(ADD_GIT_DIFF), session(&path_str(dir.path())), &[])
        .await
        .unwrap()
        .unwrap();
    let ics = out.hook_specific_output.unwrap().instruction_context;
    assert_eq!(ics.len(), 1);
    assert!(ics[0].removed);
}

#[tokio::test]
async fn add_git_diff_no_cwd_or_not_a_repo_is_noop() {
    let f = lookup(ADD_GIT_DIFF);
    assert!(call(&f, session(""), &[]).await.unwrap().is_none());
    // Go's nil-input call is not representable in Rust.

    let tmp = tempfile::tempdir().unwrap();
    let out = call(&f, session(&path_str(tmp.path())), &[]).await.unwrap().unwrap();
    let ics = out.hook_specific_output.unwrap().instruction_context;
    assert_eq!(ics.len(), 1);
    assert!(ics[0].removed);
}
