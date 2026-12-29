//! Ports of `memory_test.go` and the storage parts of `plan_test.go` /
//! `plan_lock_test.go`.

use super::*;
use crate::errors::find;

fn ctx() -> Context {
    Context::background()
}

fn s(v: &str) -> Option<String> {
    Some(v.to_string())
}

fn conflict(e: &Error) -> &VersionConflictError {
    find::<VersionConflictError>(e).expect("version conflict")
}

/// Go `runStorageConformance`.
async fn conformance(st: &dyn Storage) {
    let c = ctx();
    assert!(st.get(&c, "missing").await.unwrap().is_none());
    let (plans, warnings) = st.list(&c).await.unwrap();
    assert!(plans.is_empty() && warnings.is_empty());

    let p = st
        .upsert(
            &c,
            UpsertRequest {
                name: "release".into(),
                content: s("v1"),
                title: s("Release"),
                author: s("alice"),
                status: s("draft"),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    assert_eq!(
        (
            p.name.as_str(),
            p.content.as_str(),
            p.title.as_str(),
            p.author.as_str(),
            p.status.as_str(),
            p.revision
        ),
        ("release", "v1", "Release", "alice", "draft", 1)
    );
    assert!(!p.updated_at.is_empty());
    assert_eq!(st.get(&c, "release").await.unwrap().unwrap(), p);

    let e = st
        .upsert(
            &c,
            UpsertRequest {
                name: "release".into(),
                content: s("clobber"),
                must_not_exist: true,
                ..Default::default()
            },
        )
        .await
        .unwrap_err();
    assert_eq!((conflict(&e).expected, conflict(&e).current), (0, 1));
    assert_eq!(
        st.get(&c, "release").await.unwrap().unwrap(),
        p,
        "refused create must not touch the plan"
    );

    let fresh = st
        .upsert(
            &c,
            UpsertRequest {
                name: "fresh".into(),
                content: s("f"),
                must_not_exist: true,
                ..Default::default()
            },
        )
        .await
        .unwrap();
    assert_eq!(fresh.revision, 1);
    assert!(st.delete(&c, "fresh", Some(1)).await.unwrap());

    let p2 = st
        .upsert(
            &c,
            UpsertRequest {
                name: "release".into(),
                content: s("v2"),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    assert_eq!(
        (
            p2.revision,
            p2.content.as_str(),
            p2.title.as_str(),
            p2.author.as_str(),
            p2.status.as_str()
        ),
        (2, "v2", "Release", "alice", "draft")
    );
    let p3 = st
        .upsert(
            &c,
            UpsertRequest {
                name: "release".into(),
                content: s("v3"),
                author: s("bob"),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    assert_eq!((p3.revision, p3.author.as_str()), (3, "bob"));
    let p4 = st
        .upsert(
            &c,
            UpsertRequest {
                name: "release".into(),
                status: s("done"),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    assert_eq!(
        (p4.revision, p4.status.as_str(), p4.content.as_str()),
        (4, "done", "v3")
    );

    let e = st
        .upsert(
            &c,
            UpsertRequest {
                name: "ghost".into(),
                status: s("x"),
                must_exist: true,
                ..Default::default()
            },
        )
        .await
        .unwrap_err();
    assert!(find::<PlanNotFound>(&e).is_some());
    assert_eq!(e.to_string(), "plan not found: \"ghost\"");

    let p5 = st
        .upsert(
            &c,
            UpsertRequest {
                name: "release".into(),
                content: s("v5"),
                expected_revision: Some(4),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    assert_eq!(p5.revision, 5);
    let e = st
        .upsert(
            &c,
            UpsertRequest {
                name: "release".into(),
                content: s("stale"),
                expected_revision: Some(4),
                ..Default::default()
            },
        )
        .await
        .unwrap_err();
    assert_eq!((conflict(&e).expected, conflict(&e).current), (4, 5));
    let got = st.get(&c, "release").await.unwrap().unwrap();
    assert_eq!((got.revision, got.content.as_str()), (5, "v5"));

    st.upsert(
        &c,
        UpsertRequest {
            name: "alpha".into(),
            content: s("a"),
            ..Default::default()
        },
    )
    .await
    .unwrap();
    let (plans, warnings) = st.list(&c).await.unwrap();
    assert_eq!(
        plans.iter().map(|p| p.name.as_str()).collect::<Vec<_>>(),
        ["alpha", "release"]
    );
    assert_eq!(plans[1].status, "done");
    assert!(warnings.is_empty());

    let e = st.delete(&c, "release", Some(1)).await.unwrap_err();
    assert!(find::<VersionConflictError>(&e).is_some());
    assert!(st.get(&c, "release").await.unwrap().is_some());
    assert!(st.delete(&c, "release", Some(5)).await.unwrap());
    assert!(st.get(&c, "release").await.unwrap().is_none());
    assert!(!st.delete(&c, "release", None).await.unwrap());
}

#[tokio::test]
async fn memory_storage_conformance() {
    conformance(&MemoryStorage::new()).await;
}

#[tokio::test]
async fn filesystem_storage_conformance() {
    let dir = tempfile::tempdir().unwrap();
    conformance(&FilesystemStorage::new(dir.path())).await;
}

#[tokio::test]
async fn memory_instances_are_independent() {
    let (a, b) = (MemoryStorage::new(), MemoryStorage::new());
    a.upsert(
        &ctx(),
        UpsertRequest {
            name: "p".into(),
            content: s("x"),
            ..Default::default()
        },
    )
    .await
    .unwrap();
    assert!(b.get(&ctx(), "p").await.unwrap().is_none());
}

#[tokio::test]
async fn storages_validate_names() {
    let dir = tempfile::tempdir().unwrap();
    let backends: Vec<Box<dyn Storage>> = vec![
        Box::new(MemoryStorage::new()),
        Box::new(FilesystemStorage::new(dir.path())),
    ];
    for st in backends {
        for name in ["", "Bad", "../x", "a b", "-lead", "x.y"] {
            assert!(st.get(&ctx(), name).await.is_err(), "get {name:?}");
            assert!(st
                .upsert(
                    &ctx(),
                    UpsertRequest {
                        name: name.into(),
                        content: s("x"),
                        ..Default::default()
                    }
                )
                .await
                .is_err());
            assert!(st.delete(&ctx(), name, None).await.is_err());
        }
        assert!(st.list(&ctx()).await.unwrap().0.is_empty());
    }
}

#[test]
fn validate_name_rows() {
    for ok in ["release", "db-migration", "db_migration", "0day", "a"] {
        assert!(validate_name(ok).is_ok(), "{ok}");
    }
    for bad in ["", "Release", "-x", "_x", "a/b", "a..b", "ünï"] {
        assert!(validate_name(bad).is_err(), "{bad}");
    }
    assert_eq!(
        validate_name("Bad").unwrap_err().to_string(),
        "invalid plan name \"Bad\": use only lowercase letters, digits, '-' and '_', starting with a letter or digit"
    );
}

#[tokio::test]
async fn memory_storage_observes_context() {
    let st = MemoryStorage::new();
    st.upsert(
        &ctx(),
        UpsertRequest {
            name: "p".into(),
            content: s("x"),
            ..Default::default()
        },
    )
    .await
    .unwrap();
    let c = ctx();
    c.cancel.cancel();
    assert!(matches!(st.get(&c, "p").await, Err(Error::Cancelled)));
    assert!(matches!(st.list(&c).await, Err(Error::Cancelled)));
    assert!(matches!(
        st.upsert(
            &c,
            UpsertRequest {
                name: "p".into(),
                content: s("y"),
                ..Default::default()
            }
        )
        .await,
        Err(Error::Cancelled)
    ));
    assert!(matches!(
        st.delete(&c, "p", None).await,
        Err(Error::Cancelled)
    ));
    let got = st.get(&ctx(), "p").await.unwrap().unwrap();
    assert_eq!((got.content.as_str(), got.revision), ("x", 1));
}

#[tokio::test]
async fn content_cap_applies_to_both_backends() {
    let dir = tempfile::tempdir().unwrap();
    let backends: Vec<Box<dyn Storage>> = vec![
        Box::new(MemoryStorage::new()),
        Box::new(FilesystemStorage::new(dir.path())),
    ];
    let at_cap = "a".repeat(MAX_PLAN_CONTENT_SIZE);
    for st in backends {
        let p = st
            .upsert(
                &ctx(),
                UpsertRequest {
                    name: "p".into(),
                    content: Some(at_cap.clone()),
                    ..Default::default()
                },
            )
            .await
            .unwrap();
        assert_eq!(p.content.len(), MAX_PLAN_CONTENT_SIZE);
        let e = st
            .upsert(
                &ctx(),
                UpsertRequest {
                    name: "p".into(),
                    content: Some(format!("{at_cap}a")),
                    ..Default::default()
                },
            )
            .await
            .unwrap_err();
        assert!(e.to_string().contains("too large"), "{e}");
        assert_eq!(
            st.get(&ctx(), "p").await.unwrap().unwrap().revision,
            1,
            "refused write must not bump"
        );
    }
    assert_eq!(MAX_PLAN_FILE_SIZE, MAX_PLAN_CONTENT_SIZE);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn concurrent_guarded_writes_one_winner() {
    let dir = tempfile::tempdir().unwrap();
    let backends: Vec<Arc<dyn Storage>> = vec![
        Arc::new(MemoryStorage::new()),
        Arc::new(FilesystemStorage::new(dir.path())),
    ];
    for st in backends {
        st.upsert(
            &ctx(),
            UpsertRequest {
                name: "p".into(),
                content: s("0"),
                ..Default::default()
            },
        )
        .await
        .unwrap();
        let hs: Vec<_> = (0..10)
            .map(|i| {
                let st = st.clone();
                tokio::spawn(async move {
                    st.upsert(
                        &ctx(),
                        UpsertRequest {
                            name: "p".into(),
                            content: Some(i.to_string()),
                            expected_revision: Some(1),
                            ..Default::default()
                        },
                    )
                    .await
                    .is_ok()
                })
            })
            .collect();
        let mut wins = 0;
        for h in hs {
            wins += h.await.unwrap() as usize;
        }
        assert_eq!(wins, 1, "exactly one guarded writer wins");
        assert_eq!(st.get(&ctx(), "p").await.unwrap().unwrap().revision, 2);
    }
}

#[tokio::test]
async fn filesystem_must_not_exist_rejects_revision_zero_file() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("p.json");
    std::fs::write(&path, r#"{"name":"p","content":"keep"}"#).unwrap();
    let st = FilesystemStorage::new(dir.path());
    let e = st
        .upsert(
            &ctx(),
            UpsertRequest {
                name: "p".into(),
                content: s("x"),
                must_not_exist: true,
                ..Default::default()
            },
        )
        .await
        .unwrap_err();
    assert_eq!((conflict(&e).expected, conflict(&e).current), (0, 0));
    assert_eq!(
        std::fs::read_to_string(&path).unwrap(),
        r#"{"name":"p","content":"keep"}"#
    );
}

#[tokio::test]
async fn filesystem_corrupt_and_directory_plans() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("bad.json"), "{not json").unwrap();
    std::fs::create_dir(dir.path().join("dir.json")).unwrap();
    std::fs::write(
        dir.path().join("good.json"),
        r#"{"name":"drifted","content":"c","revision":3}"#,
    )
    .unwrap();
    std::fs::write(dir.path().join("notes.txt"), "ignored").unwrap();
    let st = FilesystemStorage::new(dir.path());
    let e = st.get(&ctx(), "bad").await.unwrap_err();
    let c = find::<CorruptPlanError>(&e).expect("typed corrupt error");
    assert_eq!(c.file, "bad.json");
    assert!(e.to_string().starts_with("plan file bad.json is corrupt:"));
    let (plans, warnings) = st.list(&ctx()).await.unwrap();
    assert_eq!(plans.len(), 1);
    assert_eq!(plans[0].name, "good", "listed name comes from the filename");
    assert_eq!(warnings.len(), 1, "{warnings:?}");
    assert!(warnings[0].starts_with("skipped \"bad\""));
    assert_eq!(st.get(&ctx(), "good").await.unwrap().unwrap().name, "good");
    // Unguarded delete recovers a corrupt plan; a guarded one cannot read it.
    assert!(st.delete(&ctx(), "bad", Some(1)).await.is_err());
    assert!(st.delete(&ctx(), "bad", None).await.unwrap());
}

#[tokio::test]
async fn filesystem_lock_sentinel_persists_and_is_not_a_plan() {
    let dir = tempfile::tempdir().unwrap();
    let st = FilesystemStorage::new(dir.path());
    st.upsert(
        &ctx(),
        UpsertRequest {
            name: "p".into(),
            content: s("x"),
            ..Default::default()
        },
    )
    .await
    .unwrap();
    assert!(dir.path().join(LOCK_FILE_NAME).exists());
    st.delete(&ctx(), "p", None).await.unwrap();
    assert!(
        dir.path().join(LOCK_FILE_NAME).exists(),
        "sentinel is never deleted"
    );
    assert!(st.list(&ctx()).await.unwrap().0.is_empty());
}

#[tokio::test]
async fn filesystem_write_honors_context_while_lock_held() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(dir.path()).unwrap();
    let holder = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(dir.path().join(LOCK_FILE_NAME))
        .unwrap();
    holder.lock().unwrap();
    let st = FilesystemStorage::new(dir.path());
    let c = ctx().child();
    let c2 = c.clone();
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(50)).await;
        c2.cancel.cancel();
    });
    let e = st
        .upsert(
            &c,
            UpsertRequest {
                name: "p".into(),
                content: s("x"),
                ..Default::default()
            },
        )
        .await
        .unwrap_err();
    assert!(matches!(e, Error::Cancelled));
    // Reads stay lock-free while a writer is blocked.
    assert!(st.list(&ctx()).await.unwrap().0.is_empty());
    holder.unlock().unwrap();
    st.upsert(
        &ctx(),
        UpsertRequest {
            name: "p".into(),
            content: s("x"),
            ..Default::default()
        },
    )
    .await
    .unwrap();
}

#[tokio::test]
async fn filesystem_oversized_plan_file_reported_corrupt() {
    let dir = tempfile::tempdir().unwrap();
    let f = std::fs::File::create(dir.path().join("huge.json")).unwrap();
    f.set_len(MAX_ENCODED_PLAN_SIZE as u64 + 1).unwrap();
    let st = FilesystemStorage::new(dir.path());
    let e = st.get(&ctx(), "huge").await.unwrap_err();
    assert!(find::<CorruptPlanError>(&e).is_some(), "{e}");
}

#[test]
fn shared_storage_is_a_singleton() {
    assert!(Arc::ptr_eq(&shared_storage(), &shared_storage()));
}

#[test]
fn rfc3339_timestamp_shape() {
    let t = now_rfc3339();
    assert_eq!(t.len(), 20, "{t}");
    assert!(t.ends_with('Z') && t.as_bytes()[10] == b'T');
    assert_eq!(civil_from_days(0), (1970, 1, 1));
    assert_eq!(civil_from_days(19_723), (2024, 1, 1));
}

#[test]
fn describes() {
    assert_eq!(MemoryStorage::new().describe().as_deref(), Some("memory"));
    assert_eq!(
        FilesystemStorage::new("/x").describe().as_deref(),
        Some("dir=/x")
    );
}

/// Go `TestMemoryStorage_Describe`.
#[test]
fn memory_storage_describe() {
    use crate::capabilities::Describer;
    let ts = super::super::PlanToolSet::with_storage(Arc::new(MemoryStorage::new()));
    assert_eq!(ts.describe(), "plan(memory)");
}

/// Go `TestMemoryStorage_ZeroValueUsable`.
#[tokio::test]
async fn memory_storage_zero_value_usable() {
    let st = MemoryStorage::default();
    assert!(st.list(&ctx()).await.unwrap().0.is_empty());
    st.upsert(
        &ctx(),
        UpsertRequest {
            name: "p".into(),
            content: s("x"),
            ..Default::default()
        },
    )
    .await
    .unwrap();
}

/// Go `TestMemoryStorage_AcceptsWhatFilesystemAccepts`: both backends
/// measure the same pretty JSON, so they accept and refuse identically.
#[tokio::test]
async fn memory_storage_accepts_what_filesystem_accepts() {
    let probe = Plan {
        name: "p".into(),
        content: "x".into(),
        status: "s".into(),
        revision: 1,
        updated_at: now_rfc3339(),
        ..Default::default()
    };
    let encoded = serde_json::to_vec_pretty(&probe).unwrap();
    let room = MAX_ENCODED_PLAN_SIZE - encoded.len() + 1;
    assert!(room > 6 * MAX_PLAN_CONTENT_SIZE);
    let nuls = |n: usize| "\0".repeat(n);
    let full = nuls(MAX_PLAN_CONTENT_SIZE);
    let content_room = room - (full.len() * 6 - 1);
    let rows = [
        (
            "plain metadata at the bound",
            "x".to_string(),
            "s".repeat(room),
            true,
        ),
        (
            "plain metadata one past",
            "x".to_string(),
            "s".repeat(room + 1),
            false,
        ),
        (
            "escaped metadata at the bound",
            "x".to_string(),
            nuls(room / 6),
            true,
        ),
        (
            "escaped metadata one past",
            "x".to_string(),
            nuls(room / 6 + 1),
            false,
        ),
        (
            "full content, escaped metadata at bound",
            full.clone(),
            nuls(content_room / 6),
            true,
        ),
        (
            "full content, escaped metadata one past",
            full.clone(),
            nuls(content_room / 6 + 1),
            false,
        ),
    ];
    for (name, content, status, accepted) in rows {
        let req = || UpsertRequest {
            name: "p".into(),
            content: Some(content.clone()),
            status: Some(status.clone()),
            ..Default::default()
        };
        let mem = MemoryStorage::new();
        let dir = tempfile::tempdir().unwrap();
        let mem_r = mem.upsert(&ctx(), req()).await;
        let fs_r = FilesystemStorage::new(dir.path())
            .upsert(&ctx(), req())
            .await;
        if accepted {
            mem_r.unwrap();
            fs_r.unwrap();
            continue;
        }
        let fs_e = fs_r.unwrap_err().to_string();
        assert!(fs_e.contains("is too large to store"), "{name}: {fs_e}");
        assert_eq!(mem_r.unwrap_err().to_string(), fs_e, "{name}");
        assert!(
            mem.get(&ctx(), "p").await.unwrap().is_none(),
            "{name}: a refused write stores nothing"
        );
    }
}

/// Go `TestMemoryStorage_NoAliasing`: requests and returned plans are owned
/// copies, so edits to them never reach the store.
#[tokio::test]
async fn memory_storage_no_aliasing() {
    let st = MemoryStorage::new();
    let mut content = "v1".to_string();
    let mut written = st
        .upsert(
            &ctx(),
            UpsertRequest {
                name: "p".into(),
                content: Some(content.clone()),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    content.push_str("-mutated-after-write");
    written.content = "mutated-result".into();
    written.revision = 99;
    let mut got = st.get(&ctx(), "p").await.unwrap().unwrap();
    assert_eq!((got.content.as_str(), got.revision), ("v1", 1));
    got.content = "mutated-read".into();
    assert_eq!(st.get(&ctx(), "p").await.unwrap().unwrap().content, "v1");
    let (mut plans, _) = st.list(&ctx()).await.unwrap();
    plans[0].name = "renamed".into();
    assert!(st.get(&ctx(), "p").await.unwrap().is_some());
    let _ = (content, written, got, plans);
}

/// Go `TestMemoryStorage_ConcurrentReadsAndWrites`.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn memory_storage_concurrent_reads_and_writes() {
    let st = Arc::new(MemoryStorage::new());
    let mut hs = Vec::new();
    for i in 0..32 {
        let st = st.clone();
        hs.push(tokio::spawn(async move {
            for _ in 0..50 {
                match i % 4 {
                    0 => st
                        .upsert(
                            &ctx(),
                            UpsertRequest {
                                name: "p".into(),
                                content: s("x"),
                                author: s("a"),
                                ..Default::default()
                            },
                        )
                        .await
                        .map(|_| ()),
                    1 => st.get(&ctx(), "p").await.map(|_| ()),
                    2 => st
                        .list(&ctx())
                        .await
                        .map(|(_, w)| assert!(w.is_empty(), "unexpected warnings: {w:?}")),
                    _ => st.delete(&ctx(), "p", None).await.map(|_| ()),
                }
                .unwrap_or_else(|e| panic!("worker {i}: {e}"));
            }
        }));
    }
    for h in hs {
        h.await.unwrap();
    }
}
