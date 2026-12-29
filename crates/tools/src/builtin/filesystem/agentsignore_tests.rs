//! Port of `agentsignore_test.go`, 1:1.

use super::*;
use crate::support::fsx::AGENTS_IGNORE_FILE;

/// Go `ignoreProject`.
fn ignore_project(
    body: &str,
    files: &[(&str, &str)],
) -> (tempfile::TempDir, Arc<FilesystemToolSet>) {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join(AGENTS_IGNORE_FILE), body).unwrap();
    for (name, content) in files.iter().copied() {
        let full = dir.path().join(name);
        std::fs::create_dir_all(full.parent().unwrap()).unwrap();
        std::fs::write(full, content).unwrap();
    }
    let ts = FilesystemToolSet::new_from_config(
        &latest::Toolset::default(),
        dir.path().to_str().unwrap(),
    )
    .unwrap();
    (dir, ts)
}

fn at(dir: &tempfile::TempDir, rel: &str) -> String {
    dir.path().join(rel).to_string_lossy().into_owned()
}

/// Go `TestAgentsIgnoreBlocksRead`.
#[test]
fn agents_ignore_blocks_read() {
    let (dir, ts) = ignore_project(
        "secrets.env\n",
        &[
            ("secrets.env", "API_KEY=super-secret"),
            ("README.md", "hello"),
        ],
    );
    let err = ts
        .resolve_and_check_path(&at(&dir, "secrets.env"))
        .unwrap_err();
    assert!(err.contains(AGENTS_IGNORE_FILE), "{err}");
    assert!(!err.contains("API_KEY"), "the error must not leak contents");
    assert!(
        ts.resolve_and_check_path(&at(&dir, "README.md")).is_ok(),
        "unignored files stay readable"
    );
}

/// Go `TestAgentsIgnoreBlocksWrite`.
#[test]
fn agents_ignore_blocks_write() {
    let (dir, ts) = ignore_project("secrets.env\nbuild/\n", &[]);
    for target in ["secrets.env", "build/artifact.bin"] {
        assert!(
            ts.resolve_and_check_path(&at(&dir, target)).is_err(),
            "writing {target} must be refused"
        );
    }
}

/// Go `TestAgentsIgnoreBlocksCreationOfMissingPath`.
#[test]
fn agents_ignore_blocks_creation_of_missing_path() {
    let (dir, ts) = ignore_project("*.key\n", &[]);
    assert!(ts.resolve_and_check_path(&at(&dir, "id_rsa.key")).is_err());
}

/// Go `TestAgentsIgnoreHidesFromListing`.
#[test]
fn agents_ignore_hides_from_listing() {
    let (dir, ts) = ignore_project(
        "secrets.env\n",
        &[("secrets.env", "k=v"), ("README.md", "hello")],
    );
    assert!(ts.should_ignore(&dir.path().join("secrets.env")));
    assert!(!ts.should_ignore(&dir.path().join("README.md")));
}

/// Go `TestAgentsIgnoreAppliesWhenIgnoreVCSDisabled`.
#[test]
fn agents_ignore_applies_when_ignore_vcs_disabled() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join(AGENTS_IGNORE_FILE), "secrets.env\n").unwrap();
    let toolset = latest::Toolset {
        ignore_vcs: Some(false),
        ..Default::default()
    };
    let ts = FilesystemToolSet::new_from_config(&toolset, dir.path().to_str().unwrap()).unwrap();
    assert!(
        ts.should_ignore(&dir.path().join("secrets.env")),
        "ignore_vcs: false must not disable .agentsignore"
    );
    assert!(ts.resolve_and_check_path(&at(&dir, "secrets.env")).is_err());
}

/// Go `TestAgentsIgnoreHidesItself`.
#[test]
fn agents_ignore_hides_itself() {
    let (dir, ts) = ignore_project("secrets.env\n", &[]);
    assert!(ts
        .resolve_and_check_path(&at(&dir, AGENTS_IGNORE_FILE))
        .is_err());
}

/// Go `TestNoAgentsIgnoreLeavesBehaviourUnchanged`.
#[test]
fn no_agents_ignore_leaves_behaviour_unchanged_go() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("secrets.env"), "k=v").unwrap();
    let ts = FilesystemToolSet::new_from_config(
        &latest::Toolset::default(),
        dir.path().to_str().unwrap(),
    )
    .unwrap();
    assert!(ts.agents_ignore.is_none());
    assert!(ts.resolve_and_check_path(&at(&dir, "secrets.env")).is_ok());
}

/// Go `TestAgentsIgnoreBlocksRelativePath`.
#[test]
fn agents_ignore_blocks_relative_path() {
    let (dir, ts) = ignore_project("secrets.env\n", &[("secrets.env", "k=v")]);
    for form in ["secrets.env", "./secrets.env", "sub/../secrets.env"] {
        assert!(
            ts.resolve_and_check_path(&at(&dir, form)).is_err(),
            "{form:?} must be blocked regardless of spelling"
        );
    }
}

/// Go `TestAgentsIgnoreNegationReIncludes`.
#[test]
fn agents_ignore_negation_re_includes() {
    let (dir, ts) = ignore_project(
        "*.key\n!public.key\n",
        &[("private.key", "secret"), ("public.key", "shareable")],
    );
    assert!(ts.resolve_and_check_path(&at(&dir, "private.key")).is_err());
    assert!(
        ts.resolve_and_check_path(&at(&dir, "public.key")).is_ok(),
        "! negation must re-include"
    );
}

/// Go `TestAgentsIgnoreUnreadableFileIsAnError` (Go `makeUnreadable`; root
/// bypasses permissions, so the check is skipped there).
#[cfg(unix)]
#[test]
fn agents_ignore_unreadable_file_is_an_error() {
    use std::os::unix::fs::PermissionsExt;
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join(AGENTS_IGNORE_FILE);
    std::fs::write(&path, "secrets.env\n").unwrap();
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o000)).unwrap();
    if std::fs::read(&path).is_ok() {
        return; // running as root
    }
    let err = FilesystemToolSet::new_from_config(
        &latest::Toolset::default(),
        dir.path().to_str().unwrap(),
    )
    .err()
    .expect("an unreadable .agentsignore must fail loudly");
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o644)).unwrap();
    assert!(err.contains(AGENTS_IGNORE_FILE), "{err}");
}
