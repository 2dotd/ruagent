//! Port of docker-agent `pkg/session/working_dir.go` — workspace-root
//! provenance: capture the effective root at session creation, resolve the
//! owning root fail-closed.
//!
//! Deviations:
//! - Go's `ResolveWorkingDir` takes a `context.Context`, a nil-checked
//!   `*Session` and a possibly-nil `Lookup`; Rust stores take no context and
//!   the crate models Go's nullable arguments as `Option`
//!   (`Option<&Session>`, `Option<Lookup>`) so the nil failure modes stay
//!   representable. Go's `Lookup` result `(nil, nil)` has no counterpart:
//!   `Lookup` returns `Result<Session>`, so a nil parent without an error is
//!   unrepresentable (missing ids are errors, like the stores' not-found).
//! - Go's `ErrWorkingDirUnavailable` sentinel becomes the message constant
//!   [`ERR_WORKING_DIR_UNAVAILABLE`] plus the [`is_working_dir_unavailable`]
//!   classifier — the crate's flattened-message pattern (cf.
//!   `store::is_not_found`); wrapped messages keep the sentinel as a prefix.
//! - Rust std has no `filepath.Clean`; [`path_clean`] reimplements Go's Unix
//!   lexical clean (the only shape `validate_stored_working_dir` accepts).

use std::collections::HashSet;

use futures::future::BoxFuture;
use ruagent_core::{Error, Result};

use super::Session;

/// Go `ErrWorkingDirUnavailable`: returned by [`resolve_working_dir`] when
/// neither the session nor any ancestor carries a usable workspace root.
/// Callers must treat it as "no workspace" — never substitute the viewer's
/// process cwd, which could belong to a different workspace than the one
/// that owned the session's files.
pub const ERR_WORKING_DIR_UNAVAILABLE: &str = "session working directory unavailable";

/// Go `maxWorkingDirAncestry`: bounds how many sessions (including the
/// starting one) [`resolve_working_dir`] inspects while walking parent links,
/// protecting against corrupt stores with very deep or cyclic parent chains.
const MAX_WORKING_DIR_ANCESTRY: usize = 32;

/// Go `Lookup`: loads a session by id. `Store::get_session` satisfies it
/// (wrap the store in an `Arc` and box the call); tests supply map-backed
/// stubs. Deviation: no `context.Context` (Rust stores take none) and the
/// result is an owned `Session` (Go's `*Session`).
/// `Send + Sync` so futures holding it across awaits stay spawnable.
pub type Lookup = Box<dyn Fn(&str) -> BoxFuture<'_, Result<Session>> + Send + Sync>;

/// Whether an error is Go's `ErrWorkingDirUnavailable` (wrapped messages
/// keep the sentinel as a prefix, like the crate's flattened classifiers).
pub fn is_working_dir_unavailable(e: &Error) -> bool {
    e.to_string().contains(ERR_WORKING_DIR_UNAVAILABLE)
}

/// Go `fmt.Errorf("%w: ...", ErrWorkingDirUnavailable, ...)`.
fn wd_unavailable(detail: impl std::fmt::Display) -> Error {
    Error::Other(anyhow::anyhow!("{ERR_WORKING_DIR_UNAVAILABLE}: {detail}"))
}

/// Go `filepath.Clean` on Unix (lexical, no I/O): collapses duplicate
/// separators, drops `.` elements, resolves `..` against the preceding
/// element (never above the root for absolute paths; leading `..` survives
/// for relative ones), strips trailing separators; empty input is ".".
fn path_clean(path: &str) -> String {
    if path.is_empty() {
        return ".".to_string();
    }
    let absolute = path.starts_with('/');
    let mut stack: Vec<&str> = Vec::new();
    for part in path.split('/') {
        match part {
            "" | "." => {}
            ".." => match stack.last().copied() {
                Some("..") => stack.push(".."),
                Some(_) => {
                    stack.pop();
                }
                None => {
                    if !absolute {
                        stack.push("..");
                    }
                }
            },
            p => stack.push(p),
        }
    }
    let mut cleaned = stack.join("/");
    if absolute {
        cleaned = format!("/{cleaned}");
    }
    if cleaned.is_empty() {
        ".".to_string()
    } else {
        cleaned
    }
}

/// Go `CaptureLocalWorkingDir`: returns the absolute effective workspace
/// root for a session being created on a surface with a LOCAL workspace.
/// `configured` is the surface's configured working directory (e.g.
/// `--working-dir`); when it is empty the process cwd — captured once, at
/// creation/startup time — is the workspace. Remote or headless surfaces
/// without a local workspace must not call this: their sessions
/// intentionally keep an empty working dir.
pub fn capture_local_working_dir(configured: &str) -> Result<String> {
    let configured = configured.trim();
    if configured.is_empty() {
        let cwd = std::env::current_dir()
            .map_err(|e| Error::Other(anyhow::anyhow!("capturing workspace root: {e}")))?;
        return Ok(path_clean(&cwd.to_string_lossy()));
    }
    let abs = if std::path::Path::new(configured).is_absolute() {
        configured.to_string()
    } else {
        let cwd = std::env::current_dir()
            .map_err(|e| Error::Other(anyhow::anyhow!("capturing workspace root: {e}")))?;
        cwd.join(configured).to_string_lossy().into_owned()
    };
    Ok(path_clean(&abs))
}

/// Go `ResolveWorkingDir`: returns the workspace root that owns `sess`. It
/// prefers the session's own persisted working dir and, for old persisted
/// sub-sessions that predate creation-time provenance, walks the parent
/// chain (bounded, cycle-safe) until an ancestor provides one. Stored values
/// must be absolute and well-formed; anything else fails with
/// [`ERR_WORKING_DIR_UNAVAILABLE`] rather than being resolved against the
/// current process cwd. The workspace directory is not required to still
/// exist — a deleted workspace is still valid provenance.
pub async fn resolve_working_dir(sess: Option<&Session>, lookup: Option<Lookup>) -> Result<String> {
    let Some(initial) = sess else {
        return Err(wd_unavailable("nil session"));
    };
    // Walk on copied scalars: the chain mixes the caller's session with
    // parent sessions owned by this frame.
    let (mut cur_id, mut cur_working_dir, mut cur_parent) = (
        initial.id.clone(),
        initial.working_dir.clone(),
        initial.parent_id.clone(),
    );
    let mut visited: HashSet<String> = HashSet::with_capacity(4);
    for _ in 0..MAX_WORKING_DIR_ANCESTRY {
        if !cur_working_dir.is_empty() {
            validate_stored_working_dir(&cur_working_dir)
                .map_err(|e| wd_unavailable(format!("session {cur_id}: {e}")))?;
            return Ok(cur_working_dir);
        }
        if cur_parent.is_empty() {
            return Err(wd_unavailable(format!(
                "session {cur_id} has no workspace root and no parent"
            )));
        }
        if !cur_id.is_empty() {
            visited.insert(cur_id.clone());
        }
        if visited.contains(&cur_parent) {
            return Err(wd_unavailable(format!(
                "parent chain cycle at session {cur_parent}"
            )));
        }
        let Some(lookup) = lookup.as_ref() else {
            return Err(wd_unavailable(format!(
                "session {cur_id} needs parent lookup but none was provided"
            )));
        };
        let parent = lookup(&cur_parent)
            .await
            .map_err(|e| wd_unavailable(format!("loading parent {cur_parent}: {e}")))?;
        if parent.id != cur_parent {
            return Err(wd_unavailable(format!(
                "lookup for parent {cur_parent} returned a different session"
            )));
        }
        cur_id = parent.id;
        cur_working_dir = parent.working_dir;
        cur_parent = parent.parent_id;
    }
    Err(wd_unavailable(format!(
        "parent chain exceeds {MAX_WORKING_DIR_ANCESTRY} sessions"
    )))
}

/// Go `validateStoredWorkingDir`: vets a persisted working dir before it is
/// trusted as a workspace root. Strict on purpose: a malformed value must
/// make resolution fail closed instead of being repaired relative to
/// whatever directory the viewing process happens to run in.
fn validate_stored_working_dir(dir: &str) -> Result<()> {
    if dir != dir.trim() {
        return Err(Error::Other(anyhow::anyhow!(
            "working directory has surrounding whitespace"
        )));
    }
    if dir.contains('\0') {
        return Err(Error::Other(anyhow::anyhow!(
            "working directory contains a NUL byte"
        )));
    }
    if !std::path::Path::new(dir).is_absolute() {
        return Err(Error::Other(anyhow::anyhow!(
            "working directory {dir:?} is not absolute"
        )));
    }
    // Every legitimate writer runs the clean before persisting (see
    // `capture_local_working_dir`), so an unclean stored value — ".."
    // segments, "." segments, doubled or trailing separators — is tampered
    // or corrupt. Rejecting it here keeps traversal like "/workspace/../etc"
    // from ever being handed out as a trusted workspace root.
    if path_clean(dir) != dir {
        return Err(Error::Other(anyhow::anyhow!(
            "working directory {dir:?} is not a clean path"
        )));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::session::store::{err_not_found, SqliteSessionStore, Store};
    use std::collections::HashMap;
    use std::sync::Arc;

    /// Restores the process cwd on drop (Go's `t.Chdir` cleanup), even on
    /// panic.
    struct CwdRestore(std::path::PathBuf);

    impl Drop for CwdRestore {
        fn drop(&mut self) {
            let _ = std::env::set_current_dir(&self.0);
        }
    }

    /// Serializes the two tests that change the process cwd:
    /// `set_current_dir` is process-global and the suite runs tests in
    /// parallel (Go's `t.Chdir` tests are explicitly not parallel for the
    /// same reason).
    static CWD_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

    fn lock_cwd() -> std::sync::MutexGuard<'static, ()> {
        CWD_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// Go `mapLookup`: a `Lookup` over a fixed set of sessions; missing ids
    /// report not-found like the Go stub's `ErrNotFound`.
    fn map_lookup(sessions: Vec<Session>) -> Lookup {
        let by_id = Arc::new(
            sessions
                .into_iter()
                .map(|s| (s.id.clone(), s))
                .collect::<HashMap<String, Session>>(),
        );
        Box::new(move |id: &str| {
            let by_id = Arc::clone(&by_id);
            Box::pin(async move {
                match by_id.get(id) {
                    Some(s) => Ok(s.clone()),
                    None => Err(err_not_found(id)),
                }
            })
        })
    }

    /// Go `chainOfDepth`: a lookup over a parent chain of `n` sessions where
    /// only the topmost ancestor carries the working dir; returns the leaf.
    fn chain_of_depth(n: usize, root: &str) -> (Session, Lookup) {
        let mut sessions = Vec::with_capacity(n);
        for i in 0..n {
            let mut s = Session::new().with_id(format!("s{i}"));
            if i + 1 < n {
                s = s.with_parent_id(format!("s{}", i + 1));
            } else {
                s = s.with_working_dir(root);
            }
            sessions.push(s);
        }
        let leaf = sessions[0].clone();
        (leaf, map_lookup(sessions))
    }

    /// A `Lookup` over a store's `get_session` (Go passes the store method
    /// directly; Rust boxes the call over an owned `Arc` handle).
    fn store_lookup(store: Arc<dyn Store>) -> Lookup {
        Box::new(move |id: &str| {
            let store = Arc::clone(&store);
            Box::pin(async move { store.get_session(id).await })
        })
    }

    // Go `TestCaptureLocalWorkingDir` (4 subtests). Changes the process cwd
    // under the shared lock (Go's `t.Chdir`).
    #[test]
    fn capture_local_working_dir() {
        let _guard = lock_cwd();
        let _restore = CwdRestore(std::env::current_dir().unwrap());
        let tmp = tempfile::tempdir().unwrap();
        // Resolve symlinks (macOS /var → /private/var) so cwd-derived values
        // compare equal to the TempDir path (Go's `filepath.EvalSymlinks`).
        let base = std::fs::canonicalize(tmp.path())
            .unwrap()
            .to_string_lossy()
            .into_owned();
        std::env::set_current_dir(&base).unwrap();

        // "empty captures process cwd"
        assert_eq!(super::capture_local_working_dir("").unwrap(), base);
        // "whitespace-only captures process cwd"
        assert_eq!(super::capture_local_working_dir("   ").unwrap(), base);
        // "relative is absolutized against cwd"
        std::fs::create_dir(format!("{base}/sub")).unwrap();
        assert_eq!(
            super::capture_local_working_dir("sub").unwrap(),
            format!("{base}/sub")
        );
        // "absolute is cleaned"
        assert_eq!(
            super::capture_local_working_dir(&format!("{base}/a/../b")).unwrap(),
            format!("{base}/b")
        );
    }

    // Go `TestResolveWorkingDir_OwnRoot`.
    #[tokio::test]
    async fn resolve_working_dir_own_root() {
        let tmp = tempfile::tempdir().unwrap();
        let wd = tmp
            .path()
            .join("work/project")
            .to_string_lossy()
            .into_owned();
        let sess = Session::new().with_id("s1").with_working_dir(&wd);
        let got = resolve_working_dir(Some(&sess), None).await.unwrap();
        assert_eq!(got, wd);
    }

    // Go `TestResolveWorkingDir_RootNeedNotExist`: a deleted workspace is
    // still valid provenance; existence checks belong to whoever opens files
    // under the root.
    #[tokio::test]
    async fn resolve_working_dir_root_need_not_exist() {
        let tmp = tempfile::tempdir().unwrap();
        let wd = tmp
            .path()
            .join("definitely/gone/workspace")
            .to_string_lossy()
            .into_owned();
        let sess = Session::new().with_id("s1").with_working_dir(&wd);
        let got = resolve_working_dir(Some(&sess), None).await.unwrap();
        assert_eq!(got, wd);
    }

    // Go `TestResolveWorkingDir_InheritsFromParentChain`.
    #[tokio::test]
    async fn resolve_working_dir_inherits_from_parent_chain() {
        let tmp = tempfile::tempdir().unwrap();
        let wd = tmp.path().join("work/a").to_string_lossy().into_owned();
        let root = Session::new().with_id("root").with_working_dir(&wd);
        let mid = Session::new().with_id("mid").with_parent_id("root");
        let leaf = Session::new().with_id("leaf").with_parent_id("mid");
        let got = resolve_working_dir(Some(&leaf), Some(map_lookup(vec![root, mid])))
            .await
            .unwrap();
        assert_eq!(got, wd);
    }

    // Go `TestResolveWorkingDir_Failures` (16-case table). Deviation: Go's
    // "nil parent from lookup" (a lookup returning `(nil, nil)`) is
    // unrepresentable — Rust's `Lookup` returns `Result<Session>`, so a nil
    // parent without an error has no counterpart.
    #[tokio::test]
    async fn resolve_working_dir_failures() {
        async fn unavailable(sess: Option<&Session>, lookup: Option<Lookup>) {
            let err = resolve_working_dir(sess, lookup).await.unwrap_err();
            assert!(
                is_working_dir_unavailable(&err),
                "expected ErrWorkingDirUnavailable, got: {err}"
            );
        }

        // "nil session"
        unavailable(None, None).await;
        // "empty with no parent"
        let s1 = Session::new().with_id("s1");
        unavailable(Some(&s1), None).await;
        // "missing parent"
        let s1 = Session::new().with_id("s1").with_parent_id("gone");
        unavailable(Some(&s1), Some(map_lookup(vec![]))).await;
        // "relative root rejected"
        let s = Session::new()
            .with_id("s1")
            .with_working_dir("relative/dir");
        unavailable(Some(&s), None).await;
        // "dot root rejected"
        let s = Session::new().with_id("s1").with_working_dir(".");
        unavailable(Some(&s), None).await;
        // "whitespace-padded root rejected"
        let s = Session::new().with_id("s1").with_working_dir(" /work ");
        unavailable(Some(&s), None).await;
        // "NUL root rejected"
        let s = Session::new()
            .with_id("s1")
            .with_working_dir("/work\x00evil");
        unavailable(Some(&s), None).await;
        // "unclean absolute root with traversal rejected"
        let s = Session::new()
            .with_id("s1")
            .with_working_dir("/workspace/../etc");
        unavailable(Some(&s), None).await;
        // "unclean absolute root with dot segment rejected"
        let s = Session::new().with_id("s1").with_working_dir("/work/./app");
        unavailable(Some(&s), None).await;
        // "unclean absolute root with trailing separator rejected"
        let s = Session::new().with_id("s1").with_working_dir("/work/app/");
        unavailable(Some(&s), None).await;
        // "relative parent root rejected, not repaired"
        let leaf = Session::new().with_id("leaf").with_parent_id("root");
        let root = Session::new().with_id("root").with_working_dir("relative");
        unavailable(Some(&leaf), Some(map_lookup(vec![root]))).await;
        // "self parent cycle"
        let s1 = Session::new().with_id("s1").with_parent_id("s1");
        unavailable(Some(&s1), Some(map_lookup(vec![s1.clone()]))).await;
        // "two-node cycle"
        let a = Session::new().with_id("a").with_parent_id("b");
        let b = Session::new().with_id("b").with_parent_id("a");
        unavailable(Some(&a), Some(map_lookup(vec![a.clone(), b]))).await;
        // "traversal without lookup"
        let s1 = Session::new().with_id("s1").with_parent_id("p1");
        unavailable(Some(&s1), None).await;
        // "lookup ID mismatch"
        let s1 = Session::new().with_id("s1").with_parent_id("p1");
        let lookup: Lookup =
            Box::new(|_id: &str| Box::pin(async { Ok(Session::new().with_id("other")) }));
        unavailable(Some(&s1), Some(lookup)).await;
    }

    // Go `TestResolveWorkingDir_DepthBound` (2 subtests).
    #[tokio::test]
    async fn resolve_working_dir_depth_bound() {
        let tmp = tempfile::tempdir().unwrap();
        let wd = tmp.path().join("work/deep").to_string_lossy().into_owned();

        // "exactly at bound succeeds"
        let (leaf, lookup) = chain_of_depth(MAX_WORKING_DIR_ANCESTRY, &wd);
        let got = resolve_working_dir(Some(&leaf), Some(lookup))
            .await
            .unwrap();
        assert_eq!(got, wd);

        // "one beyond bound fails"
        let (leaf, lookup) = chain_of_depth(MAX_WORKING_DIR_ANCESTRY + 1, &wd);
        let err = resolve_working_dir(Some(&leaf), Some(lookup))
            .await
            .unwrap_err();
        assert!(is_working_dir_unavailable(&err));
    }

    // Go `TestResolveWorkingDir_CrossWorkspaceInvariant` — pins the
    // media-safety invariant: a session created in workspace A and resolved
    // from a process running in workspace B yields A (or fails closed),
    // never B, even when B contains a same-named candidate. Deviation: the
    // Go test uses the in-memory store, but the Rust in-memory store keeps
    // sub-sessions embedded in the parent (pinned by
    // `sub_session_is_embedded_and_reloaded`: "sub-sessions are not
    // standalone"), so only the SQLite store reloads a child by id — used
    // here. Changes the process cwd under the shared lock (Go's `t.Chdir`;
    // "not parallel" in Go for the same reason). The guard intentionally
    // spans the awaits: the lock must protect the process-global cwd for
    // the whole test (test-only serialization; the awaits never touch the
    // cwd themselves).
    #[allow(clippy::await_holding_lock)]
    #[tokio::test]
    async fn resolve_working_dir_cross_workspace_invariant() {
        let _guard = lock_cwd();
        let _restore = CwdRestore(std::env::current_dir().unwrap());
        let a = tempfile::tempdir().unwrap();
        let b = tempfile::tempdir().unwrap();
        std::env::set_current_dir(b.path()).unwrap();
        let workspace_a = a.path().to_string_lossy().into_owned();

        let store: Arc<dyn Store> = Arc::new(SqliteSessionStore::in_memory().unwrap());
        let root = Session::new().with_working_dir(&workspace_a);
        store.add_session(&root).await.unwrap();
        // Old-style sub-session persisted before creation-time provenance:
        // empty working dir, linked to its parent.
        let child = Session::new().with_parent_id(root.id.clone());
        store.add_sub_session(&root.id, &child).await.unwrap();

        let reloaded_root = store.get_session(&root.id).await.unwrap();
        let got = resolve_working_dir(Some(&reloaded_root), Some(store_lookup(Arc::clone(&store))))
            .await
            .unwrap();
        assert_eq!(got, workspace_a);

        let reloaded_child = store.get_session(&child.id).await.unwrap();
        let got = resolve_working_dir(
            Some(&reloaded_child),
            Some(store_lookup(Arc::clone(&store))),
        )
        .await
        .unwrap();
        assert_eq!(
            got, workspace_a,
            "old empty sub-session must inherit its parent's workspace, not the viewer cwd"
        );

        // A workspace-less session fails closed instead of picking up B.
        let orphan = Session::new();
        let err = resolve_working_dir(Some(&orphan), Some(store_lookup(Arc::clone(&store))))
            .await
            .unwrap_err();
        assert!(is_working_dir_unavailable(&err));

        // A persisted relative root is rejected, never resolved against B.
        let relative = Session::new().with_id("rel").with_working_dir(".");
        let err = resolve_working_dir(Some(&relative), Some(store_lookup(Arc::clone(&store))))
            .await
            .unwrap_err();
        assert!(is_working_dir_unavailable(&err));
    }

    // Go `TestSubSessionWorkingDirRoundTrip` pins that a sub-session's
    // working dir and parent link survive persistence, and that a legacy
    // empty sub-session resolves through its stored parent. Deviation: Go
    // loops over the in-memory and SQLite stores; the Rust in-memory store
    // keeps sub-sessions embedded in the parent (see
    // `resolve_working_dir_cross_workspace_invariant`), so only the SQLite
    // store reloads a child by id — this test uses its `in_memory()`
    // variant in place of Go's temp-file store.
    #[tokio::test]
    async fn sub_session_working_dir_round_trip() {
        let store: Arc<dyn Store> = Arc::new(SqliteSessionStore::in_memory().unwrap());
        let tmp = tempfile::tempdir().unwrap();
        let wd = tmp
            .path()
            .join("work/project")
            .to_string_lossy()
            .into_owned();

        let parent = Session::new().with_working_dir(&wd);
        store.add_session(&parent).await.unwrap();

        let child = Session::new().with_working_dir(&wd);
        store.add_sub_session(&parent.id, &child).await.unwrap();

        let reloaded = store.get_session(&child.id).await.unwrap();
        assert_eq!(reloaded.parent_id, parent.id);
        assert_eq!(reloaded.working_dir, wd);

        // Legacy sub-session persisted without provenance: stays empty in
        // the store and resolves via the parent chain.
        let legacy = Session::new();
        store.add_sub_session(&parent.id, &legacy).await.unwrap();
        let reloaded_legacy = store.get_session(&legacy.id).await.unwrap();
        assert!(reloaded_legacy.working_dir.is_empty());

        let resolved = resolve_working_dir(
            Some(&reloaded_legacy),
            Some(store_lookup(Arc::clone(&store))),
        )
        .await
        .unwrap();
        assert_eq!(resolved, wd);
    }
}
