//! Port of docker-agent `pkg/runtime/artifacts/resolve_test.go`.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;

use async_trait::async_trait;
use chrono::Utc;
use ruagent_core::chat::MediaDelta;
use ruagent_core::Result;
use ruagent_platform::workspacemedia;
use tempfile::TempDir;

use super::*;
use crate::session::generated_media_manifest::artifact_root_str;
use crate::session::store::{InMemorySessionStore, Store, Summary};
use crate::session::title::{TitleChange, TitleState};
use crate::session::{
    Error as SessionError, Evaluation, GeneratedFile, GeneratedMediaBlobStore,
    GeneratedMediaManifest, Item, Message, Session, Termination, ARTIFACT_ROOT_WORKSPACE,
};

/// Forwards every `Store` method to `self.inner()`. Like Go's embedded
/// `session.Store`, the wrapper does NOT inherit the inner store's
/// manifest/blob capabilities unless it re-exposes them.
macro_rules! delegate_store {
    ($ty:ty, { $($extra:tt)* }) => {
        #[async_trait]
        impl Store for $ty {
        $($extra)*
        async fn add_session(&self, s: &Session) -> Result<()> {
            self.inner().add_session(s).await
        }
        async fn get_sessions(&self) -> Result<Vec<Session>> {
            self.inner().get_sessions().await
        }
        async fn get_session_summaries(&self) -> Result<Vec<Summary>> {
            self.inner().get_session_summaries().await
        }
        async fn delete_session(&self, id: &str) -> Result<()> {
            self.inner().delete_session(id).await
        }
        async fn update_session(&self, s: &Session) -> Result<()> {
            self.inner().update_session(s).await
        }
        async fn set_session_starred(&self, id: &str, starred: bool) -> Result<()> {
            self.inner().set_session_starred(id, starred).await
        }
        async fn add_message(&self, session_id: &str, msg: &Message) -> Result<i64> {
            self.inner().add_message(session_id, msg).await
        }
        async fn update_message(
            &self,
            session_id: &str,
            message_id: i64,
            msg: &Message,
        ) -> Result<()> {
            self.inner()
                .update_message(session_id, message_id, msg)
                .await
        }
        async fn add_sub_session(&self, parent_id: &str, sub: &Session) -> Result<()> {
            self.inner().add_sub_session(parent_id, sub).await
        }
        async fn add_summary(&self, session_id: &str, item: &Item) -> Result<()> {
            self.inner().add_summary(session_id, item).await
        }
        async fn persist_compaction(
            &self,
            s: &Session,
            input: i64,
            output: i64,
            item: &Item,
        ) -> Result<()> {
            self.inner()
                .persist_compaction(s, input, output, item)
                .await
        }
        async fn add_error(&self, session_id: &str, e: &SessionError) -> Result<()> {
            self.inner().add_error(session_id, e).await
        }
        async fn add_termination(&self, session_id: &str, t: &Termination) -> Result<()> {
            self.inner().add_termination(session_id, t).await
        }
        async fn add_evaluation(&self, session_id: &str, e: &Evaluation) -> Result<()> {
            self.inner().add_evaluation(session_id, e).await
        }
        async fn update_session_tokens(
            &self,
            session_id: &str,
            input: i64,
            output: i64,
            cost: f64,
        ) -> Result<()> {
            self.inner()
                .update_session_tokens(session_id, input, output, cost)
                .await
        }
        async fn update_session_title(&self, session_id: &str, title: &str) -> Result<()> {
            self.inner().update_session_title(session_id, title).await
        }
        async fn get_session_by_origin(&self, id: &str, origin: &str) -> Result<Session> {
            self.inner().get_session_by_origin(id, origin).await
        }
        async fn update_title_state(
            &self,
            id: &str,
            origin: &str,
            change: TitleChange,
        ) -> Result<(TitleState, bool)> {
            self.inner().update_title_state(id, origin, change).await
        }
        }
    };
}

/// Go `countingStore`: observes how often resolution hits the store,
/// proving which resolution inputs are cached.
struct CountingStore {
    store: Arc<InMemorySessionStore>,
    get_sessions: AtomicUsize,
    lookups: AtomicUsize,
}

impl CountingStore {
    fn new(store: Arc<InMemorySessionStore>) -> Arc<Self> {
        Arc::new(Self {
            store,
            get_sessions: AtomicUsize::new(0),
            lookups: AtomicUsize::new(0),
        })
    }
    fn inner(&self) -> &InMemorySessionStore {
        &self.store
    }
    fn lookups(&self) -> usize {
        self.lookups.load(Ordering::SeqCst)
    }
    fn get_session_count(&self) -> usize {
        self.get_sessions.load(Ordering::SeqCst)
    }
}

delegate_store!(CountingStore, {
    async fn get_session(&self, id: &str) -> Result<Session> {
        self.get_sessions.fetch_add(1, Ordering::SeqCst);
        self.inner().get_session(id).await
    }
    fn generated_media_manifest(&self) -> Option<&dyn GeneratedMediaManifest> {
        Some(self)
    }
});

#[async_trait]
impl GeneratedMediaManifest for CountingStore {
    async fn add_generated_file(&self, file: GeneratedFile) -> Result<()> {
        self.inner().add_generated_file(file).await
    }
    async fn lookup_generated_file(
        &self,
        session_id: &str,
        rel_path: &str,
    ) -> Result<GeneratedFile> {
        self.lookups.fetch_add(1, Ordering::SeqCst);
        self.inner()
            .lookup_generated_file(session_id, rel_path)
            .await
    }
}

/// Go `fixedManifestStore`: a manifest that returns one fixed record.
struct FixedManifestStore {
    store: Arc<InMemorySessionStore>,
    file: GeneratedFile,
}

impl FixedManifestStore {
    fn inner(&self) -> &InMemorySessionStore {
        &self.store
    }
}

delegate_store!(FixedManifestStore, {
    async fn get_session(&self, id: &str) -> Result<Session> {
        self.inner().get_session(id).await
    }
    fn generated_media_manifest(&self) -> Option<&dyn GeneratedMediaManifest> {
        Some(self)
    }
});

#[async_trait]
impl GeneratedMediaManifest for FixedManifestStore {
    async fn add_generated_file(&self, _: GeneratedFile) -> Result<()> {
        Ok(())
    }
    async fn lookup_generated_file(&self, _: &str, _: &str) -> Result<GeneratedFile> {
        Ok(self.file.clone())
    }
}

fn service(store: Arc<dyn Store>) -> Service {
    Service::new(Some(store))
}

/// Go `resolverTestRuntime`: a service over an in-memory store holding
/// `sess`.
async fn resolver_test_runtime(sess: &Session) -> (Service, Arc<dyn Store>) {
    let store: Arc<dyn Store> = Arc::new(InMemorySessionStore::new());
    store.add_session(sess).await.unwrap();
    (service(Arc::clone(&store)), store)
}

fn manifest_of(store: &dyn Store) -> &dyn GeneratedMediaManifest {
    store
        .generated_media_manifest()
        .expect("store has a manifest")
}

fn blobs_of(store: &dyn Store) -> &dyn GeneratedMediaBlobStore {
    store
        .generated_media_blob_store()
        .expect("store has blob storage")
}

fn record(session_id: &str, rel_path: &str) -> GeneratedFile {
    GeneratedFile {
        session_id: session_id.into(),
        rel_path: rel_path.into(),
        root: ARTIFACT_ROOT_WORKSPACE.into(),
        mime_type: "image/png".into(),
        created_at: Utc::now(),
    }
}

/// Go `recordWorkspaceFile`: writes content at `rel_path` under `root` and
/// records it in the manifest, exactly as materialization would.
async fn record_workspace_file(
    store: &dyn Store,
    sess_id: &str,
    root: &Path,
    rel_path: &str,
    content: &[u8],
) {
    let target = root.join(rel_path);
    fs::create_dir_all(target.parent().unwrap()).unwrap();
    fs::write(&target, content).unwrap();
    manifest_of(store)
        .add_generated_file(record(sess_id, rel_path))
        .await
        .unwrap();
}

fn workspace_ref(owner: &str, rel_path: &str) -> GeneratedFileRef {
    GeneratedFileRef {
        owner_session_id: owner.into(),
        root: ARTIFACT_ROOT_WORKSPACE.into(),
        path: rel_path.into(),
    }
}

/// Go `workspaceSession`: a session whose working dir is a fresh temp dir.
fn workspace_session(id: &str) -> (Session, TempDir) {
    let dir = tempfile::tempdir().unwrap();
    let sess = Session::new()
        .with_id(id)
        .with_working_dir(dir.path().to_str().unwrap());
    (sess, dir)
}

fn canonical(p: &Path) -> PathBuf {
    fs::canonicalize(p).unwrap()
}

fn path_string(p: PathBuf) -> String {
    p.to_string_lossy().into_owned()
}

#[tokio::test]
async fn test_resolve_generated_file_workspace_success() {
    let (sess, root) = workspace_session("sess-resolve");
    let (r, store) = resolver_test_runtime(&sess).await;
    record_workspace_file(
        &*store,
        &sess.id,
        root.path(),
        "images/cat.png",
        b"png-bytes",
    )
    .await;

    let resolved = r
        .resolve_generated_file(&workspace_ref(&sess.id, "images/cat.png"))
        .await
        .unwrap();

    assert_eq!(b"png-bytes".to_vec(), resolved.data);
    assert_eq!(
        path_string(canonical(root.path()).join("images").join("cat.png")),
        resolved.path
    );
}

/// The manifest contract: a reference alone must never select a real
/// workspace file such as ".env" or a source file.
#[tokio::test]
async fn test_resolve_generated_file_forged_reference_refused() {
    let (sess, root) = workspace_session("sess-forged");
    let (r, _) = resolver_test_runtime(&sess).await;
    fs::write(root.path().join(".env"), b"SECRET=1").unwrap();
    fs::write(root.path().join("main.go"), b"package main").unwrap();

    for path in [".env", "main.go"] {
        assert!(
            r.resolve_generated_file(&workspace_ref(&sess.id, path))
                .await
                .is_err(),
            "unrecorded workspace file {path:?} must not resolve"
        );
    }
}

#[tokio::test]
async fn test_resolve_generated_file_legacy_and_invalid_refs_refused() {
    let (sess, root) = workspace_session("sess-legacy");
    let (r, store) = resolver_test_runtime(&sess).await;
    record_workspace_file(&*store, &sess.id, root.path(), "cat.png", b"png").await;
    let absolute = path_string(root.path().join("cat.png"));

    let refs = [
        (
            "legacy empty root",
            GeneratedFileRef {
                owner_session_id: sess.id.clone(),
                root: String::new(),
                path: "cat.png".into(),
            },
        ),
        (
            "unknown root kind",
            GeneratedFileRef {
                owner_session_id: sess.id.clone(),
                root: "datadir".into(),
                path: "cat.png".into(),
            },
        ),
        (
            "missing owner",
            GeneratedFileRef {
                owner_session_id: String::new(),
                root: ARTIFACT_ROOT_WORKSPACE.into(),
                path: "cat.png".into(),
            },
        ),
        ("traversal path", workspace_ref(&sess.id, "../cat.png")),
        (
            "absolute path as workspace",
            workspace_ref(&sess.id, &absolute),
        ),
    ];
    for (name, reference) in refs {
        assert!(
            r.resolve_generated_file(&reference).await.is_err(),
            "{name}"
        );
    }
}

#[tokio::test]
async fn test_resolve_generated_file_invalid_workspace_path_refused_before_lookup() {
    for target in [
        "/outside/cat.png",
        "../cat.png",
        "~/cat.png",
        r"C:\outside\cat.png",
        "C:cat.png",
        r"\\server\share\cat.png",
        "a/../cat.png",
        "a//cat.png",
        "cat\x00.png",
        "cat\n.png",
        "",
    ] {
        let store = CountingStore::new(Arc::new(InMemorySessionStore::new()));
        let r = service(store.clone());
        let err = r
            .resolve_generated_file(&workspace_ref("owner", target))
            .await;
        assert!(err.is_err(), "{target:?}");
        assert_eq!(0, store.lookups(), "{target:?}");
        assert_eq!(0, store.get_session_count(), "{target:?}");
    }
}

#[tokio::test]
async fn test_resolve_generated_file_external_root_refused_before_lookup() {
    let (sess, _root) = workspace_session("sess-external-ref");
    let inner = Arc::new(InMemorySessionStore::new());
    inner.add_session(&sess).await.unwrap();
    let store = CountingStore::new(inner);
    let r = service(store.clone());
    let outside = tempfile::tempdir().unwrap();
    let target = outside.path().join("cat.png");
    fs::write(&target, b"external-bytes").unwrap();

    let err = r
        .resolve_generated_file(&GeneratedFileRef {
            owner_session_id: sess.id.clone(),
            root: "external".into(),
            path: path_string(target),
        })
        .await;
    assert!(err.is_err());
    assert_eq!(0, store.lookups());
    assert_eq!(0, store.get_session_count());
}

#[tokio::test]
async fn test_resolve_generated_file_missing_file_refused() {
    let (sess, root) = workspace_session("sess-missing");
    let (r, store) = resolver_test_runtime(&sess).await;
    record_workspace_file(&*store, &sess.id, root.path(), "cat.png", b"png").await;
    fs::remove_file(root.path().join("cat.png")).unwrap();

    assert!(r
        .resolve_generated_file(&workspace_ref(&sess.id, "cat.png"))
        .await
        .is_err());
}

/// A symlink swapped in after the manifest record must not be followed,
/// even when its target is another file INSIDE the workspace.
#[cfg(unix)]
#[tokio::test]
async fn test_resolve_generated_file_symlink_replacement_refused() {
    let (sess, root) = workspace_session("sess-symlink");
    let (r, store) = resolver_test_runtime(&sess).await;
    record_workspace_file(&*store, &sess.id, root.path(), "cat.png", b"png").await;
    fs::write(root.path().join(".env"), b"SECRET=1").unwrap();
    fs::remove_file(root.path().join("cat.png")).unwrap();
    std::os::unix::fs::symlink(root.path().join(".env"), root.path().join("cat.png")).unwrap();

    assert!(r
        .resolve_generated_file(&workspace_ref(&sess.id, "cat.png"))
        .await
        .is_err());
}

/// Replacing a recorded path's parent directory with a symlink must equally
/// refuse, even when the link stays inside the workspace.
#[cfg(unix)]
#[tokio::test]
async fn test_resolve_generated_file_symlink_parent_refused() {
    let (sess, root) = workspace_session("sess-symlink-parent");
    let (r, store) = resolver_test_runtime(&sess).await;
    record_workspace_file(&*store, &sess.id, root.path(), "images/cat.png", b"png").await;

    let other = root.path().join("other");
    fs::create_dir_all(&other).unwrap();
    fs::write(other.join("cat.png"), b"SECRET").unwrap();
    fs::remove_dir_all(root.path().join("images")).unwrap();
    std::os::unix::fs::symlink(&other, root.path().join("images")).unwrap();

    assert!(r
        .resolve_generated_file(&workspace_ref(&sess.id, "images/cat.png"))
        .await
        .is_err());
}

/// Resolution uses the OWNING session's persisted workspace, never another
/// session's (or the viewer's) directory.
#[tokio::test]
async fn test_resolve_generated_file_cross_workspace_owner() {
    let (owner, owner_root) = workspace_session("sess-owner");
    let (r, store) = resolver_test_runtime(&owner).await;
    record_workspace_file(
        &*store,
        &owner.id,
        owner_root.path(),
        "cat.png",
        b"owner-bytes",
    )
    .await;

    let other_root = tempfile::tempdir().unwrap();
    fs::write(other_root.path().join("cat.png"), b"other-bytes").unwrap();
    store
        .add_session(
            &Session::new()
                .with_id("sess-viewer")
                .with_working_dir(other_root.path().to_str().unwrap()),
        )
        .await
        .unwrap();

    let resolved = r
        .resolve_generated_file(&workspace_ref(&owner.id, "cat.png"))
        .await
        .unwrap();

    assert_eq!(b"owner-bytes".to_vec(), resolved.data);
    assert_eq!(
        path_string(canonical(owner_root.path()).join("cat.png")),
        resolved.path
    );
}

/// An old sub-session without its own working dir resolves through its
/// parent's, mirroring `resolve_working_dir`.
#[tokio::test]
async fn test_resolve_generated_file_parent_working_dir_fallback() {
    let (parent, root) = workspace_session("sess-parent");
    let (r, store) = resolver_test_runtime(&parent).await;
    let child = Session::new()
        .with_id("sess-child")
        .with_parent_id(&parent.id);
    store.add_session(&child).await.unwrap();
    record_workspace_file(&*store, &child.id, root.path(), "cat.png", b"png").await;

    let resolved = r
        .resolve_generated_file(&workspace_ref(&child.id, "cat.png"))
        .await
        .unwrap();
    assert_eq!(b"png".to_vec(), resolved.data);
}

#[tokio::test]
async fn test_resolve_generated_file_blob_without_manifest_is_refused() {
    let (sess, _root) = workspace_session("sess-forged-blob");
    let (r, store) = resolver_test_runtime(&sess).await;
    blobs_of(&*store)
        .add_generated_blob(&sess.id, ".env", b"SECRET")
        .await
        .unwrap();

    assert!(r
        .resolve_generated_file(&workspace_ref(&sess.id, ".env"))
        .await
        .is_err());
}

#[tokio::test]
async fn test_resolve_generated_file_portable_blob_wins_over_workspace() {
    let (sess, root) = workspace_session("sess-portable");
    let (r, store) = resolver_test_runtime(&sess).await;
    record_workspace_file(&*store, &sess.id, root.path(), "cat.png", b"workspace").await;
    blobs_of(&*store)
        .add_generated_blob(&sess.id, "cat.png", b"database")
        .await
        .unwrap();
    fs::remove_file(root.path().join("cat.png")).unwrap();

    let resolved = r
        .resolve_generated_file(&workspace_ref(&sess.id, "cat.png"))
        .await
        .unwrap();
    assert_eq!(b"database".to_vec(), resolved.data);
}

#[tokio::test]
async fn test_resolve_generated_file_portable_blob_without_workspace_root() {
    let sess = Session::new().with_id("sess-portable-rootless");
    let (r, store) = resolver_test_runtime(&sess).await;
    manifest_of(&*store)
        .add_generated_file(record(&sess.id, "cat.png"))
        .await
        .unwrap();
    blobs_of(&*store)
        .add_generated_blob(&sess.id, "cat.png", b"database")
        .await
        .unwrap();

    let resolved = r
        .resolve_generated_file(&workspace_ref(&sess.id, "cat.png"))
        .await
        .unwrap();
    assert_eq!(b"database".to_vec(), resolved.data);
    assert_eq!("cat.png", resolved.path);
}

#[tokio::test]
async fn test_resolve_generated_file_legacy_manifest_falls_back_to_workspace() {
    let (sess, root) = workspace_session("sess-legacy");
    let (r, store) = resolver_test_runtime(&sess).await;
    record_workspace_file(&*store, &sess.id, root.path(), "cat.png", b"legacy").await;

    let resolved = r
        .resolve_generated_file(&workspace_ref(&sess.id, "cat.png"))
        .await
        .unwrap();
    assert_eq!(b"legacy".to_vec(), resolved.data);
}

#[tokio::test]
async fn test_resolve_generated_file_no_workspace_root_refused() {
    let sess = Session::new().with_id("sess-rootless");
    let (r, store) = resolver_test_runtime(&sess).await;
    manifest_of(&*store)
        .add_generated_file(record(&sess.id, "cat.png"))
        .await
        .unwrap();

    assert!(r
        .resolve_generated_file(&workspace_ref(&sess.id, "cat.png"))
        .await
        .is_err());
}

#[tokio::test]
async fn test_resolve_generated_file_forged_historical_external_manifest_refused() {
    let (sess, _root) = workspace_session("sess-historical-external");
    let inner = Arc::new(InMemorySessionStore::new());
    inner.add_session(&sess).await.unwrap();
    let outside = tempfile::tempdir().unwrap();
    let target = path_string(outside.path().join("cat.png"));
    fs::write(&target, b"external-bytes").unwrap();
    let store = Arc::new(FixedManifestStore {
        store: inner,
        file: GeneratedFile {
            root: "external".into(),
            ..record(&sess.id, &target)
        },
    });
    let r = service(store);

    let err = r
        .resolve_generated_file(&GeneratedFileRef {
            owner_session_id: sess.id.clone(),
            root: ARTIFACT_ROOT_WORKSPACE.into(),
            path: target,
        })
        .await;
    assert!(err.is_err());
}

#[tokio::test]
async fn test_resolve_generated_file_legacy_manifest_round_trips_large_workspace_file() {
    let (sess, root) = workspace_session("sess-large-legacy");
    let (r, store) = resolver_test_runtime(&sess).await;
    record_workspace_file(&*store, &sess.id, root.path(), "cat.png", b"png").await;
    let path = root.path().join("cat.png");
    const SIZE: u64 = (20 << 20) + 1;
    let f = fs::OpenOptions::new().write(true).open(&path).unwrap();
    f.set_len(SIZE).unwrap();
    #[cfg(unix)]
    std::os::unix::fs::FileExt::write_at(&f, &[0x7f], SIZE - 1).unwrap();
    drop(f);

    let resolved = r
        .resolve_generated_file(&workspace_ref(&sess.id, "cat.png"))
        .await
        .unwrap();
    assert_eq!(SIZE as usize, resolved.data.len());
    #[cfg(unix)]
    assert_eq!(0x7f, resolved.data[SIZE as usize - 1]);
}

#[tokio::test]
async fn test_resolve_generated_file_caches_root_but_revalidates_manifest() {
    let (sess, root) = workspace_session("sess-cache");
    let inner = Arc::new(InMemorySessionStore::new());
    inner.add_session(&sess).await.unwrap();
    let store = CountingStore::new(inner);
    let r = service(store.clone());
    record_workspace_file(&*store, &sess.id, root.path(), "cat.png", b"png").await;

    for _ in 0..3 {
        r.resolve_generated_file(&workspace_ref(&sess.id, "cat.png"))
            .await
            .unwrap();
    }

    assert_eq!(
        3,
        store.lookups(),
        "every resolution must revalidate manifest authorization"
    );
    assert_eq!(
        1,
        store.get_session_count(),
        "repeat resolutions must reuse the cached workspace root"
    );
}

#[tokio::test]
async fn test_resolve_generated_file_record_seeds_only_root_cache() {
    let (sess, root) = workspace_session("sess-cache-seed");
    let inner = Arc::new(InMemorySessionStore::new());
    inner.add_session(&sess).await.unwrap();
    let store = CountingStore::new(inner);
    let r = service(store.clone());

    fs::write(root.path().join("cat.png"), b"png").unwrap();
    r.record_generated_file(&sess.id, ARTIFACT_ROOT_WORKSPACE, "cat.png", "image/png")
        .await
        .unwrap();
    // materialize seeds this alongside.
    r.roots.set_root(&sess.id, root.path().to_str().unwrap());

    r.resolve_generated_file(&workspace_ref(&sess.id, "cat.png"))
        .await
        .unwrap();
    assert_eq!(
        1,
        store.lookups(),
        "a freshly recorded file must still revalidate manifest authorization"
    );
    assert_eq!(
        0,
        store.get_session_count(),
        "a freshly recorded file must resolve without a session read"
    );
}

#[tokio::test]
async fn test_resolve_generated_file_session_deletion_revokes_cached_resolution() {
    let (sess, root) = workspace_session("sess-deleted");
    let inner = Arc::new(InMemorySessionStore::new());
    inner.add_session(&sess).await.unwrap();
    let store = CountingStore::new(inner);
    let r = service(store.clone());
    record_workspace_file(&*store, &sess.id, root.path(), "cat.png", b"original").await;

    let resolved = r
        .resolve_generated_file(&workspace_ref(&sess.id, "cat.png"))
        .await
        .unwrap();
    assert_eq!(b"original".to_vec(), resolved.data);
    store.delete_session(&sess.id).await.unwrap();
    fs::write(root.path().join("cat.png"), b"replacement").unwrap();

    assert!(r
        .resolve_generated_file(&workspace_ref(&sess.id, "cat.png"))
        .await
        .is_err());
    assert_eq!(
        2,
        store.lookups(),
        "deletion must be observed before reading replaced workspace bytes"
    );
}

/// Drives the real materialization path and resolves the reference it
/// persisted: the exact live TUI flow.
#[tokio::test]
async fn test_resolve_generated_file_materialized_end_to_end() {
    let (mut r, store) = resolver_test_runtime(&Session::new().with_id("initial")).await;
    r.write = Arc::new(workspacemedia::write);
    let (sess, root) = workspace_session("sess-e2e");
    store.add_session(&sess).await.unwrap();

    let mut media = vec![MediaDelta {
        data: vec![0xAA],
        mime_type: "image/png".into(),
        name: "cat.png".into(),
        size: 1,
        ..Default::default()
    }];
    let parts = r.materialize(&sess, &mut media, "root", None).await;
    assert_eq!(1, parts.len());
    let src = &parts[0].document.as_ref().unwrap().source;

    let resolved = r
        .resolve_generated_file(&GeneratedFileRef {
            owner_session_id: src.artifact_owner_session_id.clone(),
            root: artifact_root_str(src.artifact_root.as_ref()),
            path: src.artifact_path.clone(),
        })
        .await
        .unwrap();

    assert_eq!(vec![0xAA], resolved.data);
    assert_eq!(
        path_string(canonical(root.path()).join("cat.png")),
        resolved.path
    );
}
