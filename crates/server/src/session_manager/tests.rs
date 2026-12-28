//! Ports of `pkg/server/session_workingdir_test.go` (all five top-level
//! tests plus their subtests), the `CreateSession` tests of
//! `pkg/server/session_models_test.go` (`_KeepsModelOverrides`,
//! `_CarriesTitle`), the fork tests and `TestApplyStoredOverrides` of
//! `pkg/server/session_manager_test.go` / `session_models_test.go`, and the
//! `TestApplyAgentSwitchCommands_*` tests of the same file. Additive
//! `apply_run_model_override` cases (Go has no direct test) cover the
//! RunSession model-switch contract, and `TestSendStreamEvent_
//! CancellationUnblocks` (session_manager_test.go:238) covers the stream
//! plumbing RunSession's forwarding loop consumes.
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

use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex as StdMutex, RwLock};
use std::time::Duration;

use async_trait::async_trait;
use ruagent_configload::config::{RunConfig, RuntimeConfig, Sources};
use ruagent_core::chat::{Message as ChatMessage, MessageRole};
use ruagent_core::tools::Tool;
use ruagent_core::{Context, Error, Result};
use ruagent_runtime::runtime::event::AgentContext;
use ruagent_runtime::runtime::{
    CurrentAgentInfo, ElicitationAction, Event, EventSink, QueuedMessage, ResumeRequest, Runtime,
};
use ruagent_runtime::session::store::{InMemorySessionStore, Store};
use ruagent_runtime::session::{
    Item, Message, PermissionsConfig, SafetyPolicy, Session, SharedSession, TitleSource,
    TitleState,
};
use ruagent_runtime::sessiontitle::Generator;
use tokio::sync::{mpsc, oneshot};

use crate::api::Message as ApiMessage;
use crate::seams::{
    CommandMatch, CommandResolver, ServerRuntime, TitleAttempt, TitleGenerateFn, TitlePlanner,
};

use super::{
    abs_path, apply_run_model_override, apply_stored_overrides, event_stream, is_session_error,
    new_session_manager, send_stream_event, title_event_channel, user_message_ordinal_to_item_index,
    with_command_resolver, with_session_working_dir_root, with_title_planner, ActiveRuntimes,
    SessionError, SessionManager, SessionManagerOpt,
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

// ---------------------------------------------------------------------------
// Fork tests — Go TestForkSession_* + TestUserMessageOrdinalToItemIndex
// (session_manager_test.go:917-1130).
// ---------------------------------------------------------------------------

/// Go `require.ErrorIs(err, ErrForkOutOfRange)`.
fn err_is_fork_out_of_range(err: &Error) -> bool {
    is_session_error(err, SessionError::ForkOutOfRange(0))
}

/// A parent session with a title and the given message items, persisted in
/// `store` — the Rust stand-in for Go's `parent := session.New(); parent.Title
/// = …; parent.Messages = …; store.AddSession(ctx, parent)`.
async fn seeded_parent(store: &Arc<dyn Store>, title: &str, messages: Vec<Item>) -> Session {
    let mut parent = Session::new();
    parent.title = title.to_string();
    parent.messages = messages;
    store.add_session(&parent).await.unwrap();
    parent
}

/// Go `session.NewAgentMessage("root", &chat.Message{Role: Assistant, …})`.
fn agent_msg(content: &str) -> Item {
    Item::message(Message::agent("root", ChatMessage::assistant(content)))
}

// ---------------------------------------------------------------------------
// Go TestForkSession_CopiesHistoryBeforeUserMessage (session_manager_test.go:917).
// ---------------------------------------------------------------------------

#[tokio::test]
async fn fork_session_copies_history_before_user_message() {
    let store: Arc<dyn Store> = Arc::new(InMemorySessionStore::new());
    let parent = seeded_parent(
        &store,
        "Parent Title",
        vec![
            Item::message(Message::user("first user")),
            agent_msg("first answer"),
            Item::message(Message::user("second user")),
            agent_msg("second answer"),
        ],
    )
    .await;

    let sm = new_test_manager(Arc::clone(&store), None).await;

    // Fork BEFORE the second user message (user-message ordinal 1).
    let forked = sm.fork_session(&Context::background(), &parent.id, 1).await.unwrap();

    assert_ne!(parent.id, forked.id, "fork must have a fresh session ID");
    assert_eq!(forked.title, "Parent Title (fork 1)");

    let msgs = forked.get_all_messages();
    assert_eq!(
        msgs.len(),
        2,
        "fork must contain only the user/assistant pair before the cut point"
    );
    assert_eq!(msgs[0].message.content, "first user");
    assert_eq!(msgs[1].message.content, "first answer");

    // The forked session must be persisted and retrievable.
    let loaded = store.get_session(&forked.id).await.unwrap();
    assert_eq!(forked.id, loaded.id);
}

// ---------------------------------------------------------------------------
// Go TestForkSession_ConcurrentWithLiveSessionMutation (session_manager_test.go:966).
// ---------------------------------------------------------------------------

/// Pins the #3590 data-race fix. Deviation (docs/port/server.md §5): Go's
/// `InMemorySessionStore.GetSession` returns the LIVE shared `*Session`, so
/// `ForkSession`'s index computation and copy must go through locked snapshots
/// against a concurrent `AddMessage`; ruagent's store hands out OWNED CLONES,
/// so that race is structurally absent. This port pins the weaker but still
/// meaningful property under a multi-thread runtime: concurrent forks of the
/// same parent all succeed (the manager `mux` serialises the read-then-write)
/// while the stored session is being mutated through the store's own
/// `add_message`, and no fork deadlocks or panics.
#[tokio::test(flavor = "multi_thread")]
async fn fork_session_concurrent_with_live_session_mutation() {
    let store: Arc<dyn Store> = Arc::new(InMemorySessionStore::new());
    let parent = seeded_parent(
        &store,
        "Parent Title",
        vec![Item::message(Message::user("first user")), agent_msg("first answer")],
    )
    .await;

    let sm = new_test_manager(Arc::clone(&store), None).await;

    let mut handles = Vec::new();
    for _ in 0..50 {
        let store2 = Arc::clone(&store);
        let id = parent.id.clone();
        handles.push(tokio::spawn(async move {
            store2
                .add_message(&id, &Message::user("concurrent"))
                .await
                .unwrap();
        }));
        let sm2 = Arc::clone(&sm);
        let id2 = parent.id.clone();
        handles.push(tokio::spawn(async move {
            sm2.fork_session(&Context::background(), &id2, 0)
                .await
                .unwrap();
        }));
    }
    for h in handles {
        h.await.unwrap();
    }

    // 1 parent + 50 forks, all persisted.
    let all = store.get_sessions().await.unwrap();
    assert_eq!(all.len(), 51);
}

// ---------------------------------------------------------------------------
// Go TestForkSession_TitleIncrementsAcrossSiblings (session_manager_test.go:1000).
// ---------------------------------------------------------------------------

/// Regression: repeated forks of the same parent must pick (fork 1),
/// (fork 2), (fork 3) rather than three copies of (fork 1).
#[tokio::test]
async fn fork_session_title_increments_across_siblings() {
    let store: Arc<dyn Store> = Arc::new(InMemorySessionStore::new());
    let parent = seeded_parent(
        &store,
        "Original",
        vec![
            Item::message(Message::user("u1")),
            agent_msg("a1"),
            Item::message(Message::user("u2")),
            agent_msg("a2"),
            Item::message(Message::user("u3")),
        ],
    )
    .await;

    let sm = new_test_manager(Arc::clone(&store), None).await;

    let fork1 = sm.fork_session(&Context::background(), &parent.id, 0).await.unwrap();
    assert_eq!(fork1.title, "Original (fork 1)");

    let fork2 = sm.fork_session(&Context::background(), &parent.id, 1).await.unwrap();
    assert_eq!(fork2.title, "Original (fork 2)");

    let fork3 = sm.fork_session(&Context::background(), &parent.id, 2).await.unwrap();
    assert_eq!(fork3.title, "Original (fork 3)");

    // Forking a fork shares the counter rather than restarting at 1.
    let fork_of_fork = sm.fork_session(&Context::background(), &fork2.id, 0).await.unwrap();
    assert_eq!(fork_of_fork.title, "Original (fork 4)");
}

// ---------------------------------------------------------------------------
// Go TestForkSession_OutOfRange (session_manager_test.go:1046).
// ---------------------------------------------------------------------------

/// Covers the validation boundary: negative, past-the-end, and equal-to-count
/// ordinals must all fail with ErrForkOutOfRange. The equal-to-count case is
/// the regression guard for the dropped full-clone shortcut.
#[tokio::test]
async fn fork_session_out_of_range() {
    let store: Arc<dyn Store> = Arc::new(InMemorySessionStore::new());
    let parent = seeded_parent(
        &store,
        "",
        vec![Item::message(Message::user("hello"))],
    )
    .await;

    let sm = new_test_manager(Arc::clone(&store), None).await;

    let err = sm
        .fork_session(&Context::background(), &parent.id, -1)
        .await
        .unwrap_err();
    assert!(err_is_fork_out_of_range(&err));
    assert!(err.to_string().contains("out of range: -1"));

    let err = sm
        .fork_session(&Context::background(), &parent.id, 5)
        .await
        .unwrap_err();
    assert!(err_is_fork_out_of_range(&err));

    // Equal to the visible user-message count: previously a silent full
    // clone, now an explicit ErrForkOutOfRange so the contract stays
    // "anchor on a real user turn".
    let err = sm
        .fork_session(&Context::background(), &parent.id, 1)
        .await
        .unwrap_err();
    assert!(err_is_fork_out_of_range(&err));
}

// ---------------------------------------------------------------------------
// Go TestForkSession_DeepCopyIsolatesParent (session_manager_test.go:1073).
// ---------------------------------------------------------------------------

/// Mutating the forked session's messages does not leak back into the parent:
/// the property that makes a fork safe to edit independently.
#[tokio::test]
async fn fork_session_deep_copy_isolates_parent() {
    let store: Arc<dyn Store> = Arc::new(InMemorySessionStore::new());
    let parent = seeded_parent(
        &store,
        "",
        vec![
            Item::message(Message::user("original")),
            Item::message(Message::user("next")),
        ],
    )
    .await;

    let sm = new_test_manager(Arc::clone(&store), None).await;

    let mut forked = sm.fork_session(&Context::background(), &parent.id, 1).await.unwrap();
    assert_eq!(forked.messages.len(), 1);

    forked.messages[0]
        .message
        .as_mut()
        .unwrap()
        .message
        .content = "mutated".into();

    let parent_reloaded = store.get_session(&parent.id).await.unwrap();
    assert_eq!(
        parent_reloaded.messages[0]
            .message
            .as_ref()
            .unwrap()
            .message
            .content,
        "original",
        "mutating the fork must not affect the parent"
    );
}

// ---------------------------------------------------------------------------
// Go TestUserMessageOrdinalToItemIndex (session_manager_test.go:1099).
// ---------------------------------------------------------------------------

/// Only user-role messages count; system and assistant items are skipped;
/// out-of-range ordinals are rejected. The helper is private, and this test
/// module is a child of `session_manager`.
#[tokio::test]
async fn user_message_ordinal_to_item_index_translation() {
    let mut sess = Session::new();
    // Items 0..3: user, system, assistant, user. Ordinal 0 → item 0,
    // ordinal 1 → item 3.
    sess.messages = vec![
        Item::message(Message::user("u1")),
        Item::message(Message::system("sys")),
        agent_msg("a1"),
        Item::message(Message::user("u2")),
    ];

    let idx = user_message_ordinal_to_item_index(&sess, 0).unwrap();
    assert_eq!(idx, 0);

    let idx = user_message_ordinal_to_item_index(&sess, 1).unwrap();
    assert_eq!(idx, 3, "ordinal 1 must skip past the system and assistant items");

    let err = user_message_ordinal_to_item_index(&sess, 2).unwrap_err();
    assert!(err_is_fork_out_of_range(&err));

    let err = user_message_ordinal_to_item_index(&sess, -1).unwrap_err();
    assert!(err_is_fork_out_of_range(&err));

    let err = user_message_ordinal_to_item_index(&sess, 99).unwrap_err();
    assert!(err_is_fork_out_of_range(&err));
}

// ---------------------------------------------------------------------------
// Edge case (no direct Go test): the sub-session branch of the ordinal helper.
// ---------------------------------------------------------------------------

/// Pins `ErrForkInSubSession` (session_manager.go:1085): an ordinal that
/// counts past the top-level user messages and lands inside a sub-session's
/// own user messages is rejected, not silently resolved to a sub-session item.
#[tokio::test]
async fn user_message_ordinal_in_sub_session_rejected() {
    let mut sub = Session::new();
    sub.add_message(Message::user("sub-u1"));
    sub.add_message(Message::user("sub-u2"));

    let mut parent = Session::new();
    parent.messages = vec![
        Item::message(Message::user("u1")),
        Item::sub_session(sub),
    ];

    // ordinal 0 → the top-level user message.
    let idx = user_message_ordinal_to_item_index(&parent, 0).unwrap();
    assert_eq!(idx, 0);

    // ordinal 1 falls inside the sub-session (2 user messages there).
    let err = user_message_ordinal_to_item_index(&parent, 1).unwrap_err();
    assert!(is_session_error(&err, SessionError::ForkInSubSession(0)));
    assert!(err
        .to_string()
        .contains("falls inside a sub-session at ordinal 1"));

    // ordinal 3 is past everything (1 top-level + 2 sub user messages).
    let err = user_message_ordinal_to_item_index(&parent, 3).unwrap_err();
    assert!(err_is_fork_out_of_range(&err));
    assert!(err.to_string().contains("out of range: 3"));
}

// ---------------------------------------------------------------------------
// applyAgentSwitchCommands tests — Go TestApplyAgentSwitchCommands_*
// (session_manager_test.go:2412-2637).
// ---------------------------------------------------------------------------

/// Go `commandFakeRuntime` (session_manager_test.go:2367): records
/// SetCurrentAgent calls — including failed ones; Go appends to `setCalls`
/// before the error checks — and fails per configured agent. Go's
/// `CurrentAgentInfo` carries the command tables; Rust's `CurrentAgentInfo`
/// has no `Commands` field yet (deferred until config types land), so the
/// tables live on the fake [`FakeCommandResolver`] below and are selected
/// by `rt.current_agent_name` — the same table Go's lookup reads.
struct CommandFakeRuntime {
    inner: StdMutex<FakeCommandState>,
}

#[derive(Default)]
struct FakeCommandState {
    current_agent: String,
    set_calls: Vec<String>,
    /// Go `setErr`: every SetCurrentAgent fails with this message.
    set_err: Option<String>,
    /// Go `setErrForAgent`: per-target failure, takes priority over
    /// `set_err`.
    set_err_for_agent: HashMap<String, String>,
}

impl CommandFakeRuntime {
    fn new(current_agent: &str) -> Arc<Self> {
        Arc::new(Self {
            inner: StdMutex::new(FakeCommandState {
                current_agent: current_agent.to_string(),
                ..FakeCommandState::default()
            }),
        })
    }

    fn current_agent(&self) -> String {
        self.inner.lock().unwrap().current_agent.clone()
    }

    /// Go `rt.setCalls`.
    fn set_calls(&self) -> Vec<String> {
        self.inner.lock().unwrap().set_calls.clone()
    }
}

#[async_trait]
impl Runtime for CommandFakeRuntime {
    fn current_agent_info(&self, ctx: &Context) -> CurrentAgentInfo {
        // Go fake returns CurrentAgentInfo{Name: currentAgent, Commands: …};
        // `CurrentAgentInfo.commands` exists now, but the server's seam still
        // routes command tables through the injected resolver
        // (docs/port/server.md).
        CurrentAgentInfo {
            name: self.current_agent_name(ctx),
            ..CurrentAgentInfo::default()
        }
    }
    fn current_agent_name(&self, _ctx: &Context) -> String {
        self.current_agent()
    }
    fn set_current_agent(&self, _ctx: &Context, agent_name: &str) -> Result<()> {
        let mut st = self.inner.lock().unwrap();
        st.set_calls.push(agent_name.to_string());
        if let Some(msg) = st.set_err_for_agent.get(agent_name) {
            return Err(Error::Other(anyhow::anyhow!("{}", msg)));
        }
        if let Some(msg) = &st.set_err {
            return Err(Error::Other(anyhow::anyhow!("{}", msg)));
        }
        st.current_agent = agent_name.to_string();
        Ok(())
    }
    async fn current_agent_tools(&self, _ctx: &Context) -> Result<Vec<Tool>> {
        Ok(Vec::new())
    }
    async fn restart_toolset(&self, _ctx: &Context, _name: &str) -> Result<()> {
        Ok(())
    }
    async fn emit_startup_info(&self, _ctx: &Context, _sess: &SharedSession, _events: &EventSink) {
    }
    fn emit_agent_info(&self, _ctx: &Context, _events: &EventSink) {}
    fn reset_startup_info(&self) {}
    fn run_stream(&self, _ctx: &Context, _sess: SharedSession) -> mpsc::UnboundedReceiver<Event> {
        let (_tx, rx) = mpsc::unbounded_channel();
        rx
    }
    async fn run(&self, _ctx: &Context, _sess: SharedSession) -> Result<Vec<Message>> {
        Ok(Vec::new())
    }
    fn resume(&self, _ctx: &Context, _req: ResumeRequest) {}
    fn resume_elicitation(
        &self,
        _ctx: &Context,
        _action: ElicitationAction,
        _content: serde_json::Map<String, serde_json::Value>,
        _elicitation_id: Option<&str>,
    ) -> Result<()> {
        Ok(())
    }
    fn session_store(&self) -> Arc<dyn Store> {
        Arc::new(InMemorySessionStore::new())
    }
    async fn summarize(
        &self,
        _ctx: &Context,
        _sess: &SharedSession,
        _additional_prompt: &str,
        _events: &EventSink,
    ) {
    }
    async fn update_session_title(
        &self,
        _ctx: &Context,
        _sess: &SharedSession,
        _title: &str,
    ) -> Result<()> {
        Ok(())
    }
    fn close(&self) -> Result<()> {
        Ok(())
    }
}

impl ServerRuntime for CommandFakeRuntime {}

/// Go `commandFakeRuntime.commands` / `commandsByAgent` reached through
/// `runtime.LookupSessionCommand` / `ResolveSessionCommand`
/// (pkg/runtime/commands.go:216,259): `/head tail` parsing, per-agent
/// tables with a fallback table, agent-only commands (no instruction)
/// resolve to the trailing args verbatim. Deviation (docs/port/server.md
/// §5): Go's JS/tool-expansion path for instruction commands is not
/// reproduced — no server test reaches it through
/// applyAgentSwitchCommands (those commands carry no agent and are skipped
/// before resolve); the fake returns the instruction verbatim.
struct FakeCommandResolver {
    /// Go `commandsByAgent`: agent name → command name → (agent target,
    /// instruction).
    tables: HashMap<String, BTreeMap<String, (String, String)>>,
    /// Go `commands`: used when the per-agent table lookup misses.
    fallback: BTreeMap<String, (String, String)>,
}

impl CommandResolver for FakeCommandResolver {
    fn lookup_session_command(
        &self,
        _ctx: &Context,
        rt: &dyn ServerRuntime,
        _sess: Option<&SharedSession>,
        user_input: &str,
    ) -> Option<CommandMatch> {
        // Go: !strings.HasPrefix(userInput, "/") → miss.
        if !user_input.starts_with('/') {
            return None;
        }
        // Go: head, tail, _ := strings.Cut(userInput, " "); commandName := head[1:].
        let (head, tail) = match user_input.find(' ') {
            Some(pos) => (&user_input[..pos], &user_input[pos + 1..]),
            None => (user_input, ""),
        };
        let command_name = &head[1..];
        // Go: commands = rt.CurrentAgentInfo(ctx).Commands (fake runtime:
        // per-agent table when present, else the fallback table).
        let table = self
            .tables
            .get(&rt.current_agent_name(_ctx))
            .unwrap_or(&self.fallback);
        let (agent, instruction) = table.get(command_name)?;
        Some(CommandMatch {
            command: serde_json::json!({
                "agent": agent,
                "instruction": instruction,
            }),
            rest: tail.to_string(),
        })
    }

    fn resolve_session_command(
        &self,
        ctx: &Context,
        rt: &dyn ServerRuntime,
        sess: Option<&SharedSession>,
        user_input: &str,
    ) -> String {
        // Go ResolveSessionCommand: lookup miss → input unchanged;
        // agent-only command (no instruction) → trailing args verbatim.
        let Some(m) = self.lookup_session_command(ctx, rt, sess, user_input) else {
            return user_input.to_string();
        };
        let instruction = m
            .command
            .get("instruction")
            .and_then(serde_json::Value::as_str)
            .unwrap_or("");
        if instruction.is_empty() {
            m.rest
        } else {
            instruction.to_string()
        }
    }
}

/// Go's tests build a zero-value `&SessionManager{}` and let the
/// package-level command functions reach the runtime directly; ruagent
/// injects the resolver seam instead (docs/port/server.md §5).
async fn manager_with_commands(resolver: FakeCommandResolver) -> Arc<SessionManager> {
    new_session_manager(
        &Context::background(),
        Sources::new(),
        Arc::new(InMemorySessionStore::new()),
        Duration::ZERO,
        RuntimeConfig::default(),
        vec![with_command_resolver(Arc::new(resolver))],
    )
    .await
}

fn user_msg(content: &str) -> ApiMessage {
    ApiMessage {
        role: MessageRole::User,
        content: content.to_string(),
        multi_content: Vec::new(),
    }
}

// Go TestApplyAgentSwitchCommands_SwitchesAndStripsPrefix (:2412).
#[tokio::test]
async fn apply_agent_switch_commands_switches_and_strips_prefix() {
    let rt = CommandFakeRuntime::new("root");
    let sm = manager_with_commands(FakeCommandResolver {
        tables: HashMap::new(),
        fallback: BTreeMap::from([(
            "plan".to_string(),
            ("planner".to_string(), String::new()),
        )]),
    })
    .await;

    let mut messages = vec![user_msg("/plan explain X")];

    sm.apply_agent_switch_commands(&Context::background(), &*rt, None, &mut messages)
        .unwrap();

    assert_eq!(rt.set_calls(), ["planner"]);
    assert_eq!(rt.current_agent(), "planner");
    assert_eq!(messages[0].content, "explain X");
}

// Go TestApplyAgentSwitchCommands_SkipsSetWhenAlreadyOnTarget (:2436):
// callers rely on this idempotence to re-assert the desired agent every
// turn instead of tracking applied state themselves.
#[tokio::test]
async fn apply_agent_switch_commands_skips_set_when_already_on_target() {
    let rt = CommandFakeRuntime::new("planner");
    let sm = manager_with_commands(FakeCommandResolver {
        tables: HashMap::new(),
        fallback: BTreeMap::from([(
            "plan".to_string(),
            ("planner".to_string(), String::new()),
        )]),
    })
    .await;

    let mut messages = vec![user_msg("/plan another step")];

    sm.apply_agent_switch_commands(&Context::background(), &*rt, None, &mut messages)
        .unwrap();

    assert!(rt.set_calls().is_empty());
    assert_eq!(rt.current_agent(), "planner");
    assert_eq!(messages[0].content, "another step");
}

// Go TestApplyAgentSwitchCommands_LeavesInstructionCommandsAlone (:2460):
// rewriting instruction-expansion commands here would silently reinterpret
// text that existing HTTP callers may be sending as literal user input.
#[tokio::test]
async fn apply_agent_switch_commands_leaves_instruction_commands_alone() {
    let rt = CommandFakeRuntime::new("root");
    let sm = manager_with_commands(FakeCommandResolver {
        tables: HashMap::new(),
        fallback: BTreeMap::from([(
            "help".to_string(),
            (String::new(), "Give me help on ${args}".to_string()),
        )]),
    })
    .await;

    let mut messages = vec![user_msg("/help me")];

    sm.apply_agent_switch_commands(&Context::background(), &*rt, None, &mut messages)
        .unwrap();

    assert!(
        rt.set_calls().is_empty(),
        "instruction-expansion commands must not switch agents"
    );
    assert_eq!(rt.current_agent(), "root");
    assert_eq!(messages[0].content, "/help me", "content must be preserved verbatim");
}

// Go TestApplyAgentSwitchCommands_PassesThroughUnknownCommands (:2484).
#[tokio::test]
async fn apply_agent_switch_commands_passes_through_unknown_commands() {
    let rt = CommandFakeRuntime::new("root");
    let sm = manager_with_commands(FakeCommandResolver {
        tables: HashMap::new(),
        fallback: BTreeMap::from([(
            "plan".to_string(),
            ("planner".to_string(), String::new()),
        )]),
    })
    .await;

    let mut messages = vec![user_msg("/random-command with args")];

    sm.apply_agent_switch_commands(&Context::background(), &*rt, None, &mut messages)
        .unwrap();

    assert!(rt.set_calls().is_empty());
    assert_eq!(messages[0].content, "/random-command with args");
}

// Go TestApplyAgentSwitchCommands_IgnoresNonUserRoles (:2504): only
// user-authored input should be able to steer the active agent.
#[tokio::test]
async fn apply_agent_switch_commands_ignores_non_user_roles() {
    let rt = CommandFakeRuntime::new("root");
    let sm = manager_with_commands(FakeCommandResolver {
        tables: HashMap::new(),
        fallback: BTreeMap::from([(
            "plan".to_string(),
            ("planner".to_string(), String::new()),
        )]),
    })
    .await;

    let mut messages = vec![ApiMessage {
        role: MessageRole::Assistant,
        content: "/plan should not switch".to_string(),
        multi_content: Vec::new(),
    }];

    sm.apply_agent_switch_commands(&Context::background(), &*rt, None, &mut messages)
        .unwrap();

    assert!(rt.set_calls().is_empty());
    assert_eq!(messages[0].content, "/plan should not switch");
}

// Go TestApplyAgentSwitchCommands_PropagatesSetCurrentAgentError (:2524):
// a failed switch must surface so RunSession can refuse the turn instead
// of silently proceeding on the wrong agent with a rewritten message.
// Deviation (docs/port/server.md §5): Go's `require.ErrorIs(err, boom)`
// becomes a pin on the rendered Go text — anyhow flattens the cause into
// the message, so there is no typed error left to compare against.
#[tokio::test]
async fn apply_agent_switch_commands_propagates_set_current_agent_error() {
    let rt = CommandFakeRuntime::new("root");
    rt.inner.lock().unwrap().set_err = Some("no such agent".to_string());
    let sm = manager_with_commands(FakeCommandResolver {
        tables: HashMap::new(),
        fallback: BTreeMap::from([(
            "plan".to_string(),
            ("planner".to_string(), String::new()),
        )]),
    })
    .await;

    let mut messages = vec![user_msg("/plan explain X")];

    let err = sm
        .apply_agent_switch_commands(&Context::background(), &*rt, None, &mut messages)
        .unwrap_err();
    assert_eq!(err.to_string(), "switch agent to \"planner\": no such agent");
    assert_eq!(
        messages[0].content, "/plan explain X",
        "content must be untouched when the switch failed"
    );
}

// Go TestApplyAgentSwitchCommands_ResolvesUsingPreSwitchAgent (:2548):
// routing commands live on the source agent (`/plan` on root, targeting
// planner) and are not re-declared on the destination. Resolving after
// the switch would leak the prefix into history.
#[tokio::test]
async fn apply_agent_switch_commands_resolves_using_pre_switch_agent() {
    let rt = CommandFakeRuntime::new("root");
    let sm = manager_with_commands(FakeCommandResolver {
        tables: HashMap::from([
            (
                "root".to_string(),
                BTreeMap::from([(
                    "plan".to_string(),
                    ("planner".to_string(), String::new()),
                )]),
            ),
            ("planner".to_string(), BTreeMap::new()),
        ]),
        fallback: BTreeMap::new(),
    })
    .await;

    let mut messages = vec![user_msg("/plan explain X")];

    sm.apply_agent_switch_commands(&Context::background(), &*rt, None, &mut messages)
        .unwrap();

    assert_eq!(rt.set_calls(), ["planner"]);
    assert_eq!(rt.current_agent(), "planner");
    assert_eq!(messages[0].content, "explain X");
}

// Go TestApplyAgentSwitchCommands_MultiBatchLookupUsesPreBatchAgent (:2575):
// each message's command lookup must consult the agent that owned the
// session at the start of the batch, not whichever agent an earlier switch
// has left the runtime on. Otherwise a batch like [/plan …, /build …]
// silently drops the second prefix when the target sub-agent doesn't
// re-declare `/build` in its own table.
#[tokio::test]
async fn apply_agent_switch_commands_multi_batch_lookup_uses_pre_batch_agent() {
    let rt = CommandFakeRuntime::new("root");
    let sm = manager_with_commands(FakeCommandResolver {
        tables: HashMap::from([
            (
                "root".to_string(),
                BTreeMap::from([
                    (
                        "plan".to_string(),
                        ("planner".to_string(), String::new()),
                    ),
                    ("build".to_string(), ("root".to_string(), String::new())),
                ]),
            ),
            ("planner".to_string(), BTreeMap::new()),
        ]),
        fallback: BTreeMap::new(),
    })
    .await;

    let mut messages = vec![user_msg("/plan step one"), user_msg("/build step two")];

    sm.apply_agent_switch_commands(&Context::background(), &*rt, None, &mut messages)
        .unwrap();

    assert_eq!(messages[0].content, "step one");
    assert_eq!(
        messages[1].content, "step two",
        "/build must be recognized against root's table even after /plan already switched the runtime"
    );
    assert_eq!(rt.current_agent(), "root");
    assert_eq!(rt.set_calls(), ["planner", "root"]);
}

// Go TestApplyAgentSwitchCommands_RollsBackOnBatchFailure (:2607): a
// failed switch mid-batch must not leave the runtime pointing at the
// intermediate agent — the caller aborts the turn, so the next request
// would arrive on the wrong agent otherwise.
#[tokio::test]
async fn apply_agent_switch_commands_rolls_back_on_batch_failure() {
    let rt = CommandFakeRuntime::new("root");
    rt.inner.lock().unwrap().set_err_for_agent =
        HashMap::from([("nonexistent".to_string(), "no such agent".to_string())]);
    let sm = manager_with_commands(FakeCommandResolver {
        tables: HashMap::from([
            (
                "root".to_string(),
                BTreeMap::from([
                    (
                        "plan".to_string(),
                        ("planner".to_string(), String::new()),
                    ),
                    (
                        "bad".to_string(),
                        ("nonexistent".to_string(), String::new()),
                    ),
                ]),
            ),
            (
                "planner".to_string(),
                BTreeMap::from([
                    (
                        "plan".to_string(),
                        ("planner".to_string(), String::new()),
                    ),
                    (
                        "bad".to_string(),
                        ("nonexistent".to_string(), String::new()),
                    ),
                ]),
            ),
        ]),
        fallback: BTreeMap::new(),
    })
    .await;

    let mut messages = vec![user_msg("/plan step one"), user_msg("/bad step two")];

    let err = sm
        .apply_agent_switch_commands(&Context::background(), &*rt, None, &mut messages)
        .unwrap_err();
    assert_eq!(err.to_string(), "switch agent to \"nonexistent\": no such agent");
    assert_eq!(
        rt.current_agent(),
        "root",
        "runtime must be restored to the pre-batch agent"
    );
    assert_eq!(rt.set_calls(), ["planner", "nonexistent", "root"]);
}

// ---------------------------------------------------------------------------
// applyRunModelOverride / applyStoredOverrides tests — Go
// TestApplyStoredOverrides (session_models_test.go:1137) + additive
// apply_run_model_override cases (Go has no direct test yet).
// ---------------------------------------------------------------------------

/// Go `modelSwitchingRuntime` (session_models_test.go:30-127), minimal
/// port: `CurrentAgentName` ("root"), `SupportsModelSwitching` (true),
/// `SetAgentModel` recording overrides ("" deletes) with a settable error.
/// The `availableModels*`/`setAgentModelDelay` channel machinery (lock-
/// contention tests) is not needed by these cases and is dropped.
/// Deviation: the `supports_switching` flag exists because Rust's trait
/// method is always callable — Go's "unsupported" fake simply lacks the
/// method (compile-time guarantee); the flag + call recording pin the
/// same no-call property at runtime.
struct ModelSwitchingRuntime {
    inner: StdMutex<ModelSwitchingState>,
}

#[derive(Default)]
struct ModelSwitchingState {
    current_agent: String,
    supports_switching: bool,
    overrides: BTreeMap<String, String>,
    set_calls: Vec<(String, String)>,
    set_err: Option<String>,
}

impl ModelSwitchingRuntime {
    fn new() -> Arc<Self> {
        Arc::new(Self {
            inner: StdMutex::new(ModelSwitchingState {
                current_agent: "root".to_string(),
                supports_switching: true,
                ..ModelSwitchingState::default()
            }),
        })
    }

    fn set_set_err(&self, msg: &str) {
        self.inner.lock().unwrap().set_err = Some(msg.to_string());
    }

    fn set_supports_switching(&self, yes: bool) {
        self.inner.lock().unwrap().supports_switching = yes;
    }

    fn overrides(&self) -> BTreeMap<String, String> {
        self.inner.lock().unwrap().overrides.clone()
    }

    fn set_calls(&self) -> Vec<(String, String)> {
        self.inner.lock().unwrap().set_calls.clone()
    }
}

#[async_trait]
impl Runtime for ModelSwitchingRuntime {
    fn current_agent_info(&self, ctx: &Context) -> CurrentAgentInfo {
        CurrentAgentInfo {
            name: self.current_agent_name(ctx),
            ..CurrentAgentInfo::default()
        }
    }
    fn current_agent_name(&self, _ctx: &Context) -> String {
        self.inner.lock().unwrap().current_agent.clone()
    }
    fn set_current_agent(&self, _ctx: &Context, agent_name: &str) -> Result<()> {
        self.inner.lock().unwrap().current_agent = agent_name.to_string();
        Ok(())
    }
    fn supports_model_switching(&self) -> bool {
        self.inner.lock().unwrap().supports_switching
    }
    fn set_agent_model(&self, _ctx: &Context, agent_name: &str, model_ref: &str) -> Result<()> {
        let mut st = self.inner.lock().unwrap();
        st.set_calls
            .push((agent_name.to_string(), model_ref.to_string()));
        if let Some(msg) = &st.set_err {
            return Err(Error::Other(anyhow::anyhow!("{}", msg)));
        }
        // Go: SetAgentModel with "" deletes the override.
        if model_ref.is_empty() {
            st.overrides.remove(agent_name);
            return Ok(());
        }
        st.overrides
            .insert(agent_name.to_string(), model_ref.to_string());
        Ok(())
    }
    async fn current_agent_tools(&self, _ctx: &Context) -> Result<Vec<Tool>> {
        Ok(Vec::new())
    }
    async fn restart_toolset(&self, _ctx: &Context, _name: &str) -> Result<()> {
        Ok(())
    }
    async fn emit_startup_info(&self, _ctx: &Context, _sess: &SharedSession, _events: &EventSink) {
    }
    fn emit_agent_info(&self, _ctx: &Context, _events: &EventSink) {}
    fn reset_startup_info(&self) {}
    fn run_stream(&self, _ctx: &Context, _sess: SharedSession) -> mpsc::UnboundedReceiver<Event> {
        let (_tx, rx) = mpsc::unbounded_channel();
        rx
    }
    async fn run(&self, _ctx: &Context, _sess: SharedSession) -> Result<Vec<Message>> {
        Ok(Vec::new())
    }
    fn resume(&self, _ctx: &Context, _req: ResumeRequest) {}
    fn resume_elicitation(
        &self,
        _ctx: &Context,
        _action: ElicitationAction,
        _content: serde_json::Map<String, serde_json::Value>,
        _elicitation_id: Option<&str>,
    ) -> Result<()> {
        Ok(())
    }
    fn session_store(&self) -> Arc<dyn Store> {
        Arc::new(InMemorySessionStore::new())
    }
    async fn summarize(
        &self,
        _ctx: &Context,
        _sess: &SharedSession,
        _additional_prompt: &str,
        _events: &EventSink,
    ) {
    }
    async fn update_session_title(
        &self,
        _ctx: &Context,
        _sess: &SharedSession,
        _title: &str,
    ) -> Result<()> {
        Ok(())
    }
    fn close(&self) -> Result<()> {
        Ok(())
    }
}

impl ServerRuntime for ModelSwitchingRuntime {}

/// A session seeded with model state — Go builds these by assigning
/// `sess.ModelOverrides`/`sess.CustomModelsUsed` literals in tests.
fn session_with_model_state(overrides: &[(&str, &str)], custom: &[&str]) -> SharedSession {
    let mut s = Session::new();
    for (agent, model) in overrides {
        s.agent_model_overrides
            .insert((*agent).to_string(), (*model).to_string());
    }
    s.custom_models_used = custom.iter().map(|m| (*m).to_string()).collect();
    Arc::new(RwLock::new(s))
}

// Go TestApplyStoredOverrides/"no-op when no overrides" (:1140).
#[tokio::test]
async fn apply_stored_overrides_noop_when_no_overrides() {
    let fake = ModelSwitchingRuntime::new();
    apply_stored_overrides(&Context::background(), "sess", &*fake, &BTreeMap::new());
    assert!(fake.overrides().is_empty());
    assert!(fake.set_calls().is_empty());
}

// Go TestApplyStoredOverrides/"no-op when runtime does not support
// switching" (:1149). Go's fakeRuntime lacks SetAgentModel entirely (the
// call would not compile); the Rust fake records calls instead, pinning
// the same no-call property.
#[tokio::test]
async fn apply_stored_overrides_noop_when_runtime_does_not_support_switching() {
    let fake = ModelSwitchingRuntime::new();
    fake.set_supports_switching(false);
    let overrides = BTreeMap::from([("root".to_string(), "openai/gpt-4o".to_string())]);
    apply_stored_overrides(&Context::background(), "sess", &*fake, &overrides);
    assert!(fake.overrides().is_empty());
    assert!(
        fake.set_calls().is_empty(),
        "SetAgentModel must not be called on a non-switching runtime"
    );
}

// Go TestApplyStoredOverrides/"applies each override on the runtime"
// (:1158).
#[tokio::test]
async fn apply_stored_overrides_applies_each_override() {
    let fake = ModelSwitchingRuntime::new();
    let overrides = BTreeMap::from([
        ("root".to_string(), "openai/gpt-4o".to_string()),
        ("researcher".to_string(), "anthropic/claude-sonnet-4-0".to_string()),
    ]);
    apply_stored_overrides(&Context::background(), "sess", &*fake, &overrides);
    let applied = fake.overrides();
    assert_eq!(applied["root"], "openai/gpt-4o");
    assert_eq!(applied["researcher"], "anthropic/claude-sonnet-4-0");
}

// Go TestApplyStoredOverrides/"runtime errors are swallowed (logged) so
// the session still loads" (:1172).
#[tokio::test]
async fn apply_stored_overrides_swallows_runtime_errors() {
    let fake = ModelSwitchingRuntime::new();
    fake.set_set_err("model not in config anymore");
    let overrides = BTreeMap::from([("root".to_string(), "gone/model".to_string())]);
    // Reaching this point without a Result is the assertion (Go
    // require.NotPanics); nothing is applied.
    apply_stored_overrides(&Context::background(), "sess", &*fake, &overrides);
    assert!(fake.overrides().is_empty());
}

// --- additive: applyRunModelOverride (no direct Go test yet) ---------------

// Empty ref: Go returns the noop undo without touching the runtime or
// session.
#[tokio::test]
async fn apply_run_model_override_empty_ref_returns_noop() {
    let fake = ModelSwitchingRuntime::new();
    let sess = session_with_model_state(&[], &[]);
    let rs = ActiveRuntimes::new(fake.clone(), None, None, None, Some(sess.clone()));

    let undo = apply_run_model_override(&Context::background(), &rs, "").unwrap();
    undo.run(&Context::background());

    assert!(fake.set_calls().is_empty());
    assert!(fake.overrides().is_empty());
    assert!(sess.read().unwrap().agent_model_override("root").is_none());
}

// Unsupported runtime: Go returns (noop, ErrModelSwitchingNotSupported);
// the session must not be mutated.
#[tokio::test]
async fn apply_run_model_override_unsupported_switching_errors() {
    let fake = ModelSwitchingRuntime::new();
    fake.set_supports_switching(false);
    let sess = session_with_model_state(&[("root", "old/model")], &["old/model"]);
    let rs = ActiveRuntimes::new(fake.clone(), None, None, None, Some(sess.clone()));

    let err = apply_run_model_override(&Context::background(), &rs, "openai/gpt-4o").unwrap_err();
    assert!(is_session_error(&err, SessionError::ModelSwitchingNotSupported));
    assert_eq!(err.to_string(), "model switching not supported by this runtime");
    assert!(fake.set_calls().is_empty());
    assert_eq!(
        sess.read().unwrap().agent_model_override("root"),
        Some("old/model"),
        "session model state must be untouched"
    );
}

// Success path + undo: the runtime is pinned, the session override is
// updated, and undo restores the runtime's previous override (or "" when
// there was none) plus the full session model state.
#[tokio::test]
async fn apply_run_model_override_success_then_undo_restores_state() {
    let fake = ModelSwitchingRuntime::new();
    // Pre-existing runtime override so the undo has something to roll
    // back to (Go: hadPrev == true).
    fake.inner
        .lock()
        .unwrap()
        .overrides
        .insert("root".to_string(), "old/model".to_string());
    let sess = session_with_model_state(&[("root", "old/model")], &["old/model"]);
    let rs = ActiveRuntimes::new(fake.clone(), None, None, None, Some(sess.clone()));

    let undo = apply_run_model_override(&Context::background(), &rs, "openai/gpt-4o").unwrap();

    assert_eq!(fake.overrides()["root"], "openai/gpt-4o");
    assert_eq!(
        sess.read().unwrap().agent_model_override("root"),
        Some("openai/gpt-4o")
    );
    assert!(sess.read().unwrap().custom_models_used.contains(&"openai/gpt-4o".to_string()));

    undo.run(&Context::background());

    assert_eq!(
        fake.overrides()["root"], "old/model",
        "undo must roll the runtime back to the previous override"
    );
    let (ov, cm) = sess.read().unwrap().model_state_snapshot();
    assert_eq!(ov, BTreeMap::from([("root".to_string(), "old/model".to_string())]));
    assert_eq!(cm, vec!["old/model".to_string()]);
    assert_eq!(
        fake.set_calls(),
        [
            ("root".to_string(), "openai/gpt-4o".to_string()),
            ("root".to_string(), "old/model".to_string()),
        ]
    );
}

// Undo with no previous override: Go's rollback is "" (SetAgentModel with
// "" clears the override).
#[tokio::test]
async fn apply_run_model_override_undo_rolls_back_to_empty_without_prev() {
    let fake = ModelSwitchingRuntime::new();
    let sess = session_with_model_state(&[], &[]);
    let rs = ActiveRuntimes::new(fake.clone(), None, None, None, Some(sess.clone()));

    let undo = apply_run_model_override(&Context::background(), &rs, "openai/gpt-4o").unwrap();
    assert_eq!(sess.read().unwrap().agent_model_override("root"), Some("openai/gpt-4o"));

    undo.run(&Context::background());

    assert!(fake.overrides().is_empty(), "undo's \"\" rollback must clear the override");
    let (ov, cm) = sess.read().unwrap().model_state_snapshot();
    assert!(ov.is_empty());
    assert!(cm.is_empty());
}

// Runtime error: Go returns (noop, err) before mutating the session; the
// error propagates and the session override is untouched.
#[tokio::test]
async fn apply_run_model_override_runtime_error_leaves_session_untouched() {
    let fake = ModelSwitchingRuntime::new();
    fake.set_set_err("model not in config anymore");
    let sess = session_with_model_state(&[], &[]);
    let rs = ActiveRuntimes::new(fake.clone(), None, None, None, Some(sess.clone()));

    let err =
        apply_run_model_override(&Context::background(), &rs, "openai/gpt-4o").unwrap_err();
    assert_eq!(err.to_string(), "model not in config anymore");
    assert!(sess.read().unwrap().agent_model_override("root").is_none());
    assert!(fake.overrides().is_empty());
}

// ---------------------------------------------------------------------------
// sendStreamEvent tests — Go TestSendStreamEvent_CancellationUnblocks
// (session_manager_test.go:238).
// ---------------------------------------------------------------------------

// A send parked on an unattended stream must give up (false) promptly when
// the ctx is cancelled. Go runs this under synctest with a 2s `t.Fatal`
// guard around the goroutine's result; the Rust port keeps the same
// wall-clock guard around the spawned send. Go's event is
// `runtime.SessionTitle("session", "title")` (a constructor helper not
// landed in ruagent); the variant fields are filled directly — version 0
// and empty source are the helper's zero values.
#[tokio::test]
async fn send_stream_event_cancellation_unblocks() {
    let ctx = Context::background();
    let cancel = ctx.cancel.clone();
    // The receive half is held but never drains: the send can only park on
    // the rendezvous permit, exactly like Go's unattended unbuffered chan.
    let (send, _recv) = event_stream();

    let handle = tokio::spawn(async move {
        send_stream_event(
            &ctx,
            &send,
            Event::SessionTitle {
                ctx: AgentContext::new("root"),
                session_id: "session".to_string(),
                title: "title".to_string(),
                version: 0,
                source: String::new(),
            },
        )
        .await
    });
    cancel.cancel();

    let sent = tokio::time::timeout(Duration::from_secs(2), handle)
        .await
        .expect("event send did not stop after cancellation")
        .expect("send task panicked");
    assert!(!sent);
}

// ---------------------------------------------------------------------------
// recallSession stamp — Go `recalled.Message.Recall = msg.Recall`
// (session_manager.go:1696). Additive: no Go test pins the stamp directly;
// this covers the slice-1 recall pump now that qw-d1 landed
// ChatMessage.recall (6263bfa).
// ---------------------------------------------------------------------------

#[tokio::test]
async fn recall_session_stamps_recall_marker_on_message() {
    let store: Arc<dyn Store> = Arc::new(InMemorySessionStore::new());
    let sess = Session::new();
    let sid = sess.id.clone();
    store.add_session(&sess).await.unwrap();

    let sm = new_test_manager(Arc::clone(&store), None).await;
    // Register an active runtime holding the live session — the same shape
    // the run path builds before the recall pump takes over.
    let rt = ActiveRuntimes::new(
        CommandFakeRuntime::new("root"),
        None,
        None,
        None,
        Some(Arc::new(RwLock::new(sess))),
    );
    sm.runtime_sessions.store(sid.clone(), Arc::clone(&rt));

    sm.recall_session(
        &Context::background(),
        &sid,
        QueuedMessage {
            id: "q1".to_string(),
            content: "remember this".to_string(),
            multi_content: Vec::new(),
            recall: true,
        },
    )
    .await
    .unwrap();

    // The recalled message carries the stamp in the live session (the store
    // update preserves stored messages, matching Go UpdateSession).
    let live = rt.session_handle().expect("live session registered");
    {
        let guard = live.read().unwrap();
        let last = guard.messages.last().expect("recalled message appended");
        let stamped = last.message.as_ref().expect("item carries a message");
        assert!(stamped.message.recall, "recall marker must be stamped");
        assert_eq!(stamped.message.content, "remember this");
    }
    let stored = store.get_session(&sid).await.unwrap();
    assert_eq!(stored.id, sid);
}

// ---------------------------------------------------------------------------
// Automatic title jobs — Go `startAutoTitle` / `runAutoTitle`
// (session_manager.go:1894-1964). Go pins these through RunSession + the
// sessiontitle package; the ruagent port tests them directly through the
// [`TitlePlanner`] seam (docs/port/server.md §5).
// ---------------------------------------------------------------------------

/// Go `sessiontitle.Prepare` stand-in: hands out a fixed attempt while the
/// budget lasts. Go's `Prepare` re-evaluates eligibility on every call (nil
/// once the session is titled or refined), so the budget models "no longer
/// eligible" on later calls — including the recursion after a published
/// title in `runAutoTitle`.
struct BudgetPlanner {
    start: TitleState,
    generate: TitleGenerateFn,
    budget: StdMutex<usize>,
}

impl BudgetPlanner {
    fn new(start: TitleState, generate: TitleGenerateFn, budget: usize) -> Arc<Self> {
        Arc::new(Self {
            start,
            generate,
            budget: StdMutex::new(budget),
        })
    }
}

impl TitlePlanner for BudgetPlanner {
    fn prepare(
        &self,
        _sess: &SharedSession,
        _title_gen: Option<&Generator>,
    ) -> Option<TitleAttempt> {
        let mut budget = self.budget.lock().unwrap_or_else(|e| e.into_inner());
        if *budget == 0 {
            return None;
        }
        *budget -= 1;
        Some(TitleAttempt {
            start: self.start.clone(),
            generate: Arc::clone(&self.generate),
        })
    }
}

/// Go `Attempt.Generate`: spends one claim through the store
/// (`ClaimAutoTitle(start)`) first, then returns the generated title. The
/// claim rides as the `TitleState` (ruagent's claim type).
fn claiming_gen(title: String) -> TitleGenerateFn {
    Arc::new(move |_ctx: &Context, sess: &SharedSession, store: Arc<dyn Store>| {
        // The async block must be 'static: own the session handle.
        let sess = Arc::clone(sess);
        let title = title.clone();
        Box::pin(async move {
            let start = { sess.read().unwrap_or_else(|e| e.into_inner()).title_state() };
            let mut probe = sess.read().unwrap_or_else(|e| e.into_inner()).clone();
            let (claim, applied) = probe
                .claim_auto_title(Some(store.as_ref()), start)
                .await
                .map_err(|e| Error::Other(anyhow::anyhow!(e)))?;
            if !applied {
                // Go's Generate swallows a rejected claim into ("", ...).
                return Ok((TitleState::default(), String::new()));
            }
            Ok((claim, title))
        })
    })
}

/// Shared fixture: a stored session with one user message, a manager built
/// with the given planner, and an active runtime holding the live session —
/// the shape `runAutoTitle` finds when RunSession starts the initial job.
struct TitleFixture {
    sm: Arc<SessionManager>,
    rs: Arc<ActiveRuntimes>,
    sess: SharedSession,
    sid: String,
    store: Arc<dyn Store>,
}

async fn title_fixture(planner: Option<Arc<dyn TitlePlanner>>) -> TitleFixture {
    let store: Arc<dyn Store> = Arc::new(InMemorySessionStore::new());
    let session = Session::new().with_user_message("hello");
    let sid = session.id.clone();
    store.add_session(&session).await.unwrap();

    let mut opts: Vec<SessionManagerOpt> = Vec::new();
    if let Some(planner) = planner {
        opts.push(with_title_planner(planner));
    }
    let sm = new_session_manager(
        &Context::background(),
        Sources::new(),
        Arc::clone(&store),
        Duration::from_secs(0),
        RuntimeConfig::default(),
        opts,
    )
    .await;

    let sess: SharedSession = Arc::new(RwLock::new(session));
    let rs = ActiveRuntimes::new(
        CommandFakeRuntime::new("root"),
        None,
        None,
        None,
        Some(Arc::clone(&sess)),
    );
    sm.runtime_sessions.store(sid.clone(), Arc::clone(&rs));
    TitleFixture {
        sm,
        rs,
        sess,
        sid,
        store,
    }
}

/// Bounded poll (1ms steps, 5s cap): the Rust stand-in for Go's synctest-
/// driven waits. Avoids fixed sleeps while staying deterministic under
/// `wait_for`'s success condition.
async fn wait_for(cond: impl Fn() -> bool) {
    tokio::time::timeout(
        Duration::from_secs(5),
        async {
            loop {
                if cond() {
                    return;
                }
                tokio::time::sleep(Duration::from_millis(1)).await;
            }
        },
    )
    .await
    .expect("condition never became true within 5s");
}

fn expect_no_event(rx: &mut mpsc::Receiver<Event>, what: &str) {
    // Empty = the job may still hold the sender; Disconnected = the job
    // ended without publishing. Both mean "no event".
    match rx.try_recv() {
        Err(mpsc::error::TryRecvError::Empty) | Err(mpsc::error::TryRecvError::Disconnected) => {}
        Ok(event) => panic!("{what}: no title event may be published, got {event:?}"),
    }
}

// Go TestStartAutoTitle_NoEligibleTitle (prepare → nil): the default planner
// reports no eligible title, so no job starts.
#[tokio::test]
async fn start_auto_title_default_planner_reports_ineligible() {
    let fx = title_fixture(None).await;
    let (tx, mut rx) = title_event_channel();

    let started = fx
        .sm
        .start_auto_title(&Context::background(), &fx.rs, &fx.sess, None, Some(tx));
    assert!(
        !started,
        "the default planner (Go Prepare → nil) must report ineligible"
    );
    assert!(!fx.rs.has_initial_title_job(), "no title job may run");
    expect_no_event(&mut rx, "ineligible start");
}

// Go runAutoTitle publish path: a successful initial job bumps the version,
// stamps source "auto", retires the job before the event, and replays it in
// the session log (rs.done is None → API-owned).
#[tokio::test]
async fn start_auto_title_publishes_versioned_event() {
    let gen = claiming_gen("Test Session".to_string());
    // Budget 1: the recursion after publish finds nothing eligible.
    let planner = BudgetPlanner::new(TitleState::default(), gen, 1);
    let fx = title_fixture(Some(planner)).await;
    let (tx, mut rx) = title_event_channel();
    let (root_tx, root_rx) = oneshot::channel::<()>();

    let started = fx.sm.start_auto_title(
        &Context::background(),
        &fx.rs,
        &fx.sess,
        Some(root_rx),
        Some(tx),
    );
    assert!(started);

    let event = tokio::time::timeout(Duration::from_secs(5), rx.recv())
        .await
        .expect("title event timed out")
        .expect("title event channel closed");
    match event {
        Event::SessionTitle {
            session_id,
            title,
            version,
            source,
            ..
        } => {
            assert_eq!(session_id, fx.sid);
            assert_eq!(title, "Test Session");
            assert_eq!(version, 1, "the committed state bumps the version");
            assert_eq!(source, TitleSource::Auto.as_str());
        }
        other => panic!("expected SessionTitle, got {other:?}"),
    }

    // Publish retires the job BEFORE the event lands (Go's ordering).
    assert!(!fx.rs.has_initial_title_job(), "the job must be retired");

    // The live session and the store carry the committed state.
    {
        let live = fx.sess.read().unwrap();
        assert_eq!(live.title, "Test Session");
        assert_eq!(live.title_source, TitleSource::Auto);
        assert_eq!(live.title_version, 1);
        assert_eq!(live.title_auto_attempts, 1);
    }
    let stored = fx.store.get_session(&fx.sid).await.unwrap();
    assert_eq!(stored.title, "Test Session");
    assert_eq!(stored.title_source, TitleSource::Auto);
    assert_eq!(stored.title_version, 1);

    // The replay log got the event (startAutoTitle ensured the log).
    let (seq, has_log) = fx.sm.last_event_seq(&fx.sid);
    assert!(has_log, "API-owned session gets a replay log");
    assert_eq!(seq, 1);
    let _ = root_tx;
}

// Go's supersession guard (`state != claim` → skip): a manual rename landing
// while the job generates makes the claim stale — nothing publishes, no
// panic, and the clear path finds a non-empty title.
#[tokio::test]
async fn start_auto_title_manual_supersession_publishes_nothing() {
    let gen: TitleGenerateFn = Arc::new(
        |_ctx: &Context, sess: &SharedSession, store: Arc<dyn Store>| {
            // The async block must be 'static: own the session handle.
            let sess = Arc::clone(sess);
            Box::pin(async move {
                let start = { sess.read().unwrap_or_else(|e| e.into_inner()).title_state() };
                let mut probe = sess.read().unwrap_or_else(|e| e.into_inner()).clone();
                let (claim, applied) = probe
                    .claim_auto_title(Some(store.as_ref()), start)
                    .await
                    .map_err(|e| Error::Other(anyhow::anyhow!(e)))?;
                assert!(applied, "the claim must apply on a fresh session");
                // The concurrent manual rename (Go: SaveManualTitle) lands
                // in the store and on the live handle while we generate.
                let (_, _) = probe
                    .save_manual_title(Some(store.as_ref()), "Manual", -1)
                    .await
                    .map_err(|e| Error::Other(anyhow::anyhow!(e)))?;
                {
                    let mut live = sess.write().unwrap_or_else(|e| e.into_inner());
                    live.title = "Manual".to_string();
                    live.title_source = TitleSource::Manual;
                    live.title_version = 1;
                }
                Ok((claim, "Auto Title".to_string()))
            })
        },
    );
    let planner = BudgetPlanner::new(TitleState::default(), gen, 1);
    let fx = title_fixture(Some(planner)).await;
    let (tx, mut rx) = title_event_channel();
    let (root_tx, root_rx) = oneshot::channel::<()>();

    assert!(fx
        .sm
        .start_auto_title(&Context::background(), &fx.rs, &fx.sess, Some(root_rx), Some(tx)));

    // Fire the root-stream signal so the initial job's clear-wait ends.
    root_tx.send(()).unwrap();
    wait_for(|| !fx.rs.has_initial_title_job()).await;

    // The stale claim was rejected (no versioned event) and the clear path
    // found a non-empty title (no clear event either).
    expect_no_event(&mut rx, "manual supersession");
    {
        let live = fx.sess.read().unwrap();
        assert_eq!(live.title, "Manual", "the manual title survives");
        assert_eq!(live.title_source, TitleSource::Manual);
    }
    let stored = fx.store.get_session(&fx.sid).await.unwrap();
    assert_eq!(stored.title, "Manual");
    assert_eq!(stored.title_source, TitleSource::Manual);
}

// Go's clear path: an empty generated title publishes the zero-value clear
// event (version 0, source "") only AFTER the root stream starts.
#[tokio::test]
async fn start_auto_title_empty_title_clears_after_root_started() {
    let gen = claiming_gen(String::new());
    let planner = BudgetPlanner::new(TitleState::default(), gen, 1);
    let fx = title_fixture(Some(planner)).await;
    let (tx, mut rx) = title_event_channel();
    let (root_tx, root_rx) = oneshot::channel::<()>();

    assert!(fx
        .sm
        .start_auto_title(&Context::background(), &fx.rs, &fx.sess, Some(root_rx), Some(tx)));

    // Before the root stream starts the job must not publish the clear.
    expect_no_event(&mut rx, "before root stream start");
    root_tx.send(()).unwrap();
    wait_for(|| !fx.rs.has_initial_title_job()).await;

    let event = tokio::time::timeout(Duration::from_secs(5), rx.recv())
        .await
        .expect("clear event timed out")
        .expect("title event channel closed");
    match event {
        Event::SessionTitle {
            session_id,
            title,
            version,
            source,
            ..
        } => {
            assert_eq!(session_id, fx.sid);
            assert_eq!(title, "", "the clear event carries the empty title");
            assert_eq!(version, 0, "Go SessionTitle's zero version");
            assert_eq!(source, "", "Go SessionTitle's zero source");
        }
        other => panic!("expected SessionTitle, got {other:?}"),
    }
    // The session was never titled.
    let live = fx.sess.read().unwrap();
    assert!(live.title_snapshot().is_empty());
}

// Go's cancelled-wait path: with a nil rootStarted channel only ctx ends
// the wait; cancelling the title job (cancelTitleJob) retires it without
// publishing.
#[tokio::test]
async fn start_auto_title_cancelled_job_skips_clear() {
    let gen = claiming_gen(String::new());
    let planner = BudgetPlanner::new(TitleState::default(), gen, 1);
    let fx = title_fixture(Some(planner)).await;
    let (tx, mut rx) = title_event_channel();

    // root_started is None: Go's nil channel — only ctx ends the wait.
    assert!(fx
        .sm
        .start_auto_title(&Context::background(), &fx.rs, &fx.sess, None, Some(tx)));

    // Cancelling the title job ends the wait without publishing (the job
    // parks on ctx; the cancel fires either before or during the wait).
    fx.rs.cancel_title_job();
    wait_for(|| !fx.rs.has_initial_title_job()).await;
    expect_no_event(&mut rx, "cancelled title job");
}

// Go's single-job guard: a second start while a job is active returns false
// (startTitleJob → !ok), and cancelTitleJob clears the job state.
#[tokio::test]
async fn start_auto_title_while_active_returns_false() {
    // Generate parks on a release signal so the first job is still active
    // when the second start arrives.
    let (release_tx, release_rx) = oneshot::channel::<()>();
    let release = Arc::new(StdMutex::new(Some(release_rx)));
    let gen: TitleGenerateFn = Arc::new(
        move |_ctx: &Context, _sess: &SharedSession, _store: Arc<dyn Store>| {
            let release = Arc::clone(&release);
            Box::pin(async move {
                // Scope the guard: it must not be held across the await
                // (std guards are not Send).
                let mut receiver = release
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .take();
                if let Some(rx) = receiver.as_mut() {
                    let _ = rx.await;
                }
                Ok((TitleState::default(), String::new()))
            })
        },
    );
    let planner = BudgetPlanner::new(TitleState::default(), gen, 2);
    let fx = title_fixture(Some(planner)).await;
    let (tx, mut rx) = title_event_channel();

    assert!(fx
        .sm
        .start_auto_title(&Context::background(), &fx.rs, &fx.sess, None, Some(tx.clone())));
    // The first job is still generating: a second start must refuse.
    assert!(
        !fx
            .sm
            .start_auto_title(&Context::background(), &fx.rs, &fx.sess, None, Some(tx)),
        "a running title job refuses a second start"
    );
    assert!(
        fx.rs.has_initial_title_job(),
        "the active job stays registered"
    );

    // Release the generator and cancel: cancellation clears the job state
    // (Go cancelTitleJob takes the cancel token; finishTitleJob retires).
    release_tx.send(()).unwrap();
    fx.rs.cancel_title_job();
    wait_for(|| !fx.rs.has_initial_title_job()).await;
    expect_no_event(&mut rx, "active-job refusal");
}

// ---------------------------------------------------------------------------
// Session mutators — Go `ToggleToolApproval` / `UpdateSessionPermissions` /
// `UpdateSessionTitle(WithState)` / `UpdateSessionTokens` /
// `SetSessionStarred` (session_manager.go:1760-1891, 2451-2466).
// ---------------------------------------------------------------------------

// Go TestToggleToolApproval_RoundTripsThroughSafetyMode
// (safety_policy_test.go:88): on ⇒ autonomous, off ⇒ back to the legacy
// default (empty policy, read-only auto-approve) rather than explicit
// strict.
//
// Deviation: Go asserts on the live `*Session` object (its in-memory store
// shares the pointer); ruagent's store hands out owned clones, so the
// assertions read the store row after each toggle.
#[tokio::test]
async fn toggle_tool_approval_round_trips_through_safety_mode() {
    let store: Arc<dyn Store> = Arc::new(InMemorySessionStore::new());
    let session = Session::new();
    let sid = session.id.clone();
    store.add_session(&session).await.unwrap();
    let sm = new_test_manager(Arc::clone(&store), None).await;

    // On: the legacy blanket approval routes to Autonomous.
    sm.toggle_tool_approval(&Context::background(), &sid).await.unwrap();
    let stored = store.get_session(&sid).await.unwrap();
    assert_eq!(stored.get_safety_policy(), SafetyPolicy::Autonomous);
    assert!(stored.is_tools_approved());

    // Off: back to the legacy default, not explicit strict.
    sm.toggle_tool_approval(&Context::background(), &sid).await.unwrap();
    let stored = store.get_session(&sid).await.unwrap();
    assert_eq!(stored.get_safety_policy(), SafetyPolicy::Legacy);
    assert!(!stored.is_tools_approved());
}

// Go TestToggleToolApproval_RestoresExplicitMode (safety_policy_test.go:103):
// an explicit balanced choice must survive a toggle round-trip instead of
// being discarded for the legacy default.
#[tokio::test]
async fn toggle_tool_approval_restores_explicit_mode() {
    let store: Arc<dyn Store> = Arc::new(InMemorySessionStore::new());
    let session = Session::new().with_safety_policy(SafetyPolicy::Balanced);
    let sid = session.id.clone();
    store.add_session(&session).await.unwrap();
    let sm = new_test_manager(Arc::clone(&store), None).await;

    sm.toggle_tool_approval(&Context::background(), &sid).await.unwrap();
    let stored = store.get_session(&sid).await.unwrap();
    assert_eq!(stored.get_safety_policy(), SafetyPolicy::Autonomous);

    sm.toggle_tool_approval(&Context::background(), &sid).await.unwrap();
    let stored = store.get_session(&sid).await.unwrap();
    assert_eq!(stored.get_safety_policy(), SafetyPolicy::Balanced);
    assert!(!stored.is_tools_approved());
}

// Additive: Go's toggle tests only reach the inactive branch; the active
// branch (toggle under modelSwitch through updateActiveSession) is pinned
// here through the same round-trip sequence.
#[tokio::test]
async fn toggle_tool_approval_active_session_mutates_live_and_store() {
    let store: Arc<dyn Store> = Arc::new(InMemorySessionStore::new());
    let session = Session::new();
    let sid = session.id.clone();
    store.add_session(&session).await.unwrap();
    let live: SharedSession = Arc::new(RwLock::new(session));
    let sm = new_test_manager(Arc::clone(&store), None).await;
    let rs = ActiveRuntimes::new(
        CommandFakeRuntime::new("root"),
        None,
        None,
        None,
        Some(Arc::clone(&live)),
    );
    sm.runtime_sessions.store(sid.clone(), Arc::clone(&rs));

    sm.toggle_tool_approval(&Context::background(), &sid).await.unwrap();
    {
        let live_guard = live.read().unwrap();
        assert_eq!(live_guard.get_safety_policy(), SafetyPolicy::Autonomous);
        assert!(live_guard.is_tools_approved());
    }
    let stored = store.get_session(&sid).await.unwrap();
    assert_eq!(stored.get_safety_policy(), SafetyPolicy::Autonomous);
}

// Go TestUpdateSessionPermissionsUsesActiveSession
// (session_manager_test.go:1138): the permissions land on the live handle,
// active state wins over the stale store clone, and a later runtime save
// retains the update.
//
// Deviation: Go mutates `perms.Allow[0]` after the call to pin the clone;
// the ruagent port takes an owned `Option<PermissionsConfig>`, so a caller
// mutation cannot leak by construction — the ownership is the clone.
async fn update_session_permissions_uses_active_session(store: Arc<dyn Store>) {
    let mut stored = Session::new();
    stored.set_title("stored");
    stored.permissions = Some(PermissionsConfig {
        allow: vec!["old".to_string()],
        ..Default::default()
    });
    let sid = stored.id.clone();
    store.add_session(&stored).await.unwrap();

    // The live handle diverges from the store row (Go shares the *Session
    // pointer with its in-memory store; ruagent's store hands out clones).
    let mut live_session = stored.clone();
    live_session.set_title("live");
    let live: SharedSession = Arc::new(RwLock::new(live_session));

    let sm = new_test_manager(Arc::clone(&store), None).await;
    let rs = ActiveRuntimes::new(
        CommandFakeRuntime::new("root"),
        None,
        None,
        None,
        Some(Arc::clone(&live)),
    );
    sm.runtime_sessions.store(sid.clone(), Arc::clone(&rs));

    let perms = PermissionsConfig {
        allow: vec!["new".to_string()],
        deny: vec!["dangerous".to_string()],
        ..Default::default()
    };
    sm.update_session_permissions(&Context::background(), &sid, Some(perms))
        .await
        .unwrap();

    assert_eq!(
        live.read().unwrap().permissions.clone().unwrap().allow,
        vec!["new".to_string()],
        "the live handle carries the grant"
    );

    // Active state must win over the stale store clone.
    let got = sm.get_session(&Context::background(), &sid).await.unwrap();
    assert_eq!(got.title_snapshot(), "live");
    assert_eq!(got.permissions.clone().unwrap().allow, vec!["new".to_string()]);

    // A later runtime save must retain the policy update.
    {
        let mut live_guard = live.write().unwrap();
        live_guard.set_title("saved later");
    }
    let snapshot = live.read().unwrap().clone();
    store.update_session(&snapshot).await.unwrap();
    let reloaded = store.get_session(&sid).await.unwrap();
    assert_eq!(reloaded.title_snapshot(), "saved later");
    assert_eq!(reloaded.permissions.clone().unwrap().allow, vec!["new".to_string()]);
    assert_eq!(reloaded.permissions.clone().unwrap().deny, vec!["dangerous".to_string()]);
}

// Go runs TestUpdateSessionPermissionsUsesActiveSession over both the
// in-memory and sqlite stores. Deviation: ruagent's SqliteSessionStore
// carries no permissions column yet (Go's `permissions_json` has no Rust
// counterpart — a runtime-store gap, docs/port/server.md §5), so the port
// runs the in-memory backend only. The helper keeps the store injected so
// the sqlite variant is a one-line re-add once the column lands.
#[tokio::test]
async fn update_session_permissions_uses_active_session_in_memory() {
    update_session_permissions_uses_active_session(Arc::new(InMemorySessionStore::new())).await;
}

// Go TestUpdateSessionPermissionsConcurrentReads
// (session_manager_test.go:1199): 100 updates race 100 reads without an
// error. Deviation: Go's reader also calls GetSessionSnapshot (not landed
// in ruagent yet); the port reads through GetSession.
#[tokio::test]
async fn update_session_permissions_concurrent_reads() {
    let store: Arc<dyn Store> = Arc::new(InMemorySessionStore::new());
    let session = Session::new();
    let sid = session.id.clone();
    store.add_session(&session).await.unwrap();
    store.update_session(&session).await.unwrap();

    let sm = new_test_manager(Arc::clone(&store), None).await;
    let live: SharedSession = Arc::new(RwLock::new(session));
    let rs = ActiveRuntimes::new(
        CommandFakeRuntime::new("root"),
        None,
        None,
        None,
        Some(Arc::clone(&live)),
    );
    sm.runtime_sessions.store(sid.clone(), Arc::clone(&rs));

    let writer_sm = Arc::clone(&sm);
    let writer_sid = sid.clone();
    let writer = tokio::spawn(async move {
        for i in 0..100 {
            let perms = PermissionsConfig {
                allow: vec![i.to_string()],
                ..Default::default()
            };
            if let Err(e) = writer_sm
                .update_session_permissions(&Context::background(), &writer_sid, Some(perms))
                .await
            {
                return Some(format!("update {i}: {e}"));
            }
        }
        None
    });
    let reader_sm = Arc::clone(&sm);
    let reader = tokio::spawn(async move {
        for _ in 0..100 {
            let got = reader_sm.get_session(&Context::background(), &sid).await.unwrap();
            if let Some(p) = &got.permissions {
                let _ = &p.allow;
            }
        }
    });

    let (wrote, _) = tokio::join!(writer, reader);
    assert_eq!(wrote.unwrap(), None, "concurrent update/read must not error");
}

// Go TestServer_RenamesAttachedSessionBeforeFirstTurn
// (title_lifecycle_test.go:277): renaming an attached session that has no
// store row yet creates the row (Go `RenameTitle`) and commits Manual state.
//
// Deviation: Go's test sets `done` non-nil (an attached view drops the
// event); the ruagent port uses an API-owned runtime (done None) so the
// versioned title event also lands in the replay log — asserted below.
#[tokio::test]
async fn update_session_title_renames_attached_session_before_first_turn() {
    let store: Arc<dyn Store> = Arc::new(InMemorySessionStore::new());
    let sm = new_test_manager(Arc::clone(&store), None).await;
    let session = Session::new();
    let sid = session.id.clone();
    let live: SharedSession = Arc::new(RwLock::new(session));
    let rs = ActiveRuntimes::new(
        CommandFakeRuntime::new("root"),
        None,
        None,
        None,
        Some(Arc::clone(&live)),
    );
    sm.runtime_sessions.store(sid.clone(), Arc::clone(&rs));

    let st = sm
        .update_session_title_with_state(&Context::background(), &sid, "Named Early")
        .await
        .unwrap();
    assert_eq!(st.title, "Named Early");
    assert_eq!(st.source, TitleSource::Manual);
    assert_eq!(st.version, 1);

    let stored = store.get_session(&sid).await.unwrap();
    assert_eq!(stored.title_state(), st, "the store row was created with the committed state");

    // The live handle carries the merged title.
    assert_eq!(live.read().unwrap().title_snapshot(), "Named Early");

    // The versioned title event replayed into the log.
    let (seq, has_log) = sm.last_event_seq(&sid);
    assert!(has_log);
    assert_eq!(seq, 1);
}

// Go TestServer_InactivePatchStaysNonStreamingAndExhaustedEmitsClear
// (title_lifecycle_test.go:293) — the inactive-PATCH half: renaming a
// detached session must not create an event log. (Go also reads
// GetSessionSnapshot for the Streaming flag; ruagent has no snapshot
// method yet — deviation noted in docs/port/server.md §5.)
#[tokio::test]
async fn update_session_title_inactive_rename_creates_no_event_log() {
    let store: Arc<dyn Store> = Arc::new(InMemorySessionStore::new());
    let session = Session::new();
    let sid = session.id.clone();
    store.add_session(&session).await.unwrap();
    let sm = new_test_manager(Arc::clone(&store), None).await;

    let st = sm
        .update_session_title_with_state(&Context::background(), &sid, "Renamed Offline")
        .await
        .unwrap();
    assert_eq!(st.title, "Renamed Offline");
    assert_eq!(st.source, TitleSource::Manual);

    let (seq, has_log) = sm.last_event_seq(&sid);
    assert!(!has_log, "an inactive rename must not create a replay log");
    assert_eq!(seq, 0);

    let stored = store.get_session(&sid).await.unwrap();
    assert_eq!(stored.title_snapshot(), "Renamed Offline");
}

// Additive: Go has no direct manager test for these two store pass-throughs
// (SetSessionStarred appears only as a mux-contention probe in
// TestSessionManager_AvailableSessionModels_DoesNotHoldMuxDuringRuntimeIO,
// pending the model-listing slice).
#[tokio::test]
async fn session_tokens_and_starred_pass_through_to_store() {
    let store: Arc<dyn Store> = Arc::new(InMemorySessionStore::new());
    let session = Session::new();
    let sid = session.id.clone();
    store.add_session(&session).await.unwrap();
    let sm = new_test_manager(Arc::clone(&store), None).await;

    sm.update_session_tokens(&Context::background(), &sid, 10, 20, 1.25)
        .await
        .unwrap();
    sm.set_session_starred(&Context::background(), &sid, true).await.unwrap();

    let stored = store.get_session(&sid).await.unwrap();
    assert_eq!(stored.input_tokens, 10);
    assert_eq!(stored.output_tokens, 20);
    assert_eq!(stored.cost, 1.25);
    assert!(stored.starred);

    sm.set_session_starred(&Context::background(), &sid, false).await.unwrap();
    let stored = store.get_session(&sid).await.unwrap();
    assert!(!stored.starred);
}