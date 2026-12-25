//! Ports of `watch_test.go` (synctest → paused tokio clock) and
//! `watch_integration_test.go`.

use std::sync::atomic::{AtomicBool, AtomicI32, Ordering};
use std::sync::Arc;

use futures::future::BoxFuture;
use tokio::sync::{mpsc, Notify};

use super::*;
use crate::database::FileMetadata;
use crate::errors::is_cancelled;
use crate::strategy::testutil::{new_vector_store_with_db, FakeEmbeddingProvider, FakeVectorDb};
use crate::strategy::{Bm25Strategy, ChunkingConfig, MemoryBm25Db, Strategy};

type AddFn = Arc<dyn Fn(Context, String) -> BoxFuture<'static, Result<()>> + Send + Sync>;
type ProcessFn = Arc<dyn Fn(Context, Vec<String>) -> BoxFuture<'static, ()> + Send + Sync>;
type RescanFn = Arc<dyn Fn(Context) -> BoxFuture<'static, Result<()>> + Send + Sync>;

struct Hooks {
    add: AddFn,
    process: ProcessFn,
    rescan: RescanFn,
    close: Arc<dyn Fn() + Send + Sync>,
}

impl Default for Hooks {
    fn default() -> Self {
        Self {
            add: Arc::new(|_, _| Box::pin(async { Ok(()) })),
            process: Arc::new(|_, _| Box::pin(async {})),
            rescan: Arc::new(|_| Box::pin(async { Ok(()) })),
            close: Arc::new(|| {}),
        }
    }
}

#[async_trait]
impl WatchHooks for Hooks {
    async fn add_path(&self, ctx: &Context, path: &str) -> Result<()> {
        (self.add)(ctx.clone(), path.to_string()).await
    }
    async fn process(&self, ctx: &Context, files: Vec<String>) {
        (self.process)(ctx.clone(), files).await
    }
    async fn rescan(&self, ctx: &Context) -> Result<()> {
        (self.rescan)(ctx.clone()).await
    }
    fn close_watcher(&self) -> Result<()> {
        (self.close)();
        Ok(())
    }
}

struct Fake {
    events: mpsc::Sender<WatchEvent>,
    errors: mpsc::Sender<WatchError>,
    done: tokio::task::JoinHandle<Result<()>>,
}

fn start(ctx: &Context, paths: &[&str], ignore: Option<ShouldIgnoreFn>, hooks: Hooks) -> Fake {
    let (etx, mut erx) = mpsc::channel(16);
    let (rtx, mut rrx) = mpsc::channel(1);
    let paths: Vec<String> = paths.iter().map(|s| s.to_string()).collect();
    let ctx = ctx.clone();
    let done = tokio::spawn(async move { watch_file_changes(&ctx, &mut erx, &mut rrx, "test", &paths, ignore.as_ref(), &hooks).await });
    Fake {
        events: etx,
        errors: rtx,
        done,
    }
}

/// Go `synctest.Wait`: let every task run until blocked.
async fn settle() {
    for _ in 0..20 {
        tokio::task::yield_now().await;
    }
}

fn ev(name: &str, op: Op) -> WatchEvent {
    WatchEvent::new(name, op)
}

// TestWatchFileChangesDebouncesAndFilters
#[tokio::test(start_paused = true)]
async fn debounces_and_filters() {
    let ctx = Context::background().child();
    let (btx, mut batches) = mpsc::channel::<Vec<String>>(4);
    let (atx, mut added) = mpsc::channel::<String>(4);
    let hooks = Hooks {
        add: Arc::new(move |_, p| {
            let atx = atx.clone();
            Box::pin(async move {
                let _ = atx.send(p).await;
                Ok(())
            })
        }),
        process: Arc::new(move |_, f| {
            let btx = btx.clone();
            Box::pin(async move {
                let _ = btx.send(f).await;
            })
        }),
        ..Default::default()
    };
    let ignore: ShouldIgnoreFn = Arc::new(|p: &str| p == "/docs/ignored.txt");
    let w = start(&ctx, &["/docs/*.txt"], Some(ignore), hooks);
    for e in [
        ev("/docs/b.txt", Op::WRITE),
        ev("/docs/b.txt", Op::WRITE),
        ev("/docs/a.txt", Op::CREATE),
        ev("/docs/ignored.txt", Op::WRITE),
        ev("/docs/no.md", Op::WRITE),
        ev("/docs/chmod.txt", Op::CHMOD),
    ] {
        w.events.send(e).await.unwrap();
    }
    settle().await;
    assert!(batches.try_recv().is_err());
    assert_eq!(added.recv().await.unwrap(), "/docs/*.txt");
    assert_eq!(added.recv().await.unwrap(), "/docs/a.txt");
    tokio::time::sleep(FILE_WATCH_DEBOUNCE).await;
    assert_eq!(batches.recv().await.unwrap(), ["/docs/a.txt", "/docs/b.txt"]);
    settle().await;
    assert!(batches.try_recv().is_err());
    ctx.cancel.cancel();
    assert!(is_cancelled(&w.done.await.unwrap().unwrap_err()));
}

// TestWatchFileChangesCancellationDiscardsPending
#[tokio::test(start_paused = true)]
async fn cancellation_discards_pending() {
    let ctx = Context::background().child();
    let processed = Arc::new(AtomicI32::new(0));
    let p = processed.clone();
    let w = start(
        &ctx,
        &["/docs/*.txt"],
        None,
        Hooks {
            process: Arc::new(move |_, _| {
                p.fetch_add(1, Ordering::SeqCst);
                Box::pin(async {})
            }),
            ..Default::default()
        },
    );
    w.events.send(ev("/docs/a.txt", Op::WRITE)).await.unwrap();
    settle().await;
    ctx.cancel.cancel();
    assert!(is_cancelled(&w.done.await.unwrap().unwrap_err()));
    tokio::time::sleep(FILE_WATCH_DEBOUNCE * 2).await;
    assert_eq!(processed.load(Ordering::SeqCst), 0);
}

// TestWatchFileChangesJoinsProcessing
#[tokio::test(start_paused = true)]
async fn joins_processing() {
    let ctx = Context::background().child();
    let started = Arc::new(Notify::new());
    let release = Arc::new(Notify::new());
    let (s, r) = (started.clone(), release.clone());
    let w = start(
        &ctx,
        &["/docs/*.txt"],
        None,
        Hooks {
            process: Arc::new(move |_, _| {
                let (s, r) = (s.clone(), r.clone());
                Box::pin(async move {
                    s.notify_one();
                    r.notified().await;
                })
            }),
            ..Default::default()
        },
    );
    w.events.send(ev("/docs/a.txt", Op::WRITE)).await.unwrap();
    started.notified().await;
    ctx.cancel.cancel();
    settle().await;
    assert!(!w.done.is_finished(), "return must wait for in-flight indexing");
    release.notify_one();
    assert!(is_cancelled(&w.done.await.unwrap().unwrap_err()));
}

// TestWatchFileChangesOverflow
#[tokio::test(start_paused = true)]
async fn overflow() {
    let ctx = Context::background().child();
    let rescanned = Arc::new(Notify::new());
    let added = Arc::new(std::sync::Mutex::new(Vec::new()));
    let (r, a) = (rescanned.clone(), added.clone());
    let w = start(
        &ctx,
        &["/docs/*.txt"],
        None,
        Hooks {
            add: Arc::new(move |_, p| {
                a.lock().unwrap().push(p);
                Box::pin(async { Ok(()) })
            }),
            process: Arc::new(|_, _| panic!("unexpected batch")),
            rescan: Arc::new(move |_| {
                r.notify_one();
                Box::pin(async { Err(anyhow!("rescan failed")) })
            }),
            ..Default::default()
        },
    );
    w.errors.send(WatchError::Overflow).await.unwrap();
    rescanned.notified().await;
    settle().await;
    assert!(!w.done.is_finished(), "indexing failures must not stop watching");
    ctx.cancel.cancel();
    assert!(is_cancelled(&w.done.await.unwrap().unwrap_err()));
    assert_eq!(*added.lock().unwrap(), ["/docs/*.txt", "/docs/*.txt"]);
}

// TestWatchFileChangesClosedChannels
#[tokio::test]
async fn closed_channels() {
    for close_events in [true, false] {
        let (etx, mut erx) = mpsc::channel::<WatchEvent>(16);
        let (rtx, mut rrx) = mpsc::channel::<WatchError>(1);
        let _keep = if close_events {
            drop(etx);
            (None, Some(rtx))
        } else {
            drop(rtx);
            (Some(etx), None)
        };
        let err = watch_file_changes(&Context::background(), &mut erx, &mut rrx, "test", &[], None, &Hooks::default())
            .await
            .unwrap_err();
        assert!(err.to_string().contains("closed unexpectedly"), "{err}");
    }
}

// TestWatchFileChangesQueuesEditsDuringIndexing
#[tokio::test(start_paused = true)]
async fn queues_edits_during_indexing() {
    let ctx = Context::background().child();
    let (btx, mut batches) = mpsc::channel::<Vec<String>>(2);
    let release = Arc::new(Notify::new());
    let r = release.clone();
    let w = start(
        &ctx,
        &["/docs/*.txt"],
        None,
        Hooks {
            process: Arc::new(move |_, f| {
                let (btx, r) = (btx.clone(), r.clone());
                Box::pin(async move {
                    let _ = btx.send(f).await;
                    r.notified().await;
                })
            }),
            ..Default::default()
        },
    );
    w.events.send(ev("/docs/a.txt", Op::WRITE)).await.unwrap();
    assert_eq!(batches.recv().await.unwrap(), ["/docs/a.txt"]);
    w.events.send(ev("/docs/b.txt", Op::WRITE)).await.unwrap();
    w.events.send(ev("/docs/b.txt", Op::WRITE)).await.unwrap();
    tokio::time::sleep(FILE_WATCH_DEBOUNCE * 2).await;
    assert!(batches.try_recv().is_err(), "batches must never overlap");
    release.notify_one();
    assert_eq!(batches.recv().await.unwrap(), ["/docs/b.txt"]);
    ctx.cancel.cancel();
    release.notify_one();
    assert!(is_cancelled(&w.done.await.unwrap().unwrap_err()));
}

// TestWatchFileChangesExtendsDebounce
#[tokio::test(start_paused = true)]
async fn extends_debounce() {
    let ctx = Context::background().child();
    let (btx, mut batches) = mpsc::channel::<Vec<String>>(1);
    let w = start(
        &ctx,
        &["/docs/*.txt"],
        None,
        Hooks {
            process: Arc::new(move |_, f| {
                let btx = btx.clone();
                Box::pin(async move {
                    let _ = btx.send(f).await;
                })
            }),
            ..Default::default()
        },
    );
    w.events.send(ev("/docs/a.txt", Op::WRITE)).await.unwrap();
    settle().await;
    tokio::time::sleep(Duration::from_secs(1)).await;
    w.events.send(ev("/docs/b.txt", Op::WRITE)).await.unwrap();
    settle().await;
    tokio::time::sleep(Duration::from_secs(1)).await;
    settle().await;
    assert!(batches.try_recv().is_err(), "the original deadline must no longer fire");
    tokio::time::sleep(Duration::from_secs(1)).await;
    assert_eq!(batches.recv().await.unwrap(), ["/docs/a.txt", "/docs/b.txt"]);
    ctx.cancel.cancel();
    assert!(is_cancelled(&w.done.await.unwrap().unwrap_err()));
}

// TestWatchFilesAlreadyCanceled
#[tokio::test]
async fn watch_files_already_canceled() {
    let ctx = Context::background().child();
    ctx.cancel.cancel();
    let bm25 = Bm25Strategy::new("t", Arc::new(MemoryBm25Db::new()), None, 1.5, 0.75, ChunkingConfig::default(), None);
    assert!(is_cancelled(&bm25.watch_files(&ctx, &[], &ChunkingConfig::default()).await.unwrap_err()));
    let vs = new_vector_store_with_db(FakeEmbeddingProvider::failing(None), Arc::new(FakeVectorDb::default()), 1);
    assert!(is_cancelled(&vs.watch_files(&ctx, &[], &ChunkingConfig::default()).await.unwrap_err()));
}

fn flood(tx: mpsc::Sender<WatchEvent>, released: Arc<Notify>) {
    tokio::spawn(async move {
        for _ in 0..100 {
            let _ = tx.send(ev("/docs/a.txt", Op::WRITE)).await;
        }
        released.notify_waiters();
        released.notify_one();
    });
}

// TestWatchFileChangesDrainsDuringRegistration
#[tokio::test(start_paused = true)]
async fn drains_during_registration() {
    let ctx = Context::background().child();
    let add_started = Arc::new(Notify::new());
    let backend = Arc::new(Notify::new());
    let (s, b) = (add_started.clone(), backend.clone());
    let w = start(
        &ctx,
        &["/docs/*.txt"],
        None,
        Hooks {
            add: Arc::new(move |_, _| {
                let (s, b) = (s.clone(), b.clone());
                Box::pin(async move {
                    s.notify_one();
                    b.notified().await;
                    Ok(())
                })
            }),
            ..Default::default()
        },
    );
    add_started.notified().await;
    let released = Arc::new(Notify::new());
    flood(w.events.clone(), released.clone());
    released.notified().await;
    backend.notify_one();
    ctx.cancel.cancel();
    assert!(is_cancelled(&w.done.await.unwrap().unwrap_err()));
}

// TestWatchFileChangesDrainsBeforeClosingRegistration
#[tokio::test(start_paused = true)]
async fn drains_before_closing_registration() {
    let ctx = Context::background().child();
    let started = Arc::new(Notify::new());
    let backend = Arc::new(Notify::new());
    let registration_done = Arc::new(AtomicBool::new(false));
    let (s, b, rd, rd2) = (started.clone(), backend.clone(), registration_done.clone(), registration_done.clone());
    let w = start(
        &ctx,
        &["/docs/*.txt"],
        None,
        Hooks {
            add: Arc::new(move |_, _| {
                let (s, b, rd) = (s.clone(), b.clone(), rd.clone());
                Box::pin(async move {
                    s.notify_one();
                    b.notified().await;
                    rd.store(true, Ordering::SeqCst);
                    Ok(())
                })
            }),
            close: Arc::new(move || assert!(rd2.load(Ordering::SeqCst), "Close must not race backend Add reply")),
            ..Default::default()
        },
    );
    started.notified().await;
    ctx.cancel.cancel();
    let (tx, b2) = (w.events.clone(), backend.clone());
    tokio::spawn(async move {
        for _ in 0..100 {
            let _ = tx.send(ev("/docs/a.txt", Op::WRITE)).await;
        }
        b2.notify_one();
    });
    assert!(is_cancelled(&w.done.await.unwrap().unwrap_err()));
}

// TestExcludedCreatesDoNotDelayPendingChanges
#[tokio::test(start_paused = true)]
async fn excluded_creates_do_not_delay_pending_changes() {
    let ctx = Context::background().child();
    let (btx, mut batches) = mpsc::channel::<Vec<String>>(4);
    let ignore: ShouldIgnoreFn = Arc::new(|p: &str| p == "/docs/ignored.txt");
    let w = start(
        &ctx,
        &["/docs/*.txt"],
        Some(ignore),
        Hooks {
            process: Arc::new(move |_, f| {
                let btx = btx.clone();
                Box::pin(async move {
                    let _ = btx.send(f).await;
                })
            }),
            ..Default::default()
        },
    );
    w.events.send(ev("/docs/wanted.txt", Op::WRITE)).await.unwrap();
    settle().await;
    tokio::time::sleep(Duration::from_secs(1)).await;
    w.events.send(ev("/docs/other.md", Op::CREATE)).await.unwrap();
    w.events.send(ev("/docs/ignored.txt", Op::CREATE)).await.unwrap();
    settle().await;
    tokio::time::sleep(Duration::from_secs(1)).await;
    settle().await;
    assert_eq!(batches.recv().await.unwrap(), ["/docs/wanted.txt"]);
    ctx.cancel.cancel();
    assert!(is_cancelled(&w.done.await.unwrap().unwrap_err()));
}

// TestWatchFileChangesOverflowRescansAndContinues
#[tokio::test(start_paused = true)]
async fn overflow_rescans_and_continues() {
    let ctx = Context::background().child();
    let scanned = Arc::new(Notify::new());
    let (btx, mut batches) = mpsc::channel::<Vec<String>>(1);
    let sc = scanned.clone();
    let w = start(
        &ctx,
        &["/docs/*.txt"],
        None,
        Hooks {
            process: Arc::new(move |_, f| {
                let btx = btx.clone();
                Box::pin(async move {
                    let _ = btx.send(f).await;
                })
            }),
            rescan: Arc::new(move |_| {
                sc.notify_one();
                Box::pin(async { Ok(()) })
            }),
            ..Default::default()
        },
    );
    w.errors.send(WatchError::Overflow).await.unwrap();
    scanned.notified().await;
    w.events.send(ev("/docs/next.txt", Op::WRITE)).await.unwrap();
    assert_eq!(batches.recv().await.unwrap(), ["/docs/next.txt"]);
    ctx.cancel.cancel();
    assert!(is_cancelled(&w.done.await.unwrap().unwrap_err()));
}

// TestWatchFileChangesReconcilesCreatedDirectory (integration: real fs)
#[tokio::test]
async fn reconciles_created_directory() {
    let dir = tempfile::tempdir().unwrap();
    let root = crate::strategy::helpers::eval_symlinks(dir.path()).unwrap();
    let rs = root.to_string_lossy().into_owned();
    let ctx = with_watch_debounce(&Context::background(), Duration::from_millis(25)).child();
    let entered = Arc::new(Notify::new());
    let release = Arc::new(Notify::new());
    let (ftx, mut found) = mpsc::channel::<Vec<String>>(1);
    let (e, r) = (entered.clone(), release.clone());
    let rs2 = rs.clone();
    let w = start(
        &ctx,
        &[&rs],
        None,
        Hooks {
            process: Arc::new(move |_, _| {
                let (e, r) = (e.clone(), r.clone());
                Box::pin(async move {
                    e.notify_one();
                    r.notified().await;
                })
            }),
            rescan: Arc::new(move |c| {
                let (ftx, rs) = (ftx.clone(), rs2.clone());
                Box::pin(async move {
                    let files = ruagent_support::fsx::collect_files(&c.cancel, &[rs], None).unwrap_or_default();
                    let _ = ftx.send(files).await;
                    Ok(())
                })
            }),
            ..Default::default()
        },
    );
    let initial = root.join("a.txt");
    std::fs::write(&initial, "before").unwrap();
    w.events.send(ev(&initial.to_string_lossy(), Op::WRITE)).await.unwrap();
    entered.notified().await;
    let child = root.join("new");
    std::fs::create_dir(&child).unwrap();
    w.events.send(ev(&child.to_string_lossy(), Op::CREATE)).await.unwrap();
    let target = child.join("b.txt");
    std::fs::write(&target, "new content").unwrap();
    release.notify_one();
    let files = tokio::time::timeout(Duration::from_secs(10), found.recv()).await.unwrap().unwrap();
    assert!(files.contains(&ruagent_support::fsx::normalize_path(&target.to_string_lossy())), "{files:?}");
    ctx.cancel.cancel();
    let _ = tokio::time::timeout(Duration::from_secs(5), w.done).await.unwrap();
}

// TestStrategiesWatchFiles (real notify watcher)
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn strategies_watch_files() {
    for kind in ["bm25", "vector"] {
        let dir = tempfile::tempdir().unwrap();
        let root = crate::strategy::helpers::eval_symlinks(dir.path()).unwrap();
        let path = root.join("document.txt");
        let ps = path.to_string_lossy().into_owned();
        std::fs::write(&path, "original document content").unwrap();
        let ctx = with_watch_debounce(&Context::background(), Duration::from_millis(25)).child();
        let docs = vec![root.to_string_lossy().into_owned()];
        let strategy: Arc<dyn Strategy>;
        let meta: Box<dyn Fn() -> BoxFuture<'static, Option<FileMetadata>> + Send + Sync>;
        if kind == "bm25" {
            let db = Arc::new(MemoryBm25Db::new());
            strategy = Arc::new(Bm25Strategy::new("test", db.clone(), None, 1.5, 0.75, ChunkingConfig { size: 1024, ..Default::default() }, None));
            let ps = ps.clone();
            meta = Box::new(move || {
                let (db, ps) = (db.clone(), ps.clone());
                Box::pin(async move { crate::strategy::Bm25Database::get_file_metadata(db.as_ref(), &Context::background(), &ps).await.unwrap() })
            });
        } else {
            let db = Arc::new(FakeVectorDb::default());
            strategy = Arc::new(new_vector_store_with_db(FakeEmbeddingProvider::failing(None), db.clone(), 1));
            let ps = ps.clone();
            meta = Box::new(move || {
                let (db, ps) = (db.clone(), ps.clone());
                Box::pin(async move { crate::strategy::VectorStoreDb::get_file_metadata(db.as_ref(), &Context::background(), &ps).await.unwrap() })
            });
        }
        strategy.initialize(&ctx, &docs, &ChunkingConfig::default()).await.unwrap();
        let before = meta().await.expect("indexed");
        let (s, c, d) = (strategy.clone(), ctx.clone(), docs.clone());
        let task = tokio::spawn(async move { s.watch_files(&c, &d, &ChunkingConfig::default()).await });
        let deadline = std::time::Instant::now() + Duration::from_secs(10);
        let mut last_write = std::time::Instant::now() - Duration::from_secs(1);
        loop {
            if last_write.elapsed() > Duration::from_millis(75) {
                std::fs::write(&path, "updated document content").unwrap();
                last_write = std::time::Instant::now();
            }
            if meta().await.is_some_and(|m| m.file_hash != before.file_hash) {
                break;
            }
            assert!(std::time::Instant::now() < deadline, "{kind}: change never re-indexed");
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        ctx.cancel.cancel();
        let r = tokio::time::timeout(Duration::from_secs(5), task).await.expect("watcher stops").unwrap();
        assert!(is_cancelled(&r.unwrap_err()));
        strategy.close().unwrap();
    }
}
