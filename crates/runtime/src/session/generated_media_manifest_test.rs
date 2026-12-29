//! Port of docker-agent `pkg/session/generated_media_manifest_test.go` and
//! the media-pruning cases of `pkg/session/delete_subtree_test.go`.

use std::sync::Arc;

use chrono::{Duration, TimeZone, Utc};

use super::generated_media_manifest::*;
use super::store::{is_not_found, InMemorySessionStore, SqliteSessionStore, Store};
use super::Session;

/// Go `manifestStores`: runs a case against both built-in stores, which
/// must expose identical manifest semantics.
async fn manifest_stores<F, Fut>(run: F)
where
    F: Fn(Arc<dyn Store>) -> Fut,
    Fut: std::future::Future<Output = ()>,
{
    run(Arc::new(InMemorySessionStore::new())).await;
    run(Arc::new(SqliteSessionStore::in_memory().unwrap())).await;
}

fn manifest(store: &Arc<dyn Store>) -> &dyn GeneratedMediaManifest {
    store
        .generated_media_manifest()
        .expect("store has a manifest")
}

fn blobs(store: &Arc<dyn Store>) -> &dyn GeneratedMediaBlobStore {
    store
        .generated_media_blob_store()
        .expect("store has blob storage")
}

fn file(session_id: &str, rel_path: &str, mime_type: &str) -> GeneratedFile {
    GeneratedFile {
        session_id: session_id.into(),
        rel_path: rel_path.into(),
        mime_type: mime_type.into(),
        created_at: Utc::now(),
        ..Default::default()
    }
}

#[tokio::test]
async fn test_generated_media_blob_store_round_trip_and_copy() {
    manifest_stores(|store| async move {
        let blobs = blobs(&store);
        let mut input = vec![0u8; (20 << 20) + 1];
        input[..14].copy_from_slice(b"portable image");
        let last = input.len() - 1;
        input[last] = 0x7f;
        blobs
            .add_generated_blob("owner", "images/cat.png", &input)
            .await
            .unwrap();
        input[0] = b'X';

        let mut got = blobs
            .lookup_generated_blob("owner", "images/cat.png")
            .await
            .unwrap();
        assert_eq!(input.len(), got.len());
        assert_eq!(b'p', got[0], "store must retain its own copy");
        assert_eq!(
            0x7f, got[last],
            "large payload must round-trip through storage"
        );
        got[1] = b'X';
        let again = blobs
            .lookup_generated_blob("owner", "images/cat.png")
            .await
            .unwrap();
        assert_eq!(b'o', again[1], "lookup must return a copy");

        let err = blobs
            .lookup_generated_blob("owner", "missing.png")
            .await
            .unwrap_err();
        assert!(is_generated_blob_not_found(&err), "{err}");
    })
    .await;
}

#[tokio::test]
async fn test_in_memory_generated_media_blob_store_empty() {
    let store = InMemorySessionStore::new();
    // Go distinguishes nil/empty/zero-capacity slices; Rust has one empty.
    for data in [&[][..], &Vec::with_capacity(8)[..]] {
        store
            .add_generated_blob("owner", "empty.png", data)
            .await
            .unwrap();
        let got = store
            .lookup_generated_blob("owner", "empty.png")
            .await
            .unwrap();
        assert!(got.is_empty());
    }
}

#[tokio::test]
async fn test_generated_media_manifest_round_trip() {
    manifest_stores(|store| async move {
        let created = Utc.with_ymd_and_hms(2026, 7, 31, 12, 30, 45).unwrap();
        manifest(&store)
            .add_generated_file(GeneratedFile {
                created_at: created,
                ..file("owner", "images/cat.png", "image/png")
            })
            .await
            .unwrap();

        let got = manifest(&store)
            .lookup_generated_file("owner", "images/cat.png")
            .await
            .unwrap();
        assert_eq!("owner", got.session_id);
        assert_eq!("images/cat.png", got.rel_path);
        assert_eq!("image/png", got.mime_type);
        assert!((got.created_at - created).num_seconds().abs() <= 1);
    })
    .await;
}

/// Trust-anchor contract: a path materialization never wrote must be
/// refused with the stable not-found error, never resolved by shape alone.
#[tokio::test]
async fn test_generated_media_manifest_refuses_unrecorded_paths() {
    manifest_stores(|store| async move {
        let m = manifest(&store);
        m.add_generated_file(file("owner", "cat.png", "image/png"))
            .await
            .unwrap();

        for rel_path in [".env", "src/main.go", "cat.jpg", "images/cat.png"] {
            let err = m
                .lookup_generated_file("owner", rel_path)
                .await
                .unwrap_err();
            assert!(
                is_generated_file_not_found(&err),
                "unrecorded path {rel_path:?} must be refused"
            );
        }

        // Cross-session isolation: another session never recorded cat.png.
        let err = m
            .lookup_generated_file("other-session", "cat.png")
            .await
            .unwrap_err();
        assert!(is_generated_file_not_found(&err));
    })
    .await;
}

/// API-boundary validation on BOTH write and lookup.
#[tokio::test]
async fn test_generated_media_manifest_rejects_invalid_paths() {
    let invalid = [
        "",
        "../outside.png",
        "images/../../outside.png",
        "images/./cat.png",
        "images//cat.png",
        "images/cat.png/",
        r"images\cat.png",
        "cat\x00.png",
        "/abs\x00/cat.png",
        "/abs/../cat.png",
        ".",
        "..",
    ];
    manifest_stores(|store| async move {
        let m = manifest(&store);
        for rel_path in invalid {
            let err = m
                .add_generated_file(file("owner", rel_path, "image/png"))
                .await
                .unwrap_err();
            assert!(
                is_invalid_generated_file_path(&err),
                "add of {rel_path:?} must be rejected"
            );
            let err = m
                .lookup_generated_file("owner", rel_path)
                .await
                .unwrap_err();
            assert!(
                is_invalid_generated_file_path(&err),
                "lookup of {rel_path:?} must be rejected"
            );
        }

        let err = m
            .add_generated_file(file("", "cat.png", "image/png"))
            .await
            .unwrap_err();
        assert!(
            is_empty_id(&err),
            "an empty owner session ID must be rejected"
        );
        let err = m.lookup_generated_file("", "cat.png").await.unwrap_err();
        assert!(is_empty_id(&err));
    })
    .await;
}

#[tokio::test]
async fn test_generated_media_manifest_workspace_root_normalized() {
    manifest_stores(|store| async move {
        let m = manifest(&store);
        m.add_generated_file(file("owner", "cat.png", "image/png"))
            .await
            .unwrap();
        let got = m.lookup_generated_file("owner", "cat.png").await.unwrap();
        assert_eq!(ARTIFACT_ROOT_WORKSPACE, got.root);
    })
    .await;
}

#[tokio::test]
async fn test_generated_media_manifest_rejects_mis_rooted_records() {
    manifest_stores(|store| async move {
        let m = manifest(&store);
        let dir = tempfile::tempdir().unwrap();
        let absolute_path = dir.path().join("abs").join("cat.png");
        let absolute_path = absolute_path.to_str().unwrap();
        let add = |root: &str, p: &str| {
            m.add_generated_file(GeneratedFile {
                root: root.into(),
                ..file("owner", p, "image/png")
            })
        };
        let err = add("", absolute_path).await.unwrap_err();
        assert!(
            is_invalid_generated_file_path(&err),
            "a workspace record must never carry an absolute path"
        );
        let err = add(ARTIFACT_ROOT_WORKSPACE, absolute_path)
            .await
            .unwrap_err();
        assert!(is_invalid_generated_file_path(&err));
        let err = add("external", "cat.png").await.unwrap_err();
        assert!(is_invalid_generated_file_root(&err));
        let err = add("attacker-root", "cat.png").await.unwrap_err();
        assert!(is_invalid_generated_file_root(&err));

        let err = m
            .lookup_generated_file("owner", absolute_path)
            .await
            .unwrap_err();
        assert!(is_invalid_generated_file_path(&err));
    })
    .await;
}

/// The manifest table has no FK, so DeleteSession must prune explicitly.
#[tokio::test]
async fn test_generated_media_manifest_delete_session_prunes_records() {
    manifest_stores(|store| async move {
        store
            .add_session(&Session::new().with_id("doomed"))
            .await
            .unwrap();
        store
            .add_session(&Session::new().with_id("kept"))
            .await
            .unwrap();
        let m = manifest(&store);
        m.add_generated_file(file("doomed", "cat.png", "image/png"))
            .await
            .unwrap();
        m.add_generated_file(file("kept", "dog.png", "image/png"))
            .await
            .unwrap();

        store.delete_session("doomed").await.unwrap();

        let err = m
            .lookup_generated_file("doomed", "cat.png")
            .await
            .unwrap_err();
        assert!(
            is_generated_file_not_found(&err),
            "deleting a session must prune its manifest records"
        );
        m.lookup_generated_file("kept", "dog.png")
            .await
            .expect("another session's records must survive");
    })
    .await;
}

/// Materialization may run before the lazily persisted session row exists.
#[tokio::test]
async fn test_generated_media_manifest_record_before_session_row() {
    manifest_stores(|store| async move {
        let m = manifest(&store);
        m.add_generated_file(file("not-yet-persisted", "cat.png", "image/png"))
            .await
            .unwrap();
        m.lookup_generated_file("not-yet-persisted", "cat.png")
            .await
            .unwrap();
    })
    .await;
}

/// Re-recording the same key keeps one record with the latest MIME.
#[tokio::test]
async fn test_generated_media_manifest_re_add_updates_record() {
    manifest_stores(|store| async move {
        let m = manifest(&store);
        m.add_generated_file(GeneratedFile {
            created_at: Utc::now() - Duration::hours(1),
            ..file("owner", "cat.png", "image/png")
        })
        .await
        .unwrap();
        m.add_generated_file(file("owner", "cat.png", "image/webp"))
            .await
            .unwrap();

        let got = m.lookup_generated_file("owner", "cat.png").await.unwrap();
        assert_eq!("image/webp", got.mime_type);
    })
    .await;
}

#[tokio::test]
async fn test_generated_media_manifest_delete_session_prunes_blob() {
    manifest_stores(|store| async move {
        store
            .add_session(&Session::new().with_id("doomed-blob"))
            .await
            .unwrap();
        let b = blobs(&store);
        b.add_generated_blob("doomed-blob", "cat.png", b"png")
            .await
            .unwrap();
        store.delete_session("doomed-blob").await.unwrap();
        let err = b
            .lookup_generated_blob("doomed-blob", "cat.png")
            .await
            .unwrap_err();
        assert!(is_generated_blob_not_found(&err));
    })
    .await;
}

/// Go `delete_subtree_test.go` TestDeleteSessionRemovesSubtreeAndStoredMedia.
#[tokio::test]
async fn test_delete_session_removes_subtree_and_stored_media() {
    manifest_stores(|store| async move {
        let m = manifest(&store);
        let b = blobs(&store);
        for (id, parent) in [
            ("root", ""),
            ("child", "root"),
            ("grandchild", "child"),
            ("kept", ""),
        ] {
            store
                .add_session(
                    &Session::new()
                        .with_id(id)
                        .with_parent_id(parent)
                        .with_user_message("history"),
                )
                .await
                .unwrap();
            m.add_generated_file(file(id, "image.png", "image/png"))
                .await
                .unwrap();
            b.add_generated_blob(id, "image.png", b"bytes")
                .await
                .unwrap();
        }
        store.delete_session("root").await.unwrap();
        for id in ["root", "child", "grandchild"] {
            let err = store.get_session(id).await.unwrap_err();
            assert!(is_not_found(&err), "{id}: {err}");
            let err = m.lookup_generated_file(id, "image.png").await.unwrap_err();
            assert!(is_generated_file_not_found(&err));
            let err = b.lookup_generated_blob(id, "image.png").await.unwrap_err();
            assert!(is_generated_blob_not_found(&err));
        }
        store.get_session("kept").await.unwrap();
        m.lookup_generated_file("kept", "image.png").await.unwrap();
        b.lookup_generated_blob("kept", "image.png").await.unwrap();
        let err = store.delete_session("root").await.unwrap_err();
        assert!(is_not_found(&err));
    })
    .await;
}

/// Go `delete_subtree_test.go` TestDeleteSessionPrunesEmbeddedGrandchildMedia.
#[tokio::test]
async fn test_delete_session_prunes_embedded_grandchild_media() {
    manifest_stores(|store| async move {
        let root = Session::new().with_id("root");
        store.add_session(&root).await.unwrap();
        let mut child = Session::new().with_id("child").with_parent_id(&root.id);
        let grandchild = Session::new()
            .with_id("grandchild")
            .with_parent_id(&child.id);
        let grandchild_id = grandchild.id.clone();
        child.add_sub_session(grandchild);
        store.add_sub_session(&root.id, &child).await.unwrap();
        let m = manifest(&store);
        m.add_generated_file(file(&grandchild_id, "image.png", ""))
            .await
            .unwrap();
        let b = blobs(&store);
        b.add_generated_blob(&grandchild_id, "image.png", b"bytes")
            .await
            .unwrap();
        store.delete_session(&root.id).await.unwrap();
        let err = m
            .lookup_generated_file(&grandchild_id, "image.png")
            .await
            .unwrap_err();
        assert!(is_generated_file_not_found(&err));
        let err = b
            .lookup_generated_blob(&grandchild_id, "image.png")
            .await
            .unwrap_err();
        assert!(is_generated_blob_not_found(&err));
    })
    .await;
}
