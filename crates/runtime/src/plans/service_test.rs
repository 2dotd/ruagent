//! Port of docker-agent `pkg/plans/service_test.go` and
//! `service_symlink_test.go` (unix only, like Go's `!windows` build tag).
//!
//! Go's `errors.As(&*XError)` becomes a match on [`PlansError`]; Go's
//! `errors.Is(err, base)` walks the `#[source]` chain for the test's
//! [`Boom`] cause. `TestNewService_NilStoragePanics` has no Rust
//! counterpart: `new_service` takes an `Arc<dyn Storage>`, which cannot be
//! null.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use chrono::Utc;
use ruagent_core::{Context, Error as CoreError, Result as CoreResult};
use ruagent_tools::builtin::plan::{
    self as plan, CorruptPlanError, FilesystemStorage, PlanNotFound, Storage, Summary,
    UpsertRequest, VersionConflictError, MAX_PLAN_CONTENT_SIZE,
};
use ruagent_tools::errors::find;

use super::service::publish_export_no_replace;
use super::*;

/// Go `newTestService`: a service over a fresh filesystem-backed storage,
/// plus the directory for tests that plant files directly.
fn new_test_service() -> (Arc<dyn Service>, tempfile::TempDir) {
    let dir = tempfile::tempdir().unwrap();
    let svc = new_service(Arc::new(FilesystemStorage::new(dir.path())));
    (svc, dir)
}

fn ctx() -> Context {
    Context::background()
}

fn create_req(name: &str, content: &str) -> CreateRequest {
    CreateRequest {
        r#ref: shared_ref(name),
        content: content.into(),
        title: String::new(),
        author: String::new(),
        status: String::new(),
    }
}

fn update_req(name: &str, content: &str, expected_version: Option<i64>) -> UpdateRequest {
    UpdateRequest {
        r#ref: shared_ref(name),
        content: content.into(),
        title: None,
        author: None,
        status: None,
        expected_version,
    }
}

fn status_req(name: &str, status: &str, expected_version: Option<i64>) -> SetStatusRequest {
    SetStatusRequest {
        r#ref: shared_ref(name),
        status: status.into(),
        expected_version,
    }
}

fn delete_req(name: &str, expected_version: Option<i64>) -> DeleteRequest {
    DeleteRequest {
        r#ref: shared_ref(name),
        expected_version,
    }
}

fn export_req(name: &str, path: &Path, force: bool) -> ExportRequest {
    ExportRequest {
        r#ref: shared_ref(name),
        path: path.to_string_lossy().into_owned(),
        force,
    }
}

/// Go `mustCreate`.
async fn must_create(svc: &Arc<dyn Service>, name: &str, content: &str) -> Plan {
    svc.create(&ctx(), create_req(name, content)).await.unwrap()
}

fn entries(dir: &Path) -> Vec<String> {
    let mut v: Vec<String> = std::fs::read_dir(dir)
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    v.sort();
    v
}

fn validation_message(err: PlansError) -> String {
    match err {
        PlansError::Validation(m) => m,
        other => panic!("expected a validation error, got {other:?}"),
    }
}

// --- List --------------------------------------------------------------------

// Go TestService_ListEmpty.
#[tokio::test]
async fn service_list_empty() {
    let (svc, _dir) = new_test_service();

    let result = svc.list(&ctx()).await.unwrap();
    assert!(result.plans.is_empty());
    assert!(result.warnings.is_empty());
    // Go asserts a non-nil slice: an empty listing serializes as [].
    assert_eq!(
        serde_json::to_value(&result).unwrap()["plans"],
        serde_json::json!([])
    );
}

// Go TestService_ListSharedMetadataOnly.
#[tokio::test]
async fn service_list_shared_metadata_only() {
    let (svc, _dir) = new_test_service();
    svc.create(
        &ctx(),
        CreateRequest {
            status: "draft".into(),
            ..create_req("beta", "b")
        },
    )
    .await
    .unwrap();
    svc.create(
        &ctx(),
        CreateRequest {
            title: "Alpha".into(),
            author: "alice".into(),
            ..create_req("alpha", "a")
        },
    )
    .await
    .unwrap();

    let result = svc.list(&ctx()).await.unwrap();
    assert_eq!(result.plans.len(), 2);

    // Sorted by name, metadata carried through, content omitted.
    let first = &result.plans[0];
    assert_eq!(first.scope, Scope::shared());
    assert_eq!(first.name, "alpha");
    assert_eq!(first.title, "Alpha");
    assert_eq!(first.author, "alice");
    assert!(first.content.is_empty());
    assert_eq!(first.version, Some(1));
    let updated_at = first.updated_at.expect("updated_at is set");
    assert!((Utc::now() - updated_at).num_seconds().abs() < 60);

    assert_eq!(result.plans[1].name, "beta");
    assert_eq!(result.plans[1].status, "draft");
}

// Go TestService_ListWarnsOnCorruptShared.
#[tokio::test]
async fn service_list_warns_on_corrupt_shared() {
    let (svc, dir) = new_test_service();
    must_create(&svc, "good", "ok").await;
    std::fs::write(dir.path().join("bad.json"), "{nope").unwrap();

    let result = svc.list(&ctx()).await.unwrap();
    assert_eq!(result.plans.len(), 1);
    assert_eq!(result.plans[0].name, "good");
    assert_eq!(result.warnings.len(), 1);
    assert!(result.warnings[0].contains("bad"), "{:?}", result.warnings);
}

// Go TestService_ListStorageFailure.
#[tokio::test]
async fn service_list_storage_failure() {
    let svc = new_service(Arc::new(FailingStorage));

    let err = svc.list(&ctx()).await.unwrap_err();
    assert!(
        find::<Boom>(&err).is_some(),
        "the cause is preserved: {err}"
    );
    let PlansError::Storage { scope, op, .. } = err else {
        panic!("expected a storage error, got {err:?}");
    };
    assert_eq!(scope, Scope::shared());
    assert_eq!(op, "list");
}

// Go TestService_ListSortsSharedPlansFromUnsortedStorage: the documented
// sort order holds for any backend.
#[tokio::test]
async fn service_list_sorts_shared_plans_from_unsorted_storage() {
    let svc = new_service(Arc::new(UnsortedStorage {
        names: vec!["zeta", "alpha", "mid"],
    }));

    let result = svc.list(&ctx()).await.unwrap();
    let names: Vec<_> = result.plans.iter().map(|p| p.name.as_str()).collect();
    assert_eq!(
        names,
        ["alpha", "mid", "zeta"],
        "shared plans sorted by name regardless of storage order"
    );
}

// --- Get ---------------------------------------------------------------------

// Go TestService_GetShared.
#[tokio::test]
async fn service_get_shared() {
    let (svc, _dir) = new_test_service();
    svc.create(
        &ctx(),
        CreateRequest {
            r#ref: shared_ref("release"),
            content: "the body".into(),
            title: "Release".into(),
            author: "alice".into(),
            status: "draft".into(),
        },
    )
    .await
    .unwrap();

    let p = svc.get(&ctx(), &shared_ref("release")).await.unwrap();
    assert_eq!(p.scope, Scope::shared());
    assert_eq!(p.name, "release");
    assert_eq!(p.content, "the body");
    assert_eq!(p.title, "Release");
    assert_eq!(p.author, "alice");
    assert_eq!(p.status, "draft");
    assert_eq!(p.version, Some(1));
    assert!(p.updated_at.is_some());
}

// Go TestService_GetSharedNotFound.
#[tokio::test]
async fn service_get_shared_not_found() {
    let (svc, _dir) = new_test_service();

    let err = svc.get(&ctx(), &shared_ref("missing")).await.unwrap_err();
    let PlansError::NotFound { scope, name } = err else {
        panic!("expected not found, got {err:?}");
    };
    assert_eq!(scope, Scope::shared());
    assert_eq!(name, "missing");
}

// Go TestService_GetSharedInvalidName.
#[tokio::test]
async fn service_get_shared_invalid_name() {
    let (svc, _dir) = new_test_service();

    for name in ["", "UPPER", "../escape", "a/b", "has space"] {
        let err = svc.get(&ctx(), &shared_ref(name)).await.unwrap_err();
        let message = validation_message(err);
        assert!(
            message.contains("invalid plan name"),
            "name {name:?}: {message}"
        );
    }
}

// Go TestService_GetSharedCorrupt.
#[tokio::test]
async fn service_get_shared_corrupt() {
    let (svc, dir) = new_test_service();
    std::fs::write(dir.path().join("broken.json"), "{not json").unwrap();

    let err = svc.get(&ctx(), &shared_ref("broken")).await.unwrap_err();
    // The storage's typed cause is preserved through the wrap.
    assert!(find::<CorruptPlanError>(&err).is_some(), "{err}");
    match err {
        PlansError::Corrupt { scope, name, .. } => {
            assert_eq!(scope, Scope::shared());
            assert_eq!(name, "broken");
        }
        // A corrupt plan must not read as missing.
        other => panic!("expected a corrupt error, got {other:?}"),
    }
}

// Go TestService_GetUnknownScope.
#[tokio::test]
async fn service_get_unknown_scope() {
    let (svc, _dir) = new_test_service();

    let err = svc
        .get(
            &ctx(),
            &Ref {
                scope: Scope("bogus".into()),
                name: "p".into(),
            },
        )
        .await
        .unwrap_err();
    assert!(validation_message(err).contains("scope"));
}

// --- Create ------------------------------------------------------------------

// Go TestService_Create.
#[tokio::test]
async fn service_create() {
    let (svc, _dir) = new_test_service();

    let p = svc
        .create(
            &ctx(),
            CreateRequest {
                r#ref: shared_ref("release"),
                content: "v1".into(),
                title: "T".into(),
                author: "alice".into(),
                status: "draft".into(),
            },
        )
        .await
        .unwrap();
    assert_eq!(p.scope, Scope::shared());
    assert_eq!(p.name, "release");
    assert_eq!(p.content, "v1");
    assert_eq!(p.title, "T");
    assert_eq!(p.author, "alice");
    assert_eq!(p.status, "draft");
    assert_eq!(p.version, Some(1));
}

// Go TestService_CreateIsCreateOnly.
#[tokio::test]
async fn service_create_is_create_only() {
    let (svc, _dir) = new_test_service();
    must_create(&svc, "p", "original").await;

    // A second create conflicts instead of overwriting, exposing the
    // current version so the frontend can switch to an update.
    let err = svc
        .create(&ctx(), create_req("p", "clobber"))
        .await
        .unwrap_err();
    let message = err.to_string();
    let PlansError::Conflict {
        name,
        expected,
        current,
    } = err
    else {
        panic!("expected a conflict, got {err:?}");
    };
    assert_eq!((name.as_str(), expected, current), ("p", 0, 1));

    // A create conflict cannot be forced or retried; the message points at
    // a different name or an update instead.
    assert!(message.contains("already exists"), "{message}");
    assert!(message.contains("update"), "{message}");
    assert!(!message.contains("force"), "{message}");

    let got = svc.get(&ctx(), &shared_ref("p")).await.unwrap();
    assert_eq!(got.content, "original");
}

// Go TestService_CreateConflictsWithExistingRevisionZeroFile: create is
// existence-driven, not revision-driven.
#[tokio::test]
async fn service_create_conflicts_with_existing_revision_zero_file() {
    let (svc, dir) = new_test_service();

    let original = r#"{"name":"planted","content":"precious content"}"#;
    let path = dir.path().join("planted.json");
    std::fs::write(&path, original).unwrap();

    let err = svc
        .create(&ctx(), create_req("planted", "clobber"))
        .await
        .unwrap_err();
    let message = err.to_string();
    let PlansError::Conflict {
        name,
        expected,
        current,
    } = err
    else {
        panic!("expected a conflict, got {err:?}");
    };
    assert_eq!((name.as_str(), expected, current), ("planted", 0, 0));
    assert!(message.contains("already exists"), "{message}");

    assert_eq!(
        std::fs::read_to_string(&path).unwrap(),
        original,
        "the refused create must leave the existing file byte-identical"
    );

    // A normal create is unaffected by the guard.
    let p = svc
        .create(&ctx(), create_req("fresh", "new plan"))
        .await
        .unwrap();
    assert_eq!(p.version, Some(1));
}

// Go TestService_CreateValidation.
#[tokio::test]
async fn service_create_validation() {
    let (svc, _dir) = new_test_service();

    let err = svc.create(&ctx(), create_req("p", "")).await.unwrap_err();
    assert!(validation_message(err).contains("content must not be empty"));

    for name in ["", "UPPER", "../escape"] {
        let err = svc.create(&ctx(), create_req(name, "x")).await.unwrap_err();
        let message = validation_message(err);
        assert!(
            message.contains("invalid plan name"),
            "name {name:?}: {message}"
        );
    }
}

// Go TestService_ContentSizeCap: exactly the cap is accepted, one byte over
// is a validation error before the storage is touched.
#[tokio::test]
async fn service_content_size_cap() {
    let (svc, _dir) = new_test_service();

    let at_cap = "a".repeat(MAX_PLAN_CONTENT_SIZE);
    let p = svc
        .create(&ctx(), create_req("big", &at_cap))
        .await
        .expect("content of exactly the cap must be accepted");
    assert_eq!(p.version, Some(1));

    let got = svc.get(&ctx(), &shared_ref("big")).await.unwrap();
    assert_eq!(got.content.len(), MAX_PLAN_CONTENT_SIZE);

    let over_cap = format!("{at_cap}b");
    let err = svc
        .create(&ctx(), create_req("big2", &over_cap))
        .await
        .unwrap_err();
    assert!(validation_message(err).contains("maximum plan size"));

    let err = svc
        .update(&ctx(), update_req("big", &over_cap, Some(1)))
        .await
        .unwrap_err();
    validation_message(err);

    let got = svc.get(&ctx(), &shared_ref("big")).await.unwrap();
    assert_eq!(
        got.version,
        Some(1),
        "the refused update must not touch the plan"
    );
}

// Go TestService_LargeMetadataAccepted: only content is size-capped.
#[tokio::test]
async fn service_large_metadata_accepted() {
    let (svc, _dir) = new_test_service();

    let big_title = "t".repeat(5 << 10);
    let big_author = "a".repeat(5 << 10);
    let big_status = "s".repeat(5 << 10);

    let p = svc
        .create(
            &ctx(),
            CreateRequest {
                r#ref: shared_ref("p"),
                content: "body".into(),
                title: big_title.clone(),
                author: big_author.clone(),
                status: big_status.clone(),
            },
        )
        .await
        .expect("metadata beyond 4 KiB must be accepted");
    assert_eq!(p.status, big_status);

    let bigger_status = "z".repeat(6 << 10);
    let p = svc
        .set_status(&ctx(), status_req("p", &bigger_status, Some(1)))
        .await
        .expect("a large status must be accepted");
    assert_eq!(p.status, bigger_status);

    // A content-only update preserves the large labels.
    let p = svc
        .update(&ctx(), update_req("p", "new body", Some(2)))
        .await
        .unwrap();
    assert_eq!(p.title, big_title);
    assert_eq!(p.author, big_author);
    assert_eq!(p.status, bigger_status);

    let got = svc.get(&ctx(), &shared_ref("p")).await.unwrap();
    assert_eq!(got.title, big_title);
    assert_eq!(got.status, bigger_status);
}

// --- Update ------------------------------------------------------------------

// Go TestService_UpdatePreservesOmittedMetadata.
#[tokio::test]
async fn service_update_preserves_omitted_metadata() {
    let (svc, _dir) = new_test_service();
    svc.create(
        &ctx(),
        CreateRequest {
            r#ref: shared_ref("p"),
            content: "v1".into(),
            title: "Original".into(),
            author: "alice".into(),
            status: "draft".into(),
        },
    )
    .await
    .unwrap();

    let p = svc
        .update(
            &ctx(),
            UpdateRequest {
                author: Some("bob".into()),
                ..update_req("p", "v2", Some(1))
            },
        )
        .await
        .unwrap();
    assert_eq!(p.content, "v2");
    assert_eq!(
        p.title, "Original",
        "a None title preserves the previous value"
    );
    assert_eq!(p.author, "bob");
    assert_eq!(p.status, "draft");
    assert_eq!(p.version, Some(2));

    // An explicit empty string overwrites rather than preserves.
    let p = svc
        .update(
            &ctx(),
            UpdateRequest {
                title: Some(String::new()),
                ..update_req("p", "v3", Some(2))
            },
        )
        .await
        .unwrap();
    assert!(p.title.is_empty());
}

// Go TestService_UpdateStaleConflictPreservesNewerContent.
#[tokio::test]
async fn service_update_stale_conflict_preserves_newer_content() {
    let (svc, _dir) = new_test_service();
    must_create(&svc, "p", "v1").await;
    svc.update(&ctx(), update_req("p", "v2", Some(1)))
        .await
        .unwrap();

    let err = svc
        .update(&ctx(), update_req("p", "stale", Some(1)))
        .await
        .unwrap_err();
    let PlansError::Conflict {
        expected, current, ..
    } = err
    else {
        panic!("expected a conflict, got {err:?}");
    };
    assert_eq!(expected, 1);
    assert_eq!(current, 2, "the conflict must expose the current version");

    let got = svc.get(&ctx(), &shared_ref("p")).await.unwrap();
    assert_eq!(
        got.content, "v2",
        "the losing write must not touch the plan"
    );
    assert_eq!(got.version, Some(2));
}

// Go TestService_UpdateForceReplacesUnconditionally.
#[tokio::test]
async fn service_update_force_replaces_unconditionally() {
    let (svc, _dir) = new_test_service();
    must_create(&svc, "p", "v1").await;
    svc.update(&ctx(), update_req("p", "v2", Some(1)))
        .await
        .unwrap();

    // No expected version is the deliberate force policy.
    let p = svc
        .update(&ctx(), update_req("p", "forced", None))
        .await
        .unwrap();
    assert_eq!(p.content, "forced");
    assert_eq!(p.version, Some(3));
}

// Go TestService_UpdateNotFound.
#[tokio::test]
async fn service_update_not_found() {
    let (svc, _dir) = new_test_service();

    // Update never creates, not even when forced.
    let err = svc
        .update(&ctx(), update_req("ghost", "x", None))
        .await
        .unwrap_err();
    assert!(matches!(err, PlansError::NotFound { .. }), "{err:?}");

    let err = svc
        .update(&ctx(), update_req("ghost", "x", Some(1)))
        .await
        .unwrap_err();
    assert!(matches!(err, PlansError::NotFound { .. }), "{err:?}");

    let err = svc.get(&ctx(), &shared_ref("ghost")).await.unwrap_err();
    assert!(
        matches!(err, PlansError::NotFound { .. }),
        "the failed update must not have created the plan: {err:?}"
    );
}

// Go TestService_UpdateEmptyContent.
#[tokio::test]
async fn service_update_empty_content() {
    let (svc, _dir) = new_test_service();
    must_create(&svc, "p", "v1").await;

    let err = svc
        .update(&ctx(), update_req("p", "", None))
        .await
        .unwrap_err();
    assert!(validation_message(err).contains("content must not be empty"));
}

// --- SetStatus ---------------------------------------------------------------

// Go TestService_SetStatusFreeForm.
#[tokio::test]
async fn service_set_status_free_form() {
    let (svc, _dir) = new_test_service();
    must_create(&svc, "p", "body").await;

    // Status is free-form: any non-empty string is accepted.
    for (i, status) in ["in-progress", "🚀 shipping", "waiting on review/QA"]
        .into_iter()
        .enumerate()
    {
        let i = i as i64;
        let p = svc
            .set_status(&ctx(), status_req("p", status, Some(i + 1)))
            .await
            .unwrap();
        assert_eq!(p.status, status);
        assert_eq!(
            p.version,
            Some(i + 2),
            "setting the status is a write and bumps the version"
        );
        assert_eq!(p.content, "body", "the body is preserved");
    }
}

// Go TestService_SetStatusStaleConflict.
#[tokio::test]
async fn service_set_status_stale_conflict() {
    let (svc, _dir) = new_test_service();
    svc.create(
        &ctx(),
        CreateRequest {
            status: "draft".into(),
            ..create_req("p", "body")
        },
    )
    .await
    .unwrap();
    svc.update(&ctx(), update_req("p", "v2", Some(1)))
        .await
        .unwrap();

    let err = svc
        .set_status(&ctx(), status_req("p", "done", Some(1)))
        .await
        .unwrap_err();
    let PlansError::Conflict { current, .. } = err else {
        panic!("expected a conflict, got {err:?}");
    };
    assert_eq!(current, 2);

    let got = svc.get(&ctx(), &shared_ref("p")).await.unwrap();
    assert_eq!(
        got.status, "draft",
        "the losing status write must not touch the plan"
    );
}

// Go TestService_SetStatusValidation.
#[tokio::test]
async fn service_set_status_validation() {
    let (svc, _dir) = new_test_service();
    must_create(&svc, "p", "body").await;

    let err = svc
        .set_status(&ctx(), status_req("p", "", None))
        .await
        .unwrap_err();
    assert!(validation_message(err).contains("status must not be empty"));
}

// Go TestService_SetStatusNotFound.
#[tokio::test]
async fn service_set_status_not_found() {
    let (svc, _dir) = new_test_service();

    let err = svc
        .set_status(&ctx(), status_req("ghost", "done", None))
        .await
        .unwrap_err();
    assert!(matches!(err, PlansError::NotFound { .. }), "{err:?}");
}

// --- Delete ------------------------------------------------------------------

// Go TestService_DeleteWithMatchingVersion.
#[tokio::test]
async fn service_delete_with_matching_version() {
    let (svc, _dir) = new_test_service();
    must_create(&svc, "p", "body").await;

    svc.delete(&ctx(), delete_req("p", Some(1))).await.unwrap();

    let err = svc.get(&ctx(), &shared_ref("p")).await.unwrap_err();
    assert!(matches!(err, PlansError::NotFound { .. }), "{err:?}");
}

// Go TestService_DeleteStaleConflictPreservesPlan.
#[tokio::test]
async fn service_delete_stale_conflict_preserves_plan() {
    let (svc, _dir) = new_test_service();
    must_create(&svc, "p", "v1").await;
    svc.update(&ctx(), update_req("p", "v2", Some(1)))
        .await
        .unwrap();

    let err = svc
        .delete(&ctx(), delete_req("p", Some(1)))
        .await
        .unwrap_err();
    let PlansError::Conflict { current, .. } = err else {
        panic!("expected a conflict, got {err:?}");
    };
    assert_eq!(current, 2);

    let got = svc.get(&ctx(), &shared_ref("p")).await.unwrap();
    assert_eq!(
        got.content, "v2",
        "the conflicting delete must leave the plan in place"
    );
}

// Go TestService_DeleteForce.
#[tokio::test]
async fn service_delete_force() {
    let (svc, _dir) = new_test_service();
    must_create(&svc, "p", "v1").await;

    // No expected version deletes unconditionally.
    svc.delete(&ctx(), delete_req("p", None)).await.unwrap();
}

// Go TestService_DeleteNotFound.
#[tokio::test]
async fn service_delete_not_found() {
    let (svc, _dir) = new_test_service();

    let err = svc
        .delete(&ctx(), delete_req("ghost", None))
        .await
        .unwrap_err();
    assert!(matches!(err, PlansError::NotFound { .. }), "{err:?}");
}

// Go TestService_DeleteCorrupt.
#[tokio::test]
async fn service_delete_corrupt() {
    let (svc, dir) = new_test_service();
    let path = dir.path().join("broken.json");
    std::fs::write(&path, "{nope").unwrap();

    // A guarded delete cannot verify the revision of a corrupt plan.
    let err = svc
        .delete(&ctx(), delete_req("broken", Some(1)))
        .await
        .unwrap_err();
    assert!(matches!(err, PlansError::Corrupt { .. }), "{err:?}");

    // A force delete still recovers it.
    svc.delete(&ctx(), delete_req("broken", None))
        .await
        .unwrap();
    assert!(!path.exists());
}

// --- Export ------------------------------------------------------------------

// Go TestService_ExportShared.
#[tokio::test]
async fn service_export_shared() {
    let (svc, _dir) = new_test_service();
    must_create(&svc, "p", "the body").await;

    let out = tempfile::tempdir().unwrap();
    let dest = out.path().join("nested").join("export.md");
    let result = svc
        .export(&ctx(), export_req("p", &dest, false))
        .await
        .unwrap();
    assert_eq!(result.scope, Scope::shared());
    assert_eq!(result.name, "p");
    assert_eq!(result.path, dest.to_string_lossy());
    assert_eq!(result.version, Some(1));
    assert_eq!(result.bytes_written, "the body".len());

    assert_eq!(std::fs::read_to_string(&dest).unwrap(), "the body");
}

// Go TestService_ExportNotFound.
#[tokio::test]
async fn service_export_not_found() {
    let (svc, _dir) = new_test_service();

    let out = tempfile::tempdir().unwrap();
    let dest = out.path().join("export.md");
    let err = svc
        .export(&ctx(), export_req("ghost", &dest, false))
        .await
        .unwrap_err();
    assert!(matches!(err, PlansError::NotFound { .. }), "{err:?}");
    assert!(!dest.exists());
}

// Go TestService_ExportValidation.
#[tokio::test]
async fn service_export_validation() {
    let (svc, _dir) = new_test_service();
    must_create(&svc, "p", "body").await;

    let err = svc
        .export(
            &ctx(),
            ExportRequest {
                r#ref: shared_ref("p"),
                path: String::new(),
                force: false,
            },
        )
        .await
        .unwrap_err();
    assert!(validation_message(err).contains("path must not be empty"));

    let out = tempfile::tempdir().unwrap();
    let err = svc
        .export(&ctx(), export_req("p", out.path(), false))
        .await
        .unwrap_err();
    assert!(validation_message(err).contains("directory"));
}

// Go TestService_ExportRefusesExistingDestination.
#[tokio::test]
async fn service_export_refuses_existing_destination() {
    let (svc, _dir) = new_test_service();
    must_create(&svc, "p", "new body").await;

    let out = tempfile::tempdir().unwrap();
    let dest = out.path().join("export.md");
    std::fs::write(&dest, "precious").unwrap();

    let err = svc
        .export(&ctx(), export_req("p", &dest, false))
        .await
        .unwrap_err();
    assert!(validation_message(err).contains("already exists"));

    assert_eq!(
        std::fs::read_to_string(&dest).unwrap(),
        "precious",
        "a refused export must preserve the destination"
    );
}

// Go TestService_ExportForceReplacesExistingFile.
#[tokio::test]
async fn service_export_force_replaces_existing_file() {
    let (svc, _dir) = new_test_service();
    must_create(&svc, "p", "new body").await;

    let out = tempfile::tempdir().unwrap();
    let dest = out.path().join("export.md");
    std::fs::write(&dest, "old").unwrap();

    let result = svc
        .export(&ctx(), export_req("p", &dest, true))
        .await
        .unwrap();
    assert_eq!(result.bytes_written, "new body".len());

    assert_eq!(std::fs::read_to_string(&dest).unwrap(), "new body");
}

// Go TestService_ExportForceStillRefusesDirectory.
#[tokio::test]
async fn service_export_force_still_refuses_directory() {
    let (svc, _dir) = new_test_service();
    must_create(&svc, "p", "body").await;

    let out = tempfile::tempdir().unwrap();
    let err = svc
        .export(&ctx(), export_req("p", out.path(), true))
        .await
        .unwrap_err();
    assert!(validation_message(err).contains("directory"));
}

// Go TestService_ExportConcurrentNonForceSingleWinner: two non-force
// exports racing to the same absent path yield one success and one typed
// already-exists error, and the destination holds the winner's full body.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn service_export_concurrent_non_force_single_winner() {
    let (svc, _dir) = new_test_service();
    const BODY: &str = "# plan\nthe full body\n";
    must_create(&svc, "p", BODY).await;

    let out = tempfile::tempdir().unwrap();
    let dest = out.path().join("export.md");
    let start = Arc::new(tokio::sync::Barrier::new(2));
    let tasks: Vec<_> = (0..2)
        .map(|_| {
            let (svc, dest, start) = (svc.clone(), dest.clone(), start.clone());
            tokio::spawn(async move {
                start.wait().await;
                svc.export(&ctx(), export_req("p", &dest, false)).await
            })
        })
        .collect();
    let mut failures = Vec::new();
    for task in tasks {
        if let Err(e) = task.await.unwrap() {
            failures.push(e);
        }
    }

    assert_eq!(
        failures.len(),
        1,
        "exactly one of the two racing exports must succeed: {failures:?}"
    );
    let message = validation_message(failures.remove(0));
    assert!(message.contains("already exists"), "{message}");

    assert_eq!(
        std::fs::read_to_string(&dest).unwrap(),
        BODY,
        "the loser must not have truncated or torn the winner's export"
    );
    assert_eq!(
        entries(out.path()),
        ["export.md"],
        "the losing export must clean up its temp file"
    );
}

// Go TestPublishExportNoReplace.
#[test]
fn publish_export_no_replace_publishes_full_body() {
    let dir = tempfile::tempdir().unwrap();
    let dest = dir.path().join("export.md");

    publish_export_no_replace(&dest, "the body").unwrap();

    assert_eq!(std::fs::read_to_string(&dest).unwrap(), "the body");
    assert_eq!(
        entries(dir.path()),
        ["export.md"],
        "the temp link must not survive publication"
    );

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(&dest).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o600);
    }
}

// Go TestPublishExportNoReplaceRefusesExistingDestination.
#[test]
fn publish_export_no_replace_refuses_existing_destination() {
    let dir = tempfile::tempdir().unwrap();
    let dest = dir.path().join("export.md");
    std::fs::write(&dest, "precious").unwrap();

    let err = publish_export_no_replace(&dest, "clobber").unwrap_err();
    assert_eq!(err.kind(), std::io::ErrorKind::AlreadyExists);

    assert_eq!(
        std::fs::read_to_string(&dest).unwrap(),
        "precious",
        "the refused publication must preserve the destination"
    );
    assert_eq!(
        entries(dir.path()),
        ["export.md"],
        "the refused publication must clean up its temp file"
    );
}

// --- Storage failures and injection -------------------------------------------

// Go TestService_StorageFailuresAreTyped.
#[tokio::test]
async fn service_storage_failures_are_typed() {
    let svc = new_service(Arc::new(FailingStorage));
    let out = tempfile::tempdir().unwrap();
    let export_path: PathBuf = out.path().join("x.md");
    let c = ctx();

    let results: Vec<(&str, std::result::Result<(), PlansError>)> = vec![
        ("get", svc.get(&c, &shared_ref("p")).await.map(drop)),
        (
            "create",
            svc.create(&c, create_req("p", "x")).await.map(drop),
        ),
        (
            "update",
            svc.update(&c, update_req("p", "x", None)).await.map(drop),
        ),
        (
            "set_status",
            svc.set_status(&c, status_req("p", "done", None))
                .await
                .map(drop),
        ),
        ("delete", svc.delete(&c, delete_req("p", None)).await),
        (
            "export",
            svc.export(&c, export_req("p", &export_path, false))
                .await
                .map(drop),
        ),
    ];

    for (op, result) in results {
        let err = result.unwrap_err();
        assert!(
            find::<Boom>(&err).is_some(),
            "op {op} must preserve the cause: {err}"
        );
        let PlansError::Storage { scope, .. } = err else {
            panic!("op {op}: expected a storage error, got {err:?}");
        };
        assert_eq!(scope, Scope::shared(), "op {op}");
    }
}

// Go TestService_InjectedInMemoryStorage: the service works against any
// Storage, not just the filesystem default.
#[tokio::test]
async fn service_injected_in_memory_storage() {
    let svc = new_service(Arc::new(MemStorage::default()));
    let c = ctx();

    let p = svc
        .create(
            &c,
            CreateRequest {
                status: "draft".into(),
                ..create_req("p", "v1")
            },
        )
        .await
        .unwrap();
    assert_eq!(p.version, Some(1));

    let err = svc.create(&c, create_req("p", "again")).await.unwrap_err();
    assert!(matches!(err, PlansError::Conflict { .. }), "{err:?}");

    let p = svc
        .update(&c, update_req("p", "v2", Some(1)))
        .await
        .unwrap();
    assert_eq!(p.version, Some(2));
    assert_eq!(p.status, "draft");

    let list = svc.list(&c).await.unwrap();
    assert_eq!(list.plans.len(), 1);
    assert_eq!(list.plans[0].name, "p");

    svc.delete(&c, delete_req("p", Some(2))).await.unwrap();
    let err = svc.get(&c, &shared_ref("p")).await.unwrap_err();
    assert!(matches!(err, PlansError::NotFound { .. }), "{err:?}");
}

// --- Test doubles --------------------------------------------------------------

/// Go's `base := errors.New("backend boom")`.
#[derive(Debug, thiserror::Error)]
#[error("backend boom")]
struct Boom;

fn boom() -> CoreError {
    CoreError::Other(anyhow::Error::new(Boom))
}

/// Go `failingStorage`: every method fails.
struct FailingStorage;

#[async_trait]
impl Storage for FailingStorage {
    async fn get(&self, _: &Context, _: &str) -> CoreResult<Option<plan::Plan>> {
        Err(boom())
    }
    async fn upsert(&self, _: &Context, _: UpsertRequest) -> CoreResult<plan::Plan> {
        Err(boom())
    }
    async fn list(&self, _: &Context) -> CoreResult<(Vec<Summary>, Vec<String>)> {
        Err(boom())
    }
    async fn delete(&self, _: &Context, _: &str, _: Option<i64>) -> CoreResult<bool> {
        Err(boom())
    }
}

/// Go `unsortedStorage`: lists a fixed set of plans in unsorted order.
struct UnsortedStorage {
    names: Vec<&'static str>,
}

#[async_trait]
impl Storage for UnsortedStorage {
    async fn get(&self, _: &Context, _: &str) -> CoreResult<Option<plan::Plan>> {
        Ok(None)
    }
    async fn upsert(&self, _: &Context, _: UpsertRequest) -> CoreResult<plan::Plan> {
        Err(CoreError::Other(anyhow::anyhow!("read-only")))
    }
    async fn list(&self, _: &Context) -> CoreResult<(Vec<Summary>, Vec<String>)> {
        let summaries = self
            .names
            .iter()
            .map(|name| Summary {
                name: (*name).into(),
                revision: 1,
                ..Default::default()
            })
            .collect();
        Ok((summaries, Vec::new()))
    }
    async fn delete(&self, _: &Context, _: &str, _: Option<i64>) -> CoreResult<bool> {
        Ok(false)
    }
}

/// Go `memStorage`: a minimal in-memory Storage honouring the filesystem
/// contract (revision bump, optimistic lock, must-exist guards).
#[derive(Default)]
struct MemStorage {
    plans: Mutex<BTreeMap<String, plan::Plan>>,
}

fn conflict(name: &str, expected: i64, current: i64) -> CoreError {
    CoreError::Other(anyhow::Error::new(VersionConflictError {
        name: name.into(),
        expected,
        current,
    }))
}

#[async_trait]
impl Storage for MemStorage {
    async fn get(&self, _: &Context, name: &str) -> CoreResult<Option<plan::Plan>> {
        Ok(self.plans.lock().unwrap().get(name).cloned())
    }

    async fn upsert(&self, _: &Context, req: UpsertRequest) -> CoreResult<plan::Plan> {
        let mut plans = self.plans.lock().unwrap();
        let existing = plans.get(&req.name).cloned();
        if req.must_exist && existing.is_none() {
            return Err(CoreError::Other(anyhow::Error::new(PlanNotFound(
                req.name.clone(),
            ))));
        }
        let mut p = existing.clone().unwrap_or_default();
        if req.must_not_exist && existing.is_some() {
            return Err(conflict(&req.name, 0, p.revision));
        }
        if let Some(expected) = req.expected_revision {
            if p.revision != expected {
                return Err(conflict(&req.name, expected, p.revision));
            }
        }
        p.name = req.name.clone();
        if let Some(v) = req.content {
            p.content = v;
        }
        if let Some(v) = req.title {
            p.title = v;
        }
        if let Some(v) = req.author {
            p.author = v;
        }
        if let Some(v) = req.status {
            p.status = v;
        }
        p.revision += 1;
        p.updated_at = "2024-01-01T00:00:00Z".into();
        plans.insert(req.name, p.clone());
        Ok(p)
    }

    async fn list(&self, _: &Context) -> CoreResult<(Vec<Summary>, Vec<String>)> {
        let plans = self.plans.lock().unwrap();
        Ok((plans.values().map(Summary::from).collect(), Vec::new()))
    }

    async fn delete(&self, _: &Context, name: &str, expected: Option<i64>) -> CoreResult<bool> {
        let mut plans = self.plans.lock().unwrap();
        let Some(p) = plans.get(name) else {
            return Ok(false);
        };
        if let Some(expected) = expected {
            if p.revision != expected {
                return Err(conflict(name, expected, p.revision));
            }
        }
        plans.remove(name);
        Ok(true)
    }
}

// --- service_symlink_test.go (Go `//go:build !windows`) ------------------------

/// Go `symlinkedDestination`: a regular file plus a symlink pointing at it.
#[cfg(unix)]
fn symlinked_destination(dir: &Path, target_content: &str) -> (PathBuf, PathBuf) {
    let target = dir.join("target.md");
    std::fs::write(&target, target_content).unwrap();
    let link = dir.join("link.md");
    std::os::unix::fs::symlink(&target, &link).unwrap();
    (link, target)
}

// Go TestService_ExportRefusesSymlinkDestination: a non-force export treats
// an existing symlink like any existing destination.
#[cfg(unix)]
#[tokio::test]
async fn service_export_refuses_symlink_destination() {
    let (svc, _dir) = new_test_service();
    must_create(&svc, "p", "new body").await;
    let out = tempfile::tempdir().unwrap();
    let (link, target) = symlinked_destination(out.path(), "precious");

    let err = svc
        .export(&ctx(), export_req("p", &link, false))
        .await
        .unwrap_err();
    assert!(validation_message(err).contains("already exists"));

    let info = std::fs::symlink_metadata(&link).unwrap();
    assert!(
        info.file_type().is_symlink(),
        "the refused export must leave the symlink a symlink"
    );
    assert_eq!(std::fs::read_link(&link).unwrap(), target);
    assert_eq!(
        std::fs::read_to_string(&target).unwrap(),
        "precious",
        "the refused export must not write through the symlink"
    );
}

// Go TestService_ExportRefusesDanglingSymlinkDestination: the stat
// pre-check cannot see a dangling link, but the no-replace publication
// still refuses the existing entry.
#[cfg(unix)]
#[tokio::test]
async fn service_export_refuses_dangling_symlink_destination() {
    let (svc, _dir) = new_test_service();
    must_create(&svc, "p", "new body").await;

    let out = tempfile::tempdir().unwrap();
    let link = out.path().join("link.md");
    std::os::unix::fs::symlink(out.path().join("missing.md"), &link).unwrap();

    let err = svc
        .export(&ctx(), export_req("p", &link, false))
        .await
        .unwrap_err();
    assert!(validation_message(err).contains("already exists"));

    let info = std::fs::symlink_metadata(&link).unwrap();
    assert!(
        info.file_type().is_symlink(),
        "the refused export must leave the dangling link entry in place"
    );
    assert_eq!(
        entries(out.path()),
        ["link.md"],
        "the refused export must clean up its temp file"
    );
}

// Go TestService_ExportForceReplacesSymlinkEntryNotTarget: a force export
// publishes by rename, so the link entry becomes a regular file and its
// former target is untouched.
#[cfg(unix)]
#[tokio::test]
async fn service_export_force_replaces_symlink_entry_not_target() {
    let (svc, _dir) = new_test_service();
    must_create(&svc, "p", "new body").await;
    let out = tempfile::tempdir().unwrap();
    let (link, target) = symlinked_destination(out.path(), "precious");

    let result = svc
        .export(&ctx(), export_req("p", &link, true))
        .await
        .unwrap();
    assert_eq!(result.bytes_written, "new body".len());

    let info = std::fs::symlink_metadata(&link).unwrap();
    assert!(
        info.file_type().is_file(),
        "force must replace the symlink entry itself, not write through it"
    );
    assert_eq!(std::fs::read_to_string(&link).unwrap(), "new body");
    assert_eq!(
        std::fs::read_to_string(&target).unwrap(),
        "precious",
        "the symlink target must be untouched"
    );
}
