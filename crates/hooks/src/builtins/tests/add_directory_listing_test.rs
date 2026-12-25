//! Port of `add_directory_listing_test.go`.

use super::support::*;
use crate::builtins::ADD_DIRECTORY_LISTING;
use crate::types::EventType;

#[tokio::test]
async fn add_directory_listing_includes_files_and_dirs() {
    let dir = tempfile::tempdir().unwrap();
    write_file(dir.path(), "README.md", "");
    write_file(dir.path(), "main.go", "");
    write_file(dir.path(), ".env", "secret"); // hidden: must be skipped
    std::fs::create_dir(dir.path().join("subdir")).unwrap();
    std::fs::create_dir(dir.path().join(".git")).unwrap(); // hidden dir: skipped

    let f = lookup(ADD_DIRECTORY_LISTING);
    let out = call(&f, session(&path_str(dir.path())), &[]).await.unwrap().unwrap();
    let hso = out.hook_specific_output.unwrap();
    assert_eq!(
        hso.hook_event_name,
        EventType::SESSION_START,
        "add_directory_listing must target session_start, not turn_start"
    );
    assert_eq!(hso.instruction_context.len(), 1);
    let ic = &hso.instruction_context[0];
    assert_eq!(ic.key, "core/directory-listing");
    let c = &ic.content;
    assert!(c.contains("README.md"), "{c}");
    assert!(c.contains("main.go"), "{c}");
    assert!(c.contains("subdir/"), "directories must be marked with a trailing slash: {c}");
    assert!(!c.contains(".env"), "hidden files must be skipped: {c}");
    assert!(!c.contains(".git"), "hidden directories must be skipped: {c}");
}

#[tokio::test]
async fn add_directory_listing_truncates_long_list() {
    let dir = tempfile::tempdir().unwrap();
    for i in 0..150 {
        write_file(dir.path(), &format!("file_{i:03}.txt"), "");
    }
    let f = lookup(ADD_DIRECTORY_LISTING);
    let out = call(&f, session(&path_str(dir.path())), &[]).await.unwrap().unwrap();
    let ics = out.hook_specific_output.unwrap().instruction_context;
    assert_eq!(ics.len(), 1);
    assert!(
        ics[0].content.contains("and 50 more"),
        "truncation summary must report the dropped count"
    );
}

#[tokio::test]
async fn add_directory_listing_empty_or_no_cwd_is_noop() {
    let f = lookup(ADD_DIRECTORY_LISTING);
    assert!(call(&f, session(""), &[]).await.unwrap().is_none());
    // Go's nil-input call is not representable in Rust.

    let hidden_only = tempfile::tempdir().unwrap();
    write_file(hidden_only.path(), ".hidden", "");
    let out = call(&f, session(&path_str(hidden_only.path())), &[]).await.unwrap().unwrap();
    let ics = out.hook_specific_output.unwrap().instruction_context;
    assert_eq!(ics.len(), 1);
    assert!(ics[0].removed);
}

#[tokio::test]
async fn add_directory_listing_unreadable_dir_is_noop() {
    let f = lookup(ADD_DIRECTORY_LISTING);
    let tmp = tempfile::tempdir().unwrap();
    let missing = path_str(&tmp.path().join("does-not-exist"));
    let out = call(&f, session(&missing), &[]).await.unwrap().unwrap();
    let ics = out.hook_specific_output.unwrap().instruction_context;
    assert_eq!(ics.len(), 1);
    assert!(ics[0].unavailable);
}
