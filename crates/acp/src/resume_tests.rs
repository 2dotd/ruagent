//! Additive tests for `validate_resume_working_dir`. Go has no direct unit
//! test for `validateResumeWorkingDir` — its assertions live in the
//! integration `resume_test.go` cases (e.g. `TestResumeRejectsWorkspaceChange`,
//! `TestResumeAcceptsSameDirectoryAliases`) that stay pending on the
//! Agent/session layer.

use std::path::Path;

use super::validate_resume_working_dir;

fn as_str(path: &Path) -> &str {
    path.to_str().expect("tempdir paths are UTF-8")
}

#[test]
fn empty_saved_and_requested_ok() {
    assert_eq!(validate_resume_working_dir("", ""), Ok(()));
}

#[test]
fn empty_saved_with_requested_rejected() {
    let err = validate_resume_working_dir("", "/workspace").unwrap_err();
    assert_eq!(
        err,
        "session has no saved working directory; create a new session to select a workspace"
    );
}

#[test]
fn missing_saved_rejected() {
    let dir = tempfile::tempdir().unwrap();
    let missing = dir.path().join("missing");
    let err = validate_resume_working_dir(as_str(&missing), "").unwrap_err();
    assert!(
        err.starts_with("session working directory is unavailable: "),
        "{err}"
    );
}

#[test]
fn saved_regular_file_rejected() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("file.txt");
    std::fs::write(&file, b"not a directory").unwrap();
    let err = validate_resume_working_dir(as_str(&file), "").unwrap_err();
    assert_eq!(err, "session working directory must be a directory");
}

#[test]
fn missing_requested_rejected() {
    let saved = tempfile::tempdir().unwrap();
    let missing = saved.path().join("missing");
    let err = validate_resume_working_dir(as_str(saved.path()), as_str(&missing)).unwrap_err();
    assert!(
        err.starts_with("requested working directory is unavailable: "),
        "{err}"
    );
}

#[test]
fn requested_regular_file_rejected() {
    let saved = tempfile::tempdir().unwrap();
    let file = saved.path().join("file.txt");
    std::fs::write(&file, b"not a directory").unwrap();
    let err = validate_resume_working_dir(as_str(saved.path()), as_str(&file)).unwrap_err();
    assert_eq!(
        err,
        "resume working directory must match the session's working directory"
    );
}

#[test]
fn distinct_directories_rejected() {
    let saved = tempfile::tempdir().unwrap();
    let other = tempfile::tempdir().unwrap();
    let err = validate_resume_working_dir(as_str(saved.path()), as_str(other.path())).unwrap_err();
    assert_eq!(
        err,
        "resume working directory must match the session's working directory"
    );
}

#[test]
fn same_directory_ok() {
    let saved = tempfile::tempdir().unwrap();
    assert_eq!(
        validate_resume_working_dir(as_str(saved.path()), as_str(saved.path())),
        Ok(())
    );
}

#[test]
fn relative_alias_accepted() {
    let saved = tempfile::tempdir().unwrap();
    std::fs::create_dir(saved.path().join("nested")).unwrap();
    let alias = saved.path().join("nested").join("..");
    assert_eq!(
        validate_resume_working_dir(as_str(saved.path()), as_str(&alias)),
        Ok(())
    );
}

#[cfg(unix)]
#[test]
fn symlink_alias_accepted() {
    // Go's TestResumeAcceptsSameDirectoryAliases skips on windows
    // (symlink privileges vary); stat follows the link to the saved dir.
    let saved = tempfile::tempdir().unwrap();
    let link_parent = tempfile::tempdir().unwrap();
    let link = link_parent.path().join("alias");
    std::os::unix::fs::symlink(saved.path(), &link).unwrap();
    assert_eq!(
        validate_resume_working_dir(as_str(saved.path()), as_str(&link)),
        Ok(())
    );
}

#[test]
fn saved_directory_with_empty_requested_ok() {
    let saved = tempfile::tempdir().unwrap();
    assert_eq!(
        validate_resume_working_dir(as_str(saved.path()), ""),
        Ok(())
    );
}
