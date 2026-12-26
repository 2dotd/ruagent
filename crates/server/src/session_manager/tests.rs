//! Ports of `pkg/server/session_workingdir_test.go` (all five top-level
//! tests plus their subtests) and the `CreateSession` tests of
//! `pkg/server/session_models_test.go` (`_KeepsModelOverrides`,
//! `_CarriesTitle`). The `applyStoredOverrides` tests in the same Go file
//! belong to the runtime-construction slice, not to CreateSession.
//!
//! Test-harness deviations (docs/port/server.md §5):
//! - Go's `require.ErrorIs(err, ErrSentinel)` becomes
//!   [`err_is_invalid_working_dir`] (discriminant-only comparison ignores
//!   the payload, mirroring `errors.Is`).
//! - Go's `t.TempDir()` becomes [`temp_dir`] (`tempfile::TempDir`, cleaned
//!   on drop); Go's `t.Chdir` becomes the process-wide
//!   [`std::env::set_current_dir`] under a restoring [`CwdGuard`].
//! - Go's `symlinkOrSkip` skips on Windows; [`symlink_or_skip`] returns
//!   false there so the test returns early (skip semantics).

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use ruagent_configload::config::{RunConfig, RuntimeConfig, Sources};
use ruagent_core::{Context, Error};
use ruagent_runtime::session::store::{InMemorySessionStore, Store};
use ruagent_runtime::session::Session;

use super::{
    abs_path, is_session_error, new_session_manager, with_session_working_dir_root, SessionError,
    SessionManager, SessionManagerOpt,
};

// ---------------------------------------------------------------------------
// Helpers (Go: t.TempDir, symlinkOrSkip, t.Chdir, require.ErrorIs).
// ---------------------------------------------------------------------------

/// Go `t.TempDir()`: a unique directory, removed on drop.
fn temp_dir() -> tempfile::TempDir {
    tempfile::tempdir().expect("tempdir")
}

/// Go `NewSessionManager(ctx, config.Sources{}, store, 0, rc)` with the
/// optional `WithSessionWorkingDirRoot(root)` opt.
async fn new_test_manager_with_rc(
    store: Arc<dyn Store>,
    root: Option<&str>,
    rc: RuntimeConfig,
) -> Arc<SessionManager> {
    let mut opts: Vec<SessionManagerOpt> = Vec::new();
    if let Some(root) = root {
        opts.push(with_session_working_dir_root(root));
    }
    new_session_manager(
        &Context::background(),
        Sources::new(),
        store,
        Duration::from_secs(0),
        rc,
        opts,
    )
    .await
}

async fn new_test_manager(
    store: Arc<dyn Store>,
    root: Option<&str>,
) -> Arc<SessionManager> {
    new_test_manager_with_rc(store, root, RuntimeConfig::default()).await
}

/// Go `require.ErrorIs(err, ErrInvalidWorkingDir)`.
fn err_is_invalid_working_dir(err: &Error) -> bool {
    is_session_error(err, SessionError::InvalidWorkingDir(String::new()))
}

/// Go `symlinkOrSkip`: creates the symlink. Platforms where symlink creation
/// requires elevated privileges (Windows) skip the test instead; there this
/// returns false so the caller returns early. On unix a failure is a test
/// error (Go's `t.Fatalf`).
fn symlink_or_skip(target: &Path, link: &Path) -> bool {
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(target, link)
            .unwrap_or_else(|e| panic!("creating symlink: {e}"));
        true
    }
    #[cfg(not(unix))]
    {
        let _ = (target, link);
        false
    }
}

/// Go `t.Chdir` is test-scoped; `std::env::set_current_dir` is
/// process-wide. The guard restores the original cwd even when an assertion
/// panics. No other test in this module resolves a relative path, so the
/// transient change cannot affect concurrent tests (they all use absolute
/// temp paths).
struct CwdGuard(PathBuf);

impl Drop for CwdGuard {
    fn drop(&mut self) {
        let _ = std::env::set_current_dir(&self.0);
    }
}

fn chdir(path: &Path) -> CwdGuard {
    let saved = std::env::current_dir().expect("read cwd");
    std::env::set_current_dir(path).expect("chdir");
    CwdGuard(saved)
}

/// A template with the fields set, standing in for Go's struct literal
/// `&session.Session{Field: value}` (zero values elsewhere).
fn template_with(working_dir: &str) -> Session {
    let mut template = Session::new();
    template.working_dir = working_dir.to_string();
    template
}

// ---------------------------------------------------------------------------
// Go TestCreateSession_WorkingDirUnrestrictedDefault (session_workingdir_test.go:35).
// ---------------------------------------------------------------------------

/// Subtest "arbitrary directory is accepted and stored as-is": pins the
/// compatible default — without `WithSessionWorkingDirRoot`, a session may
/// point at any existing host directory, stored exactly as supplied
/// (absolute, not canonicalised) (#3788).
#[tokio::test]
async fn create_session_working_dir_arbitrary_dir_accepted_as_is() {
    let elsewhere = temp_dir();
    let sm = new_test_manager(Arc::new(InMemorySessionStore::new()), None).await;
    let template = template_with(&elsewhere.path().to_string_lossy());
    let created = sm.create_session(&Context::background(), &template).await.unwrap();
    assert_eq!(created.working_dir, template.working_dir);
}

/// Subtest "runConfig.WorkingDir is not an implicit boundary": regression
/// guard for the #3758 revert — --working-dir is a default cwd for tools,
/// never a containment root.
#[tokio::test]
async fn create_session_working_dir_runconfig_working_dir_not_boundary() {
    let elsewhere = temp_dir();
    let boundary = temp_dir();
    let rc = RuntimeConfig::from(RunConfig {
        working_dir: boundary.path().to_string_lossy().into_owned(),
        ..RunConfig::default()
    });
    let sm = new_test_manager_with_rc(Arc::new(InMemorySessionStore::new()), None, rc).await;
    let template = template_with(&elsewhere.path().to_string_lossy());
    let created = sm.create_session(&Context::background(), &template).await.unwrap();
    assert_eq!(created.working_dir, template.working_dir);
}

/// Subtest "empty working_dir is accepted": a template without a
/// working_dir creates an intentionally workspace-less session.
#[tokio::test]
async fn create_session_working_dir_empty_accepted() {
    let sm = new_test_manager(Arc::new(InMemorySessionStore::new()), None).await;
    let created = sm
        .create_session(&Context::background(), &Session::new())
        .await
        .unwrap();
    assert!(created.working_dir.is_empty());
}

/// Subtest "non-existent working_dir is rejected".
#[tokio::test]
async fn create_session_working_dir_nonexistent_rejected() {
    let elsewhere = temp_dir();
    let sm = new_test_manager(Arc::new(InMemorySessionStore::new()), None).await;
    let wd = elsewhere.path().join("does-not-exist");
    let err = sm
        .create_session(&Context::background(), &template_with(&wd.to_string_lossy()))
        .await
        .unwrap_err();
    assert!(err_is_invalid_working_dir(&err));
}

/// Subtest "working_dir that is a file is rejected".
#[tokio::test]
async fn create_session_working_dir_file_rejected() {
    let elsewhere = temp_dir();
    let f = elsewhere.path().join("afile.txt");
    std::fs::write(&f, b"x").unwrap();
    let sm = new_test_manager(Arc::new(InMemorySessionStore::new()), None).await;
    let err = sm
        .create_session(&Context::background(), &template_with(&f.to_string_lossy()))
        .await
        .unwrap_err();
    assert!(err_is_invalid_working_dir(&err));
    assert!(err.to_string().contains("is not a directory"));
}

/// Subtest "raw dot-dot traversal is rejected even when it resolves to an
/// existing dir": the raw string is built by hand (no clean), and rejection
/// happens on the raw value before any resolution.
#[tokio::test]
async fn create_session_working_dir_raw_dotdot_rejected() {
    let elsewhere = temp_dir();
    let sm = new_test_manager(Arc::new(InMemorySessionStore::new()), None).await;
    let sep = std::path::MAIN_SEPARATOR;
    let base = elsewhere.path().file_name().unwrap().to_string_lossy();
    let wd = format!(
        "{}{}..{}{}",
        elsewhere.path().to_string_lossy(),
        sep,
        sep,
        base
    );
    let err = sm
        .create_session(&Context::background(), &template_with(&wd))
        .await
        .unwrap_err();
    assert!(err_is_invalid_working_dir(&err));
    assert!(err.to_string().contains("must not contain \"..\""));
}

/// Subtest "filename component containing dot-dot is rejected without
/// stat": "foo..bar" is a normal filename, but the deliberately
/// conservative raw ".." check refuses it up front. The directory is never
/// created: the assertion pins the validation error, not a stat failure.
#[tokio::test]
async fn create_session_working_dir_filedotdot_rejected_without_stat() {
    let elsewhere = temp_dir();
    let sm = new_test_manager(Arc::new(InMemorySessionStore::new()), None).await;
    let wd = format!(
        "{}{}foo..bar",
        elsewhere.path().to_string_lossy(),
        std::path::MAIN_SEPARATOR
    );
    let err = sm
        .create_session(&Context::background(), &template_with(&wd))
        .await
        .unwrap_err();
    assert!(err_is_invalid_working_dir(&err));
    assert!(err.to_string().contains("must not contain \"..\""));
}

// ---------------------------------------------------------------------------
// Go TestCreateSession_WorkingDirRelativeCleanPath (session_workingdir_test.go:122).
// ---------------------------------------------------------------------------

/// A clean relative working_dir stays accepted, resolved against the
/// process cwd via `filepath.Abs`. Not Go-parallel here either: the chdir
/// is process-wide and guarded by [`CwdGuard`].
#[tokio::test]
async fn create_session_working_dir_relative_clean_path() {
    let base = temp_dir();
    std::fs::create_dir(base.path().join("child")).unwrap();
    let _guard = chdir(base.path());

    let sm = new_test_manager(Arc::new(InMemorySessionStore::new()), None).await;
    let template = template_with("child");
    let created = sm.create_session(&Context::background(), &template).await.unwrap();

    let cwd = std::env::current_dir().unwrap();
    assert_eq!(
        created.working_dir,
        cwd.join("child").to_string_lossy().into_owned()
    );
}

// ---------------------------------------------------------------------------
// Go TestCreateSession_WorkingDirRootConfigured (session_workingdir_test.go:139).
// ---------------------------------------------------------------------------

/// Subtest "empty working_dir is accepted without applying the root".
#[tokio::test]
async fn create_session_root_empty_wd_accepted_without_applying_root() {
    let root = temp_dir();
    let sm = new_test_manager(
        Arc::new(InMemorySessionStore::new()),
        Some(&root.path().to_string_lossy()),
    )
    .await;
    let created = sm
        .create_session(&Context::background(), &Session::new())
        .await
        .unwrap();
    assert!(created.working_dir.is_empty());
}

/// Subtest "working_dir equal to root is accepted and canonicalised".
#[tokio::test]
async fn create_session_root_equal_accepted_canonicalised() {
    let root = temp_dir();
    let root_str = root.path().to_string_lossy().into_owned();
    let sm = new_test_manager(Arc::new(InMemorySessionStore::new()), Some(&root_str)).await;
    let template = template_with(&root_str);
    let created = sm.create_session(&Context::background(), &template).await.unwrap();
    let resolved_root = std::fs::canonicalize(root.path()).unwrap();
    assert_eq!(
        created.working_dir,
        resolved_root.to_string_lossy().into_owned()
    );
}

/// Subtest "working_dir inside root is accepted and canonicalised".
#[tokio::test]
async fn create_session_root_inside_accepted_canonicalised() {
    let root = temp_dir();
    let root_str = root.path().to_string_lossy().into_owned();
    let sub = root.path().join("sub");
    std::fs::create_dir(&sub).unwrap();
    let sm = new_test_manager(Arc::new(InMemorySessionStore::new()), Some(&root_str)).await;
    let template = template_with(&sub.to_string_lossy());
    let created = sm.create_session(&Context::background(), &template).await.unwrap();
    let resolved_sub = std::fs::canonicalize(&sub).unwrap();
    assert_eq!(
        created.working_dir,
        resolved_sub.to_string_lossy().into_owned()
    );
}

/// Subtest "sibling directory outside root is rejected".
#[tokio::test]
async fn create_session_root_sibling_outside_rejected() {
    let root = temp_dir();
    let outside = temp_dir();
    let sm = new_test_manager(
        Arc::new(InMemorySessionStore::new()),
        Some(&root.path().to_string_lossy()),
    )
    .await;
    let err = sm
        .create_session(
            &Context::background(),
            &template_with(&outside.path().to_string_lossy()),
        )
        .await
        .unwrap_err();
    assert!(err_is_invalid_working_dir(&err));
    assert!(err.to_string().contains("outside the permitted root"));
}

/// Subtest "dot-dot traversal escaping root is rejected": Go's
/// `filepath.Join(root, "..")` cleans to the parent — no raw ".." survives —
/// so the request reaches the containment check itself. (Go asserts only
/// Error + text here, not the sentinel; ported as-is.)
#[tokio::test]
async fn create_session_root_dotdot_escape_rejected() {
    let root = temp_dir();
    let sm = new_test_manager(
        Arc::new(InMemorySessionStore::new()),
        Some(&root.path().to_string_lossy()),
    )
    .await;
    let parent = abs_path(&root.path().join("..").to_string_lossy()).unwrap();
    let err = sm
        .create_session(&Context::background(), &template_with(&parent.to_string_lossy()))
        .await
        .unwrap_err();
    assert!(err.to_string().contains("outside the permitted root"));
}

/// Subtest "symlink inside root pointing outside root is rejected".
#[tokio::test]
async fn create_session_root_symlink_outside_rejected() {
    let root = temp_dir();
    let root_str = root.path().to_string_lossy().into_owned();
    let outside = temp_dir();
    let link = root.path().join("escape-link");
    if !symlink_or_skip(outside.path(), &link) {
        return; // Go: skipped on Windows.
    }
    let sm = new_test_manager(Arc::new(InMemorySessionStore::new()), Some(&root_str)).await;
    let err = sm
        .create_session(&Context::background(), &template_with(&link.to_string_lossy()))
        .await
        .unwrap_err();
    assert!(err_is_invalid_working_dir(&err));
    assert!(err.to_string().contains("outside the permitted root"));
}

/// Subtest "symlink inside root pointing inside root is accepted resolved".
#[tokio::test]
async fn create_session_root_symlink_inside_accepted_resolved() {
    let root = temp_dir();
    let root_str = root.path().to_string_lossy().into_owned();
    let target = root.path().join("target");
    std::fs::create_dir(&target).unwrap();
    let link = root.path().join("inner-link");
    if !symlink_or_skip(&target, &link) {
        return; // Go: skipped on Windows.
    }
    let sm = new_test_manager(Arc::new(InMemorySessionStore::new()), Some(&root_str)).await;
    let created = sm
        .create_session(&Context::background(), &template_with(&link.to_string_lossy()))
        .await
        .unwrap();
    let resolved_target = std::fs::canonicalize(&target).unwrap();
    assert_eq!(
        created.working_dir,
        resolved_target.to_string_lossy().into_owned()
    );
}

/// Subtest "non-existent working_dir is rejected" (under a configured root).
#[tokio::test]
async fn create_session_root_nonexistent_rejected() {
    let root = temp_dir();
    let sm = new_test_manager(
        Arc::new(InMemorySessionStore::new()),
        Some(&root.path().to_string_lossy()),
    )
    .await;
    let wd = root.path().join("does-not-exist");
    let err = sm
        .create_session(&Context::background(), &template_with(&wd.to_string_lossy()))
        .await
        .unwrap_err();
    assert!(err_is_invalid_working_dir(&err));
}

/// Subtest "working_dir that is a file is rejected" (under a configured root).
#[tokio::test]
async fn create_session_root_file_rejected() {
    let root = temp_dir();
    let f = root.path().join("afile.txt");
    std::fs::write(&f, b"x").unwrap();
    let sm = new_test_manager(
        Arc::new(InMemorySessionStore::new()),
        Some(&root.path().to_string_lossy()),
    )
    .await;
    let err = sm
        .create_session(&Context::background(), &template_with(&f.to_string_lossy()))
        .await
        .unwrap_err();
    assert!(err_is_invalid_working_dir(&err));
    assert!(err.to_string().contains("is not a directory"));
}

// ---------------------------------------------------------------------------
// Go TestCreateSession_WorkingDirWhitespaceRoot (session_workingdir_test.go:252).
// ---------------------------------------------------------------------------

/// A root that trims to empty is a misconfiguration and must fail instead of
/// silently disabling containment. It is the operator's fault, not the
/// caller's, so it must not read as an invalid working_dir (which the HTTP
/// handler maps to 400).
#[tokio::test]
async fn create_session_whitespace_root_fails_loudly() {
    let sm = new_test_manager(Arc::new(InMemorySessionStore::new()), Some("   ")).await;
    let elsewhere = temp_dir();
    let err = sm
        .create_session(
            &Context::background(),
            &template_with(&elsewhere.path().to_string_lossy()),
        )
        .await
        .unwrap_err();
    assert!(!err_is_invalid_working_dir(&err));
    assert!(err.to_string().contains("whitespace"));
}

// ---------------------------------------------------------------------------
// Go TestResolveWithinRoot (session_workingdir_test.go:266) — the helper
// exercised directly; the Rust method is private, and this test module is a
// child of `session_manager`.
// ---------------------------------------------------------------------------

/// Subtest "path equal to root is allowed".
#[tokio::test]
async fn resolve_within_root_equal_root_allowed() {
    let root = temp_dir();
    let sm = new_test_manager(
        Arc::new(InMemorySessionStore::new()),
        Some(&root.path().to_string_lossy()),
    )
    .await;
    let got = sm.resolve_within_root(root.path()).unwrap();
    assert_eq!(got, std::fs::canonicalize(root.path()).unwrap());
}

/// Subtest "subpath is allowed".
#[tokio::test]
async fn resolve_within_root_subpath_allowed() {
    let root = temp_dir();
    let sub = root.path().join("child");
    std::fs::create_dir(&sub).unwrap();
    let sm = new_test_manager(
        Arc::new(InMemorySessionStore::new()),
        Some(&root.path().to_string_lossy()),
    )
    .await;
    let got = sm.resolve_within_root(&sub).unwrap();
    assert_eq!(got, std::fs::canonicalize(&sub).unwrap());
}

/// Subtest "sibling outside root is rejected".
#[tokio::test]
async fn resolve_within_root_sibling_outside_rejected() {
    let root = temp_dir();
    let sibling = temp_dir();
    let sm = new_test_manager(
        Arc::new(InMemorySessionStore::new()),
        Some(&root.path().to_string_lossy()),
    )
    .await;
    let err = sm.resolve_within_root(sibling.path()).unwrap_err();
    assert!(err_is_invalid_working_dir(&err));
    assert!(err.to_string().contains("outside the permitted root"));
}

/// Subtest "non-existent path returns error".
#[tokio::test]
async fn resolve_within_root_nonexistent_path_error() {
    let root = temp_dir();
    let sm = new_test_manager(
        Arc::new(InMemorySessionStore::new()),
        Some(&root.path().to_string_lossy()),
    )
    .await;
    let err = sm.resolve_within_root(&root.path().join("ghost")).unwrap_err();
    assert!(err_is_invalid_working_dir(&err));
}

/// Subtest "symlink inside root pointing outside root is rejected".
#[tokio::test]
async fn resolve_within_root_symlink_outside_rejected() {
    let root = temp_dir();
    let outside = temp_dir();
    let link = root.path().join("evil-link");
    if !symlink_or_skip(outside.path(), &link) {
        return; // Go: skipped on Windows.
    }
    let sm = new_test_manager(
        Arc::new(InMemorySessionStore::new()),
        Some(&root.path().to_string_lossy()),
    )
    .await;
    let err = sm.resolve_within_root(&link).unwrap_err();
    assert!(err.to_string().contains("outside the permitted root"));
}

/// Subtest "dot-dot traversal that resolves outside root is rejected": a
/// sub-dir lets three ".." hops escape root and land at a real ancestor
/// directory. `filepath.Abs` cleans the ".." components; the result is an
/// existing path outside root, so this exercises the containment check
/// itself (not just a failed canonicalisation).
#[tokio::test]
async fn resolve_within_root_dotdot_escape_rejected() {
    let root = temp_dir();
    let sub = root.path().join("dotdot-child");
    std::fs::create_dir(&sub).unwrap();
    let escaped = abs_path(&sub.join("..").join("..").join("..").to_string_lossy()).unwrap();
    let sm = new_test_manager(
        Arc::new(InMemorySessionStore::new()),
        Some(&root.path().to_string_lossy()),
    )
    .await;
    let err = sm.resolve_within_root(&escaped).unwrap_err();
    assert!(err.to_string().contains("outside the permitted root"));
}

/// Subtest "whitespace-only root is an error, not a bypass".
#[tokio::test]
async fn resolve_within_root_whitespace_root_error() {
    let ws_sm = new_test_manager(Arc::new(InMemorySessionStore::new()), Some(" \t")).await;
    let elsewhere = temp_dir();
    let err = ws_sm.resolve_within_root(elsewhere.path()).unwrap_err();
    assert!(!err_is_invalid_working_dir(&err));
    assert!(err.to_string().contains("whitespace"));
}

/// Subtest "missing configured root is an operator error, not an invalid
/// working_dir": the configured root fails canonicalisation and the error is
/// returned unwrapped (Go parity).
#[tokio::test]
async fn resolve_within_root_missing_root_operator_error() {
    let parent = temp_dir();
    let gone = parent.path().join("gone");
    let gone_sm = new_test_manager(
        Arc::new(InMemorySessionStore::new()),
        Some(&gone.to_string_lossy()),
    )
    .await;
    let unrelated = temp_dir();
    let err = gone_sm.resolve_within_root(unrelated.path()).unwrap_err();
    assert!(!err_is_invalid_working_dir(&err));
}

// ---------------------------------------------------------------------------
// Go TestResolveWithinRoot_NoRootConfigured (session_workingdir_test.go:359).
// ---------------------------------------------------------------------------

/// Without a configured root the path is returned untouched — no
/// canonicalisation, no cwd/--working-dir boundary. Two Go cases: empty
/// runConfig, and runConfig.WorkingDir set.
#[tokio::test]
async fn resolve_within_root_no_root_empty_runconfig() {
    let unrelated = temp_dir();
    let sm = new_test_manager(Arc::new(InMemorySessionStore::new()), None).await;
    let got = sm.resolve_within_root(unrelated.path()).unwrap();
    assert_eq!(got, unrelated.path().to_path_buf());
}

#[tokio::test]
async fn resolve_within_root_no_root_runconfig_working_dir_set() {
    let unrelated = temp_dir();
    let boundary = temp_dir();
    let rc = RuntimeConfig::from(RunConfig {
        working_dir: boundary.path().to_string_lossy().into_owned(),
        ..RunConfig::default()
    });
    let sm = new_test_manager_with_rc(Arc::new(InMemorySessionStore::new()), None, rc).await;
    let got = sm.resolve_within_root(unrelated.path()).unwrap();
    assert_eq!(got, unrelated.path().to_path_buf());
}

// ---------------------------------------------------------------------------
// Go TestSessionManager_CreateSession_KeepsModelOverrides
// (session_models_test.go:130).
// ---------------------------------------------------------------------------

#[tokio::test]
async fn create_session_keeps_model_overrides() {
    // CreateSession is a passthrough: only refs explicitly listed in
    // CustomModelsUsed should be tracked.
    let store: Arc<dyn Store> = Arc::new(InMemorySessionStore::new());
    let sm = new_test_manager(Arc::clone(&store), None).await;

    let mut template = Session::new();
    template
        .agent_model_overrides
        .insert("root".into(), "openai/gpt-4o".into());
    template.agent_model_overrides.insert(
        "researcher".into(),
        "anthropic/claude-sonnet-4-0".into(),
    );
    template.custom_models_used = vec!["openai/gpt-4o".into()];

    let created = sm.create_session(&Context::background(), &template).await.unwrap();
    assert!(!created.id.is_empty());

    assert_eq!(&created.agent_model_overrides["root"], "openai/gpt-4o");
    assert_eq!(
        &created.agent_model_overrides["researcher"],
        "anthropic/claude-sonnet-4-0"
    );
    assert_eq!(
        created.custom_models_used,
        vec!["openai/gpt-4o".to_string()],
        "CreateSession is a passthrough: only refs explicitly listed in \
         CustomModelsUsed should be tracked"
    );

    // Mutating the template after creation must not affect the stored session.
    template
        .agent_model_overrides
        .insert("root".into(), "mutated".into());
    assert_eq!(&created.agent_model_overrides["root"], "openai/gpt-4o");

    let stored = store.get_session(&created.id).await.unwrap();
    assert_eq!(&stored.agent_model_overrides["root"], "openai/gpt-4o");
}

// ---------------------------------------------------------------------------
// Go TestSessionManager_CreateSession_CarriesTitle
// (session_models_test.go:1184).
// ---------------------------------------------------------------------------

/// Subtest "non-empty title is preserved on the created session".
#[tokio::test]
async fn create_session_carries_title_nonempty() {
    let sm = new_test_manager(Arc::new(InMemorySessionStore::new()), None).await;
    let mut template = Session::new();
    template.title = "harbor-watch".into();
    let created = sm.create_session(&Context::background(), &template).await.unwrap();
    assert_eq!(created.title, "harbor-watch");
}

/// Subtest "whitespace-only title is not set (TrimSpace guard)".
#[tokio::test]
async fn create_session_carries_title_whitespace_not_set() {
    let sm = new_test_manager(Arc::new(InMemorySessionStore::new()), None).await;
    let mut template = Session::new();
    template.title = "   ".into();
    let created = sm.create_session(&Context::background(), &template).await.unwrap();
    assert!(created.title.is_empty());
}

/// Subtest "empty title leaves session title unset".
#[tokio::test]
async fn create_session_carries_title_empty_unset() {
    let sm = new_test_manager(Arc::new(InMemorySessionStore::new()), None).await;
    let created = sm
        .create_session(&Context::background(), &Session::new())
        .await
        .unwrap();
    assert!(created.title.is_empty());
}