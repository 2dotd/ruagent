//! Ports of `vector_store_test.go`, `vector_store_db_test.go`,
//! `vector_store_shared_db_test.go`, `sqlite_vector_db_test.go`,
//! `usage_test.go`, `embedding_lifetime_test.go` and the vector half of
//! `source_test.go`.

use std::collections::{BTreeMap, HashSet};
use std::sync::atomic::{AtomicBool, AtomicI64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use ruagent_core::Context;
use tokio::sync::{mpsc, Notify};

use super::super::testutil::*;
use super::super::{MemoryVectorDb, SqliteVectorDb, Strategy};
use super::*;
use crate::errors::{is_cancelled, retryable_http_status, status_code};

fn bg() -> Context {
    Context::background()
}

// TestInitializeAbortsOnNonRetryableModelError
#[tokio::test]
async fn initialize_aborts_on_non_retryable_model_error() {
    let dir = tempfile::tempdir().unwrap();
    let docs = write_test_docs(dir.path(), 5);
    let fake = FakeEmbeddingProvider::failing(Some(status_err(404, "not_found_error: model: claude-sonnet-4-7")));
    let store = new_vector_store_with_db(fake.clone(), Arc::new(FakeVectorDb::default()), 1);
    let err = store.initialize(&bg(), &docs, &chunking()).await.unwrap_err();
    assert!(is_indexing_aborted(&err));
    assert_eq!(fake.calls.load(Ordering::SeqCst), 1, "stops after the first non-retryable error");
}

// TestInitializeContinuesOnTransientModelError
#[tokio::test]
async fn initialize_continues_on_transient_model_error() {
    let dir = tempfile::tempdir().unwrap();
    let docs = write_test_docs(dir.path(), 5);
    let fake = FakeEmbeddingProvider::failing(Some(status_err(500, "internal server error")));
    fake.fail_first.store(1, Ordering::SeqCst);
    let store = new_vector_store_with_db(fake.clone(), Arc::new(FakeVectorDb::default()), 1);
    store.initialize(&bg(), &docs, &chunking()).await.unwrap();
    assert_eq!(fake.calls.load(Ordering::SeqCst), docs.len() as i64);
}

async fn sustained(code: u16, concurrency: i64) {
    let dir = tempfile::tempdir().unwrap();
    let docs = write_test_docs(dir.path(), 5);
    let fake = FakeEmbeddingProvider::failing(Some(status_err(code, &format!("HTTP {code} error from provider"))));
    let store = new_vector_store_with_db(fake.clone(), Arc::new(FakeVectorDb::default()), concurrency);
    let err = store.initialize(&bg(), &docs, &chunking()).await.unwrap_err();
    assert_eq!(fake.calls.load(Ordering::SeqCst), docs.len() as i64, "{code}");
    assert!(!is_indexing_aborted(&err), "{code}");
    assert_eq!(status_code(&err), Some(code));
    assert!(retryable_http_status(&err));
}

// TestInitializeSurfacesSustainedTransientModelError (5 rows)
#[tokio::test]
async fn initialize_surfaces_sustained_transient_model_error() {
    for code in [408, 500, 502, 503, 504] {
        sustained(code, 1).await;
    }
}

// TestInitializeSurfacesSustainedTransientModelError_ConcurrentFailures
#[tokio::test]
async fn initialize_surfaces_sustained_transient_concurrent() {
    sustained(503, 5).await;
}

// TestCheckAndReindexAbortsOnNonRetryableModelError
#[tokio::test]
async fn check_and_reindex_aborts_on_non_retryable() {
    let dir = tempfile::tempdir().unwrap();
    let docs = write_test_docs(dir.path(), 5);
    let fake = FakeEmbeddingProvider::failing(Some(status_err(429, "too many requests")));
    let store = new_vector_store_with_db(fake.clone(), Arc::new(FakeVectorDb::default()), 1);
    let err = store.check_and_reindex_changed_files(&bg(), &docs, &chunking()).await.unwrap_err();
    assert!(is_indexing_aborted(&err));
    assert_eq!(fake.calls.load(Ordering::SeqCst), 1);
}

struct AbortingInputBuilder {
    calls: AtomicI64,
    err: ErrFn,
}

#[async_trait]
impl EmbeddingInputBuilder for AbortingInputBuilder {
    async fn build_embedding_input(&self, _: &Context, _: &str, _: &Chunk) -> Result<String> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        Err((self.err)().into())
    }
}

// TestBuildEmbeddingInputsAbortsOnNonRetryableModelError
#[tokio::test]
async fn build_embedding_inputs_aborts_on_non_retryable() {
    let dir = tempfile::tempdir().unwrap();
    let docs = write_test_docs(dir.path(), 5);
    let fake = FakeEmbeddingProvider::failing(None);
    let store = new_vector_store_with_db(fake.clone(), Arc::new(FakeVectorDb::default()), 1);
    let b = Arc::new(AbortingInputBuilder {
        calls: AtomicI64::new(0),
        err: status_err(404, "not_found_error: model: claude-sonnet-4-7"),
    });
    store.set_embedding_input_builder(Some(b.clone()));
    let err = store.initialize(&bg(), &docs, &chunking()).await.unwrap_err();
    assert!(is_indexing_aborted(&err));
    assert_eq!(fake.calls.load(Ordering::SeqCst), 0);
    assert_eq!(b.calls.load(Ordering::SeqCst), 1);
}

// TestBuildEmbeddingInputsFallsBackOnTransientError
#[tokio::test]
async fn build_embedding_inputs_falls_back_on_transient() {
    let dir = tempfile::tempdir().unwrap();
    let docs = write_test_docs(dir.path(), 5);
    let fake = FakeEmbeddingProvider::failing(None);
    let store = new_vector_store_with_db(fake.clone(), Arc::new(FakeVectorDb::default()), 1);
    store.set_embedding_input_builder(Some(Arc::new(AbortingInputBuilder {
        calls: AtomicI64::new(0),
        err: plain_err("request timeout"),
    })));
    store.initialize(&bg(), &docs, &chunking()).await.unwrap();
    assert_eq!(fake.calls.load(Ordering::SeqCst), docs.len() as i64);
}

fn file_source() -> FileSource {
    FileSource::default()
}

// TestIndexFile_InterruptedCommitLeavesHashUnrecorded
#[tokio::test]
async fn index_file_interrupted_commit_leaves_hash_unrecorded() {
    let dir = tempfile::tempdir().unwrap();
    let docs = write_test_docs(dir.path(), 1);
    let db = Arc::new(FakeVectorDb::default());
    let ctx = bg().child();
    let cancel = ctx.cancel.clone();
    *db.on_replace.lock().unwrap() = Some(Arc::new(move |c: &Context, _: &FileMetadata| {
        cancel.cancel();
        let r = ctx_err(c);
        Box::pin(async move { r })
    }));
    let store = new_vector_store_with_db(FakeEmbeddingProvider::failing(None), db.clone(), 1);
    let err = store.index_file(&ctx, &file_source(), &docs[0]).await.unwrap_err();
    assert!(is_cancelled(&err));
    assert!(db.get_all_file_metadata(&bg()).await.unwrap().is_empty());
    assert!(store.needs_indexing(&bg(), &file_source(), &docs[0]).await.unwrap());

    *db.on_replace.lock().unwrap() = None;
    let fake2 = FakeEmbeddingProvider::failing(None);
    let store2 = new_vector_store_with_db(fake2.clone(), db.clone(), 1);
    store2.initialize(&bg(), &docs, &chunking()).await.unwrap();
    assert_eq!(fake2.calls.load(Ordering::SeqCst), 1);
    assert_eq!(db.get_all_file_metadata(&bg()).await.unwrap().len(), 1);
}

// TestResumeAfterInterruption_SkipsCompletedFiles
#[tokio::test]
async fn resume_after_interruption_skips_completed_files() {
    let dir = tempfile::tempdir().unwrap();
    let docs = write_test_docs(dir.path(), 5);
    let fail_path = docs[2].clone();
    let db = Arc::new(FakeVectorDb::default());
    let failed_once = Arc::new(AtomicBool::new(false));
    *db.on_replace.lock().unwrap() = Some(Arc::new(move |_: &Context, m: &FileMetadata| {
        let fail = m.source_path == fail_path && !failed_once.swap(true, Ordering::SeqCst);
        Box::pin(async move {
            if fail {
                Err(anyhow::anyhow!("simulated transient commit failure"))
            } else {
                Ok(())
            }
        })
    }));
    let f1 = FakeEmbeddingProvider::failing(None);
    new_vector_store_with_db(f1.clone(), db.clone(), 1)
        .initialize(&bg(), &docs, &chunking())
        .await
        .unwrap();
    assert_eq!(f1.calls.load(Ordering::SeqCst), 5);
    assert_eq!(db.get_all_file_metadata(&bg()).await.unwrap().len(), 4);
    let f2 = FakeEmbeddingProvider::failing(None);
    new_vector_store_with_db(f2.clone(), db.clone(), 1)
        .initialize(&bg(), &docs, &chunking())
        .await
        .unwrap();
    assert_eq!(f2.calls.load(Ordering::SeqCst), 1);
    assert_eq!(db.get_all_file_metadata(&bg()).await.unwrap().len(), 5);
}

// TestLoadExistingHashes_SkipsZeroChunkMetadata
#[tokio::test]
async fn load_existing_hashes_skips_zero_chunk_metadata() {
    let dir = tempfile::tempdir().unwrap();
    let path = write_test_docs(dir.path(), 1).remove(0);
    let db = Arc::new(FakeVectorDb::default());
    db.metadata.lock().unwrap().insert(
        path.clone(),
        FileMetadata {
            source_path: path.clone(),
            file_hash: "stale-hash-from-pre-fix-binary".into(),
            ..Default::default()
        },
    );
    let store = new_vector_store_with_db(FakeEmbeddingProvider::failing(None), db, 1);
    store.load_existing_hashes(&bg()).await.unwrap();
    assert!(store.needs_indexing(&bg(), &file_source(), &path).await.unwrap());
}

// TestIndexFile_FileBecomesEmptyCleansUpPreviousVersion
#[tokio::test]
async fn index_file_file_becomes_empty_cleans_up() {
    let dir = tempfile::tempdir().unwrap();
    let path = write_test_docs(dir.path(), 1).remove(0);
    let db = Arc::new(FakeVectorDb::default());
    let store = new_vector_store_with_db(FakeEmbeddingProvider::failing(None), db.clone(), 1);
    store.index_file(&bg(), &file_source(), &path).await.unwrap();
    assert_eq!(db.get_all_file_metadata(&bg()).await.unwrap().len(), 1);
    std::fs::write(&path, "").unwrap();
    store.index_file(&bg(), &file_source(), &path).await.unwrap();
    assert!(db.get_all_file_metadata(&bg()).await.unwrap().is_empty());
    assert!(store.needs_indexing(&bg(), &file_source(), &path).await.unwrap());
}

// TestSharedDB_SecondStoreSkipsFileAlreadyReindexed
#[tokio::test]
async fn shared_db_second_store_skips_file_already_reindexed() {
    let dir = tempfile::tempdir().unwrap();
    let docs = write_test_docs(dir.path(), 1);
    let db = Arc::new(FakeVectorDb::default());
    let (fa, fb) = (FakeEmbeddingProvider::failing(None), FakeEmbeddingProvider::failing(None));
    let a = new_vector_store_with_db(fa.clone(), db.clone(), 1);
    let b = new_vector_store_with_db(fb.clone(), db.clone(), 1);
    a.initialize(&bg(), &docs, &chunking()).await.unwrap();
    b.initialize(&bg(), &docs, &chunking()).await.unwrap();
    assert_eq!(fb.calls.load(Ordering::SeqCst), 0);
    std::fs::write(&docs[0], "changed content").unwrap();
    a.check_and_reindex_changed_files(&bg(), &docs, &chunking()).await.unwrap();
    assert_eq!(fa.calls.load(Ordering::SeqCst), 2);
    b.check_and_reindex_changed_files(&bg(), &docs, &chunking()).await.unwrap();
    assert_eq!(fb.calls.load(Ordering::SeqCst), 0);
}

// TestNeedsIndexing_DBFallbackIgnoresZeroChunkMetadata
#[tokio::test]
async fn needs_indexing_db_fallback_ignores_zero_chunk_metadata() {
    let dir = tempfile::tempdir().unwrap();
    let path = write_test_docs(dir.path(), 1).remove(0);
    let hash = file_source().hash(&path).unwrap();
    let db = Arc::new(FakeVectorDb::default());
    db.metadata.lock().unwrap().insert(
        path.clone(),
        FileMetadata {
            source_path: path.clone(),
            file_hash: hash,
            ..Default::default()
        },
    );
    let store = new_vector_store_with_db(FakeEmbeddingProvider::failing(None), db, 1);
    assert!(store.needs_indexing(&bg(), &file_source(), &path).await.unwrap());
}

// TestInitializeConcurrentFilesRecordsUsageSafely
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn initialize_concurrent_files_records_usage_safely() {
    let dir = tempfile::tempdir().unwrap();
    let docs = write_test_docs(dir.path(), 5);
    let (tx, mut rx) = mpsc::channel(64);
    let mut store = new_vector_store_with_db(FakeEmbeddingProvider::failing(None), Arc::new(FakeVectorDb::default()), 5);
    store.events = Some(tx);
    let store = Arc::new(store);
    let stop = Arc::new(AtomicBool::new(false));
    let poller = {
        let (s, stop) = (store.clone(), stop.clone());
        std::thread::spawn(move || {
            while !stop.load(Ordering::SeqCst) {
                s.get_indexing_usage();
            }
        })
    };
    store.initialize(&bg(), &docs, &chunking()).await.unwrap();
    stop.store(true, Ordering::SeqCst);
    poller.join().unwrap();
    let (tokens, cost) = store.get_indexing_usage();
    assert_eq!(tokens, 5);
    assert_eq!(cost, 0.0);
    let mut last = 0;
    while let Ok(ev) = rx.try_recv() {
        if ev.r#type == EventType::USAGE {
            last = last.max(ev.total_tokens);
        }
    }
    assert_eq!(last, tokens);
}

struct BlockingInputBuilder {
    started: mpsc::Sender<()>,
    release: Arc<Notify>,
    released: Arc<AtomicBool>,
}

#[async_trait]
impl EmbeddingInputBuilder for BlockingInputBuilder {
    async fn build_embedding_input(&self, ctx: &Context, _: &str, ch: &Chunk) -> Result<String> {
        let _ = self.started.send(()).await;
        ctx.cancelled().await;
        while !self.released.load(Ordering::SeqCst) {
            self.release.notified().await;
        }
        Ok(ch.content.clone())
    }
}

// TestBuildEmbeddingInputsCancellationJoinsChildren (synctest)
#[tokio::test(start_paused = true)]
async fn build_embedding_inputs_cancellation_joins_children() {
    let (tx, mut started) = mpsc::channel(2);
    let release = Arc::new(Notify::new());
    let released = Arc::new(AtomicBool::new(false));
    let store = Arc::new(VectorStore::bare(
        Arc::new(FakeVectorDb::default()),
        2,
        Arc::new(BlockingInputBuilder {
            started: tx,
            release: release.clone(),
            released: released.clone(),
        }),
    ));
    let ctx = bg().child();
    let chunks: Vec<Chunk> = ["a", "b", "c", "d"]
        .iter()
        .map(|c| Chunk {
            content: c.to_string(),
            ..Default::default()
        })
        .collect();
    let (s, c2) = (store.clone(), ctx.clone());
    let task = tokio::spawn(async move { s.build_embedding_inputs(&c2, "file", &chunks).await });
    started.recv().await.unwrap();
    started.recv().await.unwrap();
    ctx.cancel.cancel();
    tokio::time::sleep(Duration::from_millis(10)).await;
    assert!(!task.is_finished(), "cancellation must join already-running builders");
    released.store(true, Ordering::SeqCst);
    release.notify_waiters();
    let err = task.await.unwrap().unwrap_err();
    assert!(is_cancelled(&err));
}

// TestVectorStoreInitializeDocuments
#[tokio::test]
async fn vector_store_initialize_documents() {
    let fake = FakeEmbeddingProvider::failing(None);
    let store = new_vector_store_with_db(fake.clone(), Arc::new(MemoryVectorDb::new(2, false)), 1);
    let mut docs = BTreeMap::from([("a.md".to_string(), b"alpha".to_vec()), ("b.md".to_string(), b"beta".to_vec())]);
    store.initialize_documents(&bg(), &docs, &chunking()).await.unwrap();
    assert_eq!(fake.calls.load(Ordering::SeqCst), 2);
    let (results, _) = store.query(&bg(), "alpha", 5, 0.0).await.unwrap();
    assert_eq!(results.len(), 2);
    assert_eq!(fake.calls.load(Ordering::SeqCst), 3, "one embedding for the query");
    docs.insert("b.md".into(), b"beta changed".to_vec());
    store.initialize_documents(&bg(), &docs, &chunking()).await.unwrap();
    assert_eq!(fake.calls.load(Ordering::SeqCst), 4, "only the changed document is re-embedded");
    store.close().unwrap();
}

// ---------------------------------------------------------------------------
// vector_store_db_test.go: every test runs against all four backends.

const DIMS: usize = 3;
const DOC: &str = "/a.txt";

struct Factory {
    name: &'static str,
    semantic: bool,
}

const FACTORIES: [Factory; 4] = [
    Factory { name: "semantic", semantic: true },
    Factory { name: "chunked", semantic: false },
    Factory { name: "memory-semantic", semantic: true },
    Factory { name: "memory-chunked", semantic: false },
];

fn new_db(f: &Factory, dir: &tempfile::TempDir) -> Arc<dyn VectorStoreDb> {
    let path = dir.path().join("test.db").to_string_lossy().into_owned();
    match f.name {
        "semantic" => Arc::new(SqliteVectorDb::semantic(&path, DIMS, "semantic").unwrap()),
        "chunked" => Arc::new(SqliteVectorDb::chunked(&path, DIMS, "chunked").unwrap()),
        _ => Arc::new(MemoryVectorDb::new(DIMS, f.semantic)),
    }
}

fn docs_for(contents: &[&str]) -> Vec<Document> {
    contents
        .iter()
        .enumerate()
        .map(|(i, c)| Document {
            id: DOC.into(),
            source_path: DOC.into(),
            chunk_index: i as i64,
            content: c.to_string(),
            file_hash: "irrelevant".into(),
            created_at: String::new(),
        })
        .collect()
}

fn embeddings_for(n: usize) -> Vec<Vec<f64>> {
    (0..n).map(|i| (0..DIMS).map(|j| (i * DIMS + j) as f64).collect()).collect()
}

fn inputs(p: &str, n: usize) -> Vec<String> {
    vec![p.to_string(); n]
}

fn meta(hash: &str, n: i64) -> FileMetadata {
    FileMetadata {
        source_path: DOC.into(),
        file_hash: hash.into(),
        last_indexed: String::new(),
        chunk_count: n,
    }
}

fn contents(r: &[VectorSearchResultData]) -> Vec<String> {
    let mut v: Vec<String> = r.iter().map(|r| r.document.content.clone()).collect();
    v.sort();
    v
}

#[tokio::test]
async fn replace_file_documents_writes_file_and_chunks() {
    for f in &FACTORIES {
        let dir = tempfile::tempdir().unwrap();
        let db = new_db(f, &dir);
        db.replace_file_documents(&bg(), meta("hash-v1", 2), docs_for(&["chunk one", "chunk two"]), embeddings_for(2), inputs("summary", 2))
            .await
            .unwrap();
        let all = db.get_all_file_metadata(&bg()).await.unwrap();
        assert_eq!((all.len(), all[0].file_hash.as_str(), all[0].chunk_count), (1, "hash-v1", 2), "{}", f.name);
        let r = db.search_similar_vectors(&bg(), &embeddings_for(1)[0], 10).await.unwrap();
        assert_eq!(contents(&r), ["chunk one", "chunk two"], "{}", f.name);
        db.close().unwrap();
    }
}

#[tokio::test]
async fn replace_file_documents_replaces_fewer_chunks() {
    for f in &FACTORIES {
        let dir = tempfile::tempdir().unwrap();
        let db = new_db(f, &dir);
        db.replace_file_documents(&bg(), meta("v1", 3), docs_for(&["one", "two", "three"]), embeddings_for(3), inputs("s", 3))
            .await
            .unwrap();
        db.replace_file_documents(&bg(), meta("v2", 1), docs_for(&["only"]), embeddings_for(1), inputs("s", 1))
            .await
            .unwrap();
        let all = db.get_all_file_metadata(&bg()).await.unwrap();
        assert_eq!((all.len(), all[0].file_hash.as_str(), all[0].chunk_count), (1, "v2", 1), "{}", f.name);
        let r = db.search_similar_vectors(&bg(), &embeddings_for(1)[0], 10).await.unwrap();
        assert_eq!(contents(&r), ["only"], "{}", f.name);
        db.close().unwrap();
    }
}

#[tokio::test]
async fn replace_file_documents_rolls_back_on_bad_chunk() {
    for f in &FACTORIES {
        let dir = tempfile::tempdir().unwrap();
        let db = new_db(f, &dir);
        db.replace_file_documents(&bg(), meta("v1", 2), docs_for(&["one", "two"]), embeddings_for(2), inputs("s", 2))
            .await
            .unwrap();
        let mut bad = embeddings_for(2);
        bad[1] = vec![1.0, 2.0];
        assert!(db
            .replace_file_documents(&bg(), meta("v2", 2), docs_for(&["new one", "new two"]), bad, inputs("s", 2))
            .await
            .is_err());
        let all = db.get_all_file_metadata(&bg()).await.unwrap();
        assert_eq!((all.len(), all[0].file_hash.as_str(), all[0].chunk_count), (1, "v1", 2), "{}", f.name);
        let r = db.search_similar_vectors(&bg(), &embeddings_for(1)[0], 10).await.unwrap();
        assert_eq!(contents(&r), ["one", "two"], "{}", f.name);
        db.close().unwrap();
    }
}

#[tokio::test]
async fn delete_documents_by_path_cascades_chunks() {
    for f in &FACTORIES {
        let dir = tempfile::tempdir().unwrap();
        let db = new_db(f, &dir);
        db.replace_file_documents(&bg(), meta("v1", 2), docs_for(&["one", "two"]), embeddings_for(2), inputs("s", 2))
            .await
            .unwrap();
        db.delete_documents_by_path(&bg(), DOC).await.unwrap();
        assert!(db.get_all_file_metadata(&bg()).await.unwrap().is_empty(), "{}", f.name);
        assert!(db.search_similar_vectors(&bg(), &embeddings_for(1)[0], 10).await.unwrap().is_empty(), "{}", f.name);
        db.close().unwrap();
    }
}

#[tokio::test]
async fn embedding_input_round_trips_only_for_semantic() {
    for f in &FACTORIES {
        let dir = tempfile::tempdir().unwrap();
        let db = new_db(f, &dir);
        db.replace_file_documents(&bg(), meta("v1", 1), docs_for(&["raw chunk content"]), embeddings_for(1), vec!["LLM-generated summary".into()])
            .await
            .unwrap();
        let r = db.search_similar_vectors(&bg(), &embeddings_for(1)[0], 10).await.unwrap();
        assert_eq!(r[0].document.content, "raw chunk content");
        let want = if f.semantic { "LLM-generated summary" } else { "" };
        assert_eq!(r[0].embedding_input, want, "{}", f.name);
        db.close().unwrap();
    }
}

#[tokio::test]
async fn replace_file_documents_rejects_empty_docs() {
    for f in &FACTORIES {
        let dir = tempfile::tempdir().unwrap();
        let db = new_db(f, &dir);
        assert!(db.replace_file_documents(&bg(), meta("v1", 0), vec![], vec![], vec![]).await.is_err());
        assert!(db.get_all_file_metadata(&bg()).await.unwrap().is_empty(), "{}", f.name);
        db.close().unwrap();
    }
}

#[tokio::test]
async fn get_file_metadata_reports_chunk_count_or_none() {
    for f in &FACTORIES {
        let dir = tempfile::tempdir().unwrap();
        let db = new_db(f, &dir);
        assert!(db.get_file_metadata(&bg(), DOC).await.unwrap().is_none());
        db.replace_file_documents(&bg(), meta("v1", 3), docs_for(&["one", "two", "three"]), embeddings_for(3), inputs("s", 3))
            .await
            .unwrap();
        let m = db.get_file_metadata(&bg(), DOC).await.unwrap().unwrap();
        assert_eq!((m.source_path.as_str(), m.file_hash.as_str(), m.chunk_count), (DOC, "v1", 3), "{}", f.name);
        assert!(!m.last_indexed.is_empty());
        db.delete_documents_by_path(&bg(), DOC).await.unwrap();
        assert!(db.get_file_metadata(&bg(), DOC).await.unwrap().is_none());
        db.close().unwrap();
    }
}

#[tokio::test]
async fn search_similar_vectors_ranks_across_files_and_limits() {
    for f in &FACTORIES {
        let dir = tempfile::tempdir().unwrap();
        let db = new_db(f, &dir);
        for (path, emb) in [("/x.txt", [1.0, 0.0, 0.0]), ("/y.txt", [0.0, 1.0, 0.0]), ("/z.txt", [1.0, 1.0, 0.0])] {
            let d = Document {
                id: path.into(),
                source_path: path.into(),
                content: path.into(),
                file_hash: "h".into(),
                ..Default::default()
            };
            let m = FileMetadata {
                source_path: path.into(),
                file_hash: "h".into(),
                last_indexed: String::new(),
                chunk_count: 1,
            };
            db.replace_file_documents(&bg(), m, vec![d], vec![emb.to_vec()], vec!["s".into()]).await.unwrap();
        }
        let r = db.search_similar_vectors(&bg(), &[1.0, 0.0, 0.0], 2).await.unwrap();
        assert_eq!(r.len(), 2, "{}", f.name);
        assert_eq!(r[0].document.source_path, "/x.txt");
        assert_eq!(r[0].document.id, "/x.txt_0");
        assert!((r[0].similarity - 1.0).abs() < 1e-9);
        assert_eq!(r[1].document.source_path, "/z.txt");
        assert_eq!(r[1].document.file_hash, "h");
        assert!(!r[1].document.created_at.is_empty());
        db.close().unwrap();
    }
}

#[tokio::test]
async fn cleanup_orphaned_documents() {
    for f in &FACTORIES {
        let dir = tempfile::tempdir().unwrap();
        let db = new_db(f, &dir);
        let store = VectorStore::bare(db.clone(), 1, Arc::new(DefaultEmbeddingInputBuilder));
        store.file_hashes.lock().unwrap().insert(DOC.into(), "hash".into());
        db.replace_file_documents(&bg(), meta("hash", 0), docs_for(&["old"]), embeddings_for(1), inputs("s", 1))
            .await
            .unwrap();
        store.cleanup_orphaned_documents(&bg(), &HashSet::from([DOC.to_string()])).await.unwrap();
        assert!(store.file_hashes.lock().unwrap().contains_key(DOC));
        store.cleanup_orphaned_documents(&bg(), &HashSet::new()).await.unwrap();
        assert!(store.file_hashes.lock().unwrap().is_empty());
        assert!(db.get_all_file_metadata(&bg()).await.unwrap().is_empty(), "{}", f.name);
        assert!(db.search_similar_vectors(&bg(), &embeddings_for(1)[0], 1).await.unwrap().is_empty());
        db.close().unwrap();
    }
}

// TestSQLiteVectorDBReopen
#[tokio::test]
async fn sqlite_vector_db_reopen() {
    for (name, semantic, upgrade, want) in [
        ("chunked", false, false, ""),
        ("semantic", true, false, "summary"),
        ("legacy semantic", false, true, ""),
    ] {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("index.db").to_string_lossy().into_owned();
        let db = SqliteVectorDb::open(&file, DIMS, "test", semantic).unwrap();
        db.replace_file_documents(&bg(), meta("v1", 1), docs_for(&["text"]), embeddings_for(1), vec!["summary".into()])
            .await
            .unwrap();
        db.close().unwrap();
        let sem = semantic || upgrade;
        let re = SqliteVectorDb::open(&file, DIMS, "test", sem).unwrap();
        let r = re.search_similar_vectors(&bg(), &embeddings_for(1)[0], 1).await.unwrap();
        assert_eq!(r.len(), 1, "{name}");
        assert_eq!(r[0].document.content, "text");
        assert_eq!(r[0].embedding_input, want, "{name}");
        assert_eq!(re.has_embedding_input().unwrap(), sem, "{name}");
        re.close().unwrap();
    }
}

// TestSQLiteVectorDBConcurrentUpgrade
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn sqlite_vector_db_concurrent_upgrade() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("index.db").to_string_lossy().into_owned();
    let open_legacy = || {
        let db = Arc::new(SqliteVectorDb::open(&file, DIMS, "test", false).unwrap());
        assert!(!db.has_embedding_input().unwrap());
        db
    };
    let (a, b) = (open_legacy(), open_legacy());
    a.replace_file_documents(&bg(), meta("v1", 1), docs_for(&["old"]), embeddings_for(1), vec![String::new()])
        .await
        .unwrap();
    let ha = {
        let a = a.clone();
        tokio::task::spawn_blocking(move || a.add_embedding_input())
    };
    let hb = {
        let b = b.clone();
        tokio::task::spawn_blocking(move || b.add_embedding_input())
    };
    ha.await.unwrap().unwrap();
    hb.await.unwrap().unwrap();
    for db in [&a, &b] {
        assert_eq!(db.query_i64("SELECT COUNT(*) FROM pragma_table_info(?) WHERE name = 'embedding_input'"), 1);
    }
    a.close().unwrap();
    b.close().unwrap();
    let re = SqliteVectorDb::semantic(&file, DIMS, "test").unwrap();
    let r = re.search_similar_vectors(&bg(), &embeddings_for(1)[0], 1).await.unwrap();
    assert_eq!(r[0].document.content, "old");
    re.close().unwrap();
}

#[tokio::test]
async fn memory_vector_db_reports_cancelled_context() {
    let db = MemoryVectorDb::new(DIMS, false);
    let ctx = bg().child();
    ctx.cancel.cancel();
    let _ = Mutex::new(());
    assert!(is_cancelled(&db.get_all_file_metadata(&ctx).await.unwrap_err()));
}
