//! Ports of `bm25_database_test.go`, `bm25_concurrency_test.go` and the
//! BM25 half of `source_test.go`, plus formula checks.

use std::sync::Arc;

use super::super::{MemoryBm25Db, SqliteBm25Db};
use super::*;

fn bg() -> Context {
    Context::background()
}

fn bm25_doc(id: &str, path: &str, idx: i64, content: &str, hash: &str) -> Document {
    Document {
        id: id.into(),
        source_path: path.into(),
        chunk_index: idx,
        content: content.into(),
        file_hash: hash.into(),
        created_at: String::new(),
    }
}

fn meta(path: &str, hash: &str, n: i64) -> FileMetadata {
    FileMetadata {
        source_path: path.into(),
        file_hash: hash.into(),
        last_indexed: String::new(),
        chunk_count: n,
    }
}

// TestBM25Database (bm25 + memory factories, 4 subtests each)
#[tokio::test]
async fn bm25_database() {
    for name in ["bm25", "memory"] {
        let dir = tempfile::tempdir().unwrap();
        let db: Arc<dyn Bm25Database> = if name == "bm25" {
            Arc::new(SqliteBm25Db::open(&dir.path().join("test.db").to_string_lossy(), "bm25").unwrap())
        } else {
            Arc::new(MemoryBm25Db::new())
        };
        let ctx = bg();
        // empty
        assert!(db.get_all_documents(&ctx).await.unwrap().is_empty(), "{name}");
        assert!(db.get_all_file_metadata(&ctx).await.unwrap().is_empty());
        assert!(db.get_file_metadata(&ctx, "/missing.txt").await.unwrap().is_none());
        // documents keep insertion order and upsert by chunk
        db.add_document(&ctx, bm25_doc("a0", "/a.txt", 0, "alpha", "h1")).await.unwrap();
        db.add_document(&ctx, bm25_doc("b0", "/b.txt", 0, "bravo", "h1")).await.unwrap();
        db.add_document(&ctx, bm25_doc("a1", "/a.txt", 1, "alpha two", "h1")).await.unwrap();
        db.add_document(&ctx, bm25_doc("a0-new", "/a.txt", 0, "alpha updated", "h2")).await.unwrap();
        let docs = db.get_all_documents(&ctx).await.unwrap();
        let ids: Vec<_> = docs.iter().map(|d| d.id.as_str()).collect();
        assert_eq!(ids, ["a0", "b0", "a1"], "{name}: upsert keeps the original ID");
        assert_eq!(docs[0].content, "alpha updated");
        assert_eq!(docs[0].file_hash, "h2");
        assert!(!docs[0].created_at.is_empty());
        // metadata upserts and lists sorted
        db.set_file_metadata(&ctx, meta("/b.txt", "h1", 1)).await.unwrap();
        db.set_file_metadata(&ctx, meta("/a.txt", "h1", 1)).await.unwrap();
        db.set_file_metadata(&ctx, meta("/a.txt", "h2", 2)).await.unwrap();
        let m = db.get_file_metadata(&ctx, "/a.txt").await.unwrap().unwrap();
        assert_eq!((m.file_hash.as_str(), m.chunk_count), ("h2", 2));
        assert!(!m.last_indexed.is_empty());
        let mut all: Vec<_> = db
            .get_all_file_metadata(&ctx)
            .await
            .unwrap()
            .into_iter()
            .map(|m| m.source_path)
            .collect();
        all.sort();
        assert_eq!(all, ["/a.txt", "/b.txt"]);
        // delete by path leaves other files intact
        db.delete_documents_by_path(&ctx, "/a.txt").await.unwrap();
        db.delete_file_metadata(&ctx, "/a.txt").await.unwrap();
        let docs = db.get_all_documents(&ctx).await.unwrap();
        assert_eq!(docs.len(), 1);
        assert_eq!(docs[0].source_path, "/b.txt");
        assert!(db.get_file_metadata(&ctx, "/a.txt").await.unwrap().is_none());
        let all = db.get_all_file_metadata(&ctx).await.unwrap();
        assert_eq!(all.len(), 1);
        assert_eq!(all[0].source_path, "/b.txt");
        db.close().unwrap();
    }
}

fn strategy(db: Arc<dyn Bm25Database>, events: Option<EventSender>) -> Bm25Strategy {
    Bm25Strategy::new(
        "bm25",
        db,
        events,
        1.5,
        0.75,
        ChunkingConfig {
            size: 1024,
            ..Default::default()
        },
        None,
    )
}

// TestBM25QueriesDuringStatisticsUpdates
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn bm25_queries_during_statistics_updates() {
    let db = Arc::new(MemoryBm25Db::new());
    let s = Arc::new(strategy(db.clone(), None));
    db.add_document(&bg(), bm25_doc("a", "a.txt", 0, "searchable document content", "")).await.unwrap();
    s.calculate_avg_doc_length(&bg()).await.unwrap();
    let mut hs = Vec::new();
    for _ in 0..4 {
        let s = s.clone();
        hs.push(tokio::spawn(async move {
            for _ in 0..100 {
                s.query(&bg(), "searchable", 5, 0.0).await.unwrap();
            }
        }));
    }
    let s2 = s.clone();
    hs.push(tokio::spawn(async move {
        for _ in 0..100 {
            s2.calculate_avg_doc_length(&bg()).await.unwrap();
        }
    }));
    for h in hs {
        h.await.unwrap();
    }
}

// TestBM25InitializeDocuments
#[tokio::test]
async fn bm25_initialize_documents() {
    let (tx, mut rx) = tokio::sync::mpsc::channel(16);
    let db = Arc::new(MemoryBm25Db::new());
    let s = strategy(db.clone(), Some(tx));
    let mut docs = BTreeMap::from([
        ("cats.md".to_string(), b"cats purr and cats sleep".to_vec()),
        ("dogs.md".to_string(), b"dogs bark".to_vec()),
        ("empty.md".to_string(), Vec::new()),
    ]);
    let c = ChunkingConfig {
        size: 1024,
        ..Default::default()
    };
    s.initialize_documents(&bg(), &docs, &c).await.unwrap();
    let (results, _) = s.query(&bg(), "cats", 5, 0.01).await.unwrap();
    assert_eq!(results.len(), 1);
    assert_eq!(results[0].document.source_path, "cats.md");
    assert!(*s.avg_doc_length.read().unwrap() > 0.0);
    let mut seen = Vec::new();
    while let Ok(e) = rx.try_recv() {
        seen.push(e.r#type);
    }
    assert_eq!(
        seen,
        [
            EventType::INDEXING_STARTED,
            EventType::INDEXING_PROGRESS,
            EventType::INDEXING_PROGRESS,
            EventType::INDEXING_PROGRESS,
            EventType::INDEXING_COMPLETE
        ]
    );
    s.initialize_documents(&bg(), &docs, &c).await.unwrap();
    assert!(rx.try_recv().is_err(), "a second pass finds nothing to do");
    docs.remove("dogs.md");
    s.initialize_documents(&bg(), &docs, &c).await.unwrap();
    let remaining: Vec<_> = db
        .get_all_file_metadata(&bg())
        .await
        .unwrap()
        .into_iter()
        .map(|m| m.source_path)
        .collect();
    assert_eq!(remaining, ["cats.md", "empty.md"]);
    s.close().unwrap();
}

#[test]
fn tokenize_matches_go() {
    let s = strategy(Arc::new(MemoryBm25Db::new()), None);
    assert_eq!(
        s.tokenize("The (quick) brown-fox, IS at: the 'top'! of\tthe\nhill."),
        ["quick", "brown-fox", "top", "hill"]
    );
    assert!(s.tokenize("a an is").is_empty());
}

#[tokio::test]
async fn bm25_score_formula() {
    let db = Arc::new(MemoryBm25Db::new());
    let s = strategy(db.clone(), None);
    for (i, c) in ["apple banana", "apple cherry cherry", "durian"].iter().enumerate() {
        db.add_document(&bg(), bm25_doc(&i.to_string(), &format!("{i}.txt"), 0, c, "")).await.unwrap();
    }
    s.calculate_avg_doc_length(&bg()).await.unwrap();
    let (r, _) = s.query(&bg(), "cherry", 10, 0.0).await.unwrap();
    // N=3, df=1, tf=2, len=3, avg=5/3, k1=1.5, b=0.75.
    let idf = ((3.0 - 1.0 + 0.5) / (1.0 + 0.5) + 1.0f64).ln();
    let want = idf * (2.0 * 2.5) / (2.0 + 1.5 * (1.0 - 0.75 + 0.75 * (3.0 / (5.0 / 3.0))));
    assert_eq!(r[0].document.source_path, "1.txt");
    assert_eq!(r[0].similarity, want.min(1.0));
    assert!(r[1..].iter().all(|x| x.similarity == 0.0));
    assert_eq!(
        s.query(&bg(), "the a", 1, 0.0).await.unwrap_err().to_string(),
        "query contains no valid terms"
    );
}

#[tokio::test]
async fn bm25_initialize_from_files_and_reindex() {
    let dir = tempfile::tempdir().unwrap();
    let p = dir.path().join("doc.txt");
    std::fs::write(&p, "original searchable content").unwrap();
    let db = Arc::new(MemoryBm25Db::new());
    let s = strategy(db.clone(), None);
    let docs = vec![dir.path().to_string_lossy().into_owned()];
    s.initialize(&bg(), &docs, &ChunkingConfig::default()).await.unwrap();
    let (r, _) = s.query(&bg(), "searchable", 5, 0.0).await.unwrap();
    assert_eq!(r.len(), 1);
    std::fs::write(&p, "updated words entirely").unwrap();
    s.check_and_reindex_changed_files(&bg(), &docs, &ChunkingConfig::default()).await.unwrap();
    let (r, _) = s.query(&bg(), "updated", 5, 0.01).await.unwrap();
    assert_eq!(r[0].document.content, "updated words entirely");
    std::fs::remove_file(&p).unwrap();
    s.check_and_reindex_changed_files(&bg(), &docs, &ChunkingConfig::default()).await.unwrap();
    assert!(db.get_all_documents(&bg()).await.unwrap().is_empty(), "deleted files are cleaned up");
}

#[test]
fn sanitize_table_name_cases() {
    use super::super::bm25_database::sanitize_table_name;
    assert_eq!(sanitize_table_name("chunked-embeddings"), "chunked_embeddings");
    assert_eq!(sanitize_table_name("a b;c"), "abc");
    assert_eq!(sanitize_table_name("!!"), "default");
}
