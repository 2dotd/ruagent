//! Port of `add_recent_commits_test.go`.

use super::support::*;
use crate::builtins::ADD_RECENT_COMMITS;
use crate::types::EventType;

fn repo_with_commits(subjects: &[&str]) -> Option<tempfile::TempDir> {
    let dir = init_git_repo()?;
    for subject in subjects {
        write_file(dir.path(), "log.txt", subject);
        run_git(dir.path(), &["add", "log.txt"]);
        run_git(dir.path(), &["commit", "--quiet", "-m", subject]);
    }
    Some(dir)
}

#[tokio::test]
async fn add_recent_commits_lists_history() {
    let subjects = ["first commit", "second commit", "third commit"];
    let Some(dir) = repo_with_commits(&subjects) else { return };

    let out = call(&lookup(ADD_RECENT_COMMITS), session(&path_str(dir.path())), &[])
        .await
        .unwrap()
        .unwrap();
    let hso = out.hook_specific_output.unwrap();
    assert_eq!(
        hso.hook_event_name,
        EventType::SESSION_START,
        "add_recent_commits must target session_start, not turn_start"
    );
    assert_eq!(hso.instruction_context.len(), 1);
    let c = &hso.instruction_context[0].content;
    for s in subjects {
        assert!(c.contains(s), "{s}: {c}");
    }
    assert!(
        c.find("third commit").unwrap() < c.find("first commit").unwrap(),
        "recent commits must be listed newest-first"
    );
}

#[tokio::test]
async fn add_recent_commits_honors_limit_arg() {
    let Some(dir) = repo_with_commits(&["alpha", "beta", "gamma"]) else { return };
    let out = call(&lookup(ADD_RECENT_COMMITS), session(&path_str(dir.path())), &["1"])
        .await
        .unwrap()
        .unwrap();
    let ics = out.hook_specific_output.unwrap().instruction_context;
    assert_eq!(ics.len(), 1);
    let c = &ics[0].content;
    assert!(c.contains("gamma"), "newest commit must be present");
    assert!(!c.contains("beta"), "limit=1 must drop the older commits");
    assert!(!c.contains("alpha"), "limit=1 must drop the older commits");
}

#[tokio::test]
async fn add_recent_commits_invalid_limit_falls_back() {
    let Some(dir) = repo_with_commits(&["only commit"]) else { return };
    let f = lookup(ADD_RECENT_COMMITS);
    for arg in ["abc", "0", "-5"] {
        let out = call(&f, session(&path_str(dir.path())), &[arg])
            .await
            .unwrap()
            .unwrap_or_else(|| panic!("invalid arg {arg:?} must fall back to default rather than no-op"));
        let ics = out.hook_specific_output.unwrap().instruction_context;
        assert_eq!(ics.len(), 1, "{arg}");
        assert!(
            ics[0].content.contains("only commit"),
            "{arg}: fallback must still emit the existing history"
        );
    }
}

#[tokio::test]
async fn add_recent_commits_empty_repo_is_noop() {
    let Some(dir) = init_git_repo() else { return };
    let out = call(&lookup(ADD_RECENT_COMMITS), session(&path_str(dir.path())), &[])
        .await
        .unwrap()
        .unwrap();
    let ics = out.hook_specific_output.unwrap().instruction_context;
    assert_eq!(ics.len(), 1);
    assert!(ics[0].removed);
}

#[tokio::test]
async fn add_recent_commits_no_cwd_or_not_a_repo_is_noop() {
    let f = lookup(ADD_RECENT_COMMITS);
    assert!(call(&f, session(""), &[]).await.unwrap().is_none());
    // Go's nil-input call is not representable in Rust.

    let tmp = tempfile::tempdir().unwrap();
    let out = call(&f, session(&path_str(tmp.path())), &[]).await.unwrap().unwrap();
    let ics = out.hook_specific_output.unwrap().instruction_context;
    assert_eq!(ics.len(), 1);
    assert!(ics[0].removed);
}
