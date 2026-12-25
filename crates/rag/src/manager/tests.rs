//! Ports of `manager_test.go`, `manager_rerank_test.go`,
//! `manager_watch_test.go` and `documents_test.go`.

use std::sync::atomic::{AtomicBool, AtomicI32, AtomicI64};
use std::time::Duration;

use async_trait::async_trait;
use ruagent_config::latest::RAGConfig;
use ruagent_core::chat::{Message, MessageDelta, MessageStreamChoice, MessageStreamResponse};
use ruagent_core::provider::{EmbeddingProvider, EmbeddingResult, MessageStream, ModelId, Provider, RerankingProvider};
use ruagent_core::tools::Tool;
use ruagent_model::config::environment::MapEnvProvider;
use tokio::sync::Notify;

use super::*;
use crate::builder::{new_manager, ManagersBuildConfig};
use crate::database::Document;
use crate::documents::{new_document_strategy, select_documents, DocumentStrategy};
use crate::errors::{is_cancelled, wrap};
use crate::seams::{MemoryModelStore, ProviderSource, Providers, RuntimeConfig};
use crate::strategy::{ChunkingConfig, Config as StrategyConfig, DocumentIndexer};

fn bg() -> Context {
    Context::background()
}

// ---------------------------------------------------------------------------
// manager_test.go

#[test]
fn get_absolute_paths_with_base_path() {
    let base = tempfile::tempdir().unwrap();
    let b = base.path().to_string_lossy().into_owned();
    let abs = tempfile::tempdir().unwrap().path().join("absolute").join("file.go").to_string_lossy().into_owned();
    let got = get_absolute_paths(&b, &["relative/file.go".into(), abs.clone()]);
    assert_eq!(got, vec![base.path().join("relative").join("file.go").to_string_lossy().into_owned(), abs]);
}

#[test]
fn get_absolute_paths_empty_base_path() {
    let cwd = std::env::current_dir().unwrap();
    let abs = tempfile::tempdir().unwrap().path().join("absolute").join("file.go").to_string_lossy().into_owned();
    let got = get_absolute_paths("", &["relative/file.go".into(), abs.clone()]);
    assert_eq!(got[0], cwd.join("relative").join("file.go").to_string_lossy());
    assert_eq!(got[1], abs);
}

#[test]
fn get_absolute_paths_nil_input() {
    assert!(get_absolute_paths("/x", &[]).is_empty());
}

#[derive(Default)]
struct MockStrategy {
    usage: Usage,
}

#[async_trait]
impl Strategy for MockStrategy {
    async fn initialize(&self, _: &Context, _: &[String], _: &ChunkingConfig) -> Result<()> {
        Ok(())
    }
    async fn query(&self, _: &Context, _: &str, _: usize, _: f64) -> Result<(Vec<SearchResult>, Usage)> {
        Ok((Vec::new(), self.usage.clone()))
    }
    async fn check_and_reindex_changed_files(&self, _: &Context, _: &[String], _: &ChunkingConfig) -> Result<()> {
        Ok(())
    }
    async fn watch_files(&self, _: &Context, _: &[String], _: &ChunkingConfig) -> Result<()> {
        Ok(())
    }
    fn close(&self) -> Result<()> {
        Ok(())
    }
}

fn sc(name: &str, s: Arc<dyn Strategy>) -> StrategyConfig {
    StrategyConfig {
        name: name.into(),
        strategy: s,
        docs: Vec::new(),
        limit: 5,
        threshold: 0.0,
        chunking: ChunkingConfig::default(),
    }
}

fn manager(configs: Vec<StrategyConfig>) -> Manager {
    Manager::new(
        "test",
        Config {
            strategy_configs: configs,
            ..Default::default()
        },
        None,
    )
    .unwrap()
}

// TestManager_Query_UsageAggregation
#[tokio::test]
async fn query_usage_aggregation() {
    let u = |t, c, m: &str| Usage {
        total_tokens: t,
        cost: c,
        model_id: m.into(),
    };
    let mut cfg = Config {
        strategy_configs: vec![
            sc("stratA", Arc::new(MockStrategy { usage: u(10, 0.1, "model-a") })),
            sc("stratB", Arc::new(MockStrategy { usage: u(20, 0.2, "model-b") })),
        ],
        ..Default::default()
    };
    cfg.results.limit = 10;
    let m = Manager::new("test-rag", cfg, None).unwrap();
    let (_, usage) = m.query(&bg(), "test query").await.unwrap();
    assert_eq!(usage.total_tokens, 30);
    assert!((usage.cost - 0.3).abs() < 1e-4);
    assert!(usage.model_id.contains("model-a") && usage.model_id.contains("model-b"));
}

/// Ignores ctx and blocks Initialize/Query until released.
struct BlockingStrategy {
    started: Arc<Notify>,
    release: Arc<Notify>,
}

impl BlockingStrategy {
    async fn block(&self) {
        self.started.notify_one();
        self.release.notified().await;
    }
}

#[async_trait]
impl Strategy for BlockingStrategy {
    async fn initialize(&self, _: &Context, _: &[String], _: &ChunkingConfig) -> Result<()> {
        self.block().await;
        Ok(())
    }
    async fn query(&self, _: &Context, _: &str, _: usize, _: f64) -> Result<(Vec<SearchResult>, Usage)> {
        self.block().await;
        Ok((Vec::new(), Usage::default()))
    }
    async fn check_and_reindex_changed_files(&self, _: &Context, _: &[String], _: &ChunkingConfig) -> Result<()> {
        Ok(())
    }
    async fn watch_files(&self, _: &Context, _: &[String], _: &ChunkingConfig) -> Result<()> {
        Ok(())
    }
    fn close(&self) -> Result<()> {
        Ok(())
    }
}

fn blocking() -> (Arc<BlockingStrategy>, Arc<Notify>) {
    let s = Arc::new(BlockingStrategy {
        started: Arc::new(Notify::new()),
        release: Arc::new(Notify::new()),
    });
    let started = s.started.clone();
    (s, started)
}

// TestInitializeReturnsOnContextCancellationWithBlockedStrategy
#[tokio::test(start_paused = true)]
async fn initialize_returns_on_cancellation_with_blocked_strategy() {
    let (b, started) = blocking();
    let m = Arc::new(manager(vec![sc("blocked", b.clone())]));
    let ctx = bg().child();
    let (m2, c2) = (m.clone(), ctx.clone());
    let task = tokio::spawn(async move { m2.initialize(&c2).await });
    started.notified().await;
    ctx.cancel.cancel();
    let r = tokio::time::timeout(Duration::from_secs(2), task).await.expect("returns").unwrap();
    assert!(is_cancelled(&r.unwrap_err()));
    b.release.notify_one();
}

// TestQueryReturnsOnContextCancellationWithBlockedStrategy
#[tokio::test(start_paused = true)]
async fn query_returns_on_cancellation_with_blocked_strategy() {
    let (a, sa) = blocking();
    let (b, sb) = blocking();
    let m = Arc::new(manager(vec![sc("first", a.clone()), sc("second", b.clone())]));
    let ctx = bg().child();
    let (m2, c2) = (m.clone(), ctx.clone());
    let task = tokio::spawn(async move { m2.query(&c2, "some query").await });
    sa.notified().await;
    sb.notified().await;
    ctx.cancel.cancel();
    let r = tokio::time::timeout(Duration::from_secs(2), task).await.expect("returns").unwrap();
    assert!(is_cancelled(&r.unwrap_err()));
    a.release.notify_one();
    b.release.notify_one();
}

// ---------------------------------------------------------------------------
// manager_rerank_test.go

struct FailingReranker {
    calls: AtomicI64,
    err: Box<dyn Fn() -> anyhow::Error + Send + Sync>,
}

#[async_trait]
impl Reranker for FailingReranker {
    async fn rerank(&self, _: &Context, _: &str, _: Vec<SearchResult>) -> Result<Vec<SearchResult>> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        Err((self.err)())
    }
}

struct StaticStrategy {
    results: Vec<SearchResult>,
}

#[async_trait]
impl Strategy for StaticStrategy {
    async fn initialize(&self, _: &Context, _: &[String], _: &ChunkingConfig) -> Result<()> {
        Ok(())
    }
    async fn query(&self, _: &Context, _: &str, _: usize, _: f64) -> Result<(Vec<SearchResult>, Usage)> {
        Ok((self.results.clone(), Usage::default()))
    }
    async fn check_and_reindex_changed_files(&self, _: &Context, _: &[String], _: &ChunkingConfig) -> Result<()> {
        Ok(())
    }
    async fn watch_files(&self, _: &Context, _: &[String], _: &ChunkingConfig) -> Result<()> {
        Ok(())
    }
    fn close(&self) -> Result<()> {
        Ok(())
    }
}

fn rerank_manager(err: Box<dyn Fn() -> anyhow::Error + Send + Sync>) -> (Manager, Arc<FailingReranker>) {
    let results = vec![
        SearchResult {
            document: Document {
                id: "1".into(),
                content: "doc one".into(),
                ..Default::default()
            },
            similarity: 0.9,
        },
        SearchResult {
            document: Document {
                id: "2".into(),
                content: "doc two".into(),
                ..Default::default()
            },
            similarity: 0.8,
        },
    ];
    let r = Arc::new(FailingReranker {
        calls: AtomicI64::new(0),
        err,
    });
    let mut cfg = Config {
        strategy_configs: vec![sc("static", Arc::new(StaticStrategy { results }))],
        ..Default::default()
    };
    cfg.results.reranking_config = Some(RerankingConfig {
        reranker: r.clone(),
        top_k: 0,
        threshold: 0.0,
    });
    (Manager::new("test", cfg, None).unwrap(), r)
}

fn status(code: u16, msg: &'static str) -> Box<dyn Fn() -> anyhow::Error + Send + Sync> {
    Box::new(move || {
        ruagent_core::Error::Status {
            status: code,
            retry_after: None,
            message: format!("HTTP {code}: {msg}"),
        }
        .into()
    })
}

// TestQueryDisablesRerankerAfterNonRetryableError
#[tokio::test]
async fn query_disables_reranker_after_non_retryable_error() {
    let (m, r) = rerank_manager(status(404, "not_found_error: model: claude-sonnet-4-7"));
    for _ in 0..3 {
        let (res, _) = m.query(&bg(), "some query").await.unwrap();
        assert_eq!(res.len(), 2);
    }
    assert_eq!(r.calls.load(Ordering::SeqCst), 1);
}

// TestQueryKeepsRerankerOnTransientError
#[tokio::test]
async fn query_keeps_reranker_on_transient_error() {
    let (m, r) = rerank_manager(status(500, "server error"));
    for _ in 0..3 {
        assert_eq!(m.query(&bg(), "some query").await.unwrap().0.len(), 2);
    }
    assert_eq!(r.calls.load(Ordering::SeqCst), 3);
}

// TestQueryKeepsRerankerOnContextCancellation
#[tokio::test]
async fn query_keeps_reranker_on_context_cancellation() {
    let (m, r) = rerank_manager(Box::new(|| wrap(ruagent_core::Error::Cancelled.into(), "rerank")));
    assert_eq!(m.query(&bg(), "some query").await.unwrap().0.len(), 2);
    assert_eq!(r.calls.load(Ordering::SeqCst), 1);
    assert!(!m.rerank_disabled.load(Ordering::SeqCst));
}

// ---------------------------------------------------------------------------
// manager_watch_test.go

type WatchFn = Box<dyn Fn(Context, Vec<String>, ChunkingConfig) -> futures::future::BoxFuture<'static, Result<()>> + Send + Sync>;

struct WatchStrategy {
    watch: WatchFn,
}

#[async_trait]
impl Strategy for WatchStrategy {
    async fn initialize(&self, _: &Context, _: &[String], _: &ChunkingConfig) -> Result<()> {
        Ok(())
    }
    async fn query(&self, _: &Context, _: &str, _: usize, _: f64) -> Result<(Vec<SearchResult>, Usage)> {
        Ok((Vec::new(), Usage::default()))
    }
    async fn check_and_reindex_changed_files(&self, _: &Context, _: &[String], _: &ChunkingConfig) -> Result<()> {
        Ok(())
    }
    async fn watch_files(&self, ctx: &Context, p: &[String], c: &ChunkingConfig) -> Result<()> {
        (self.watch)(ctx.clone(), p.to_vec(), *c).await
    }
    fn close(&self) -> Result<()> {
        Ok(())
    }
}

// TestWatchFilesRunsStrategiesTogetherAndJoins
#[tokio::test(start_paused = true)]
async fn watch_files_runs_strategies_together_and_joins() {
    let (stx, mut started) = mpsc::channel::<String>(2);
    let release = Arc::new(Notify::new());
    let finished = Arc::new(AtomicI32::new(0));
    let mut configs = Vec::new();
    for name in ["a", "b"] {
        let (stx, release, finished) = (stx.clone(), release.clone(), finished.clone());
        let n = name.to_string();
        let mut c = sc(
            name,
            Arc::new(WatchStrategy {
                watch: Box::new(move |ctx, paths, chunking| {
                    let (stx, release, finished, n) = (stx.clone(), release.clone(), finished.clone(), n.clone());
                    Box::pin(async move {
                        assert_eq!(paths, std::slice::from_ref(&n));
                        assert_eq!(chunking.size, 42);
                        stx.send(n).await.unwrap();
                        ctx.cancelled().await;
                        release.notified().await;
                        finished.fetch_add(1, Ordering::SeqCst);
                        ctx_err(&ctx)
                    })
                }),
            }),
        );
        c.docs = vec![name.into()];
        c.chunking.size = 42;
        configs.push(c);
    }
    let m = Arc::new(manager(configs));
    let ctx = bg().child();
    let (m2, c2) = (m.clone(), ctx.clone());
    let task = tokio::spawn(async move { m2.watch_files(&c2).await });
    let mut got = vec![started.recv().await.unwrap(), started.recv().await.unwrap()];
    got.sort();
    assert_eq!(got, ["a", "b"]);
    ctx.cancel.cancel();
    tokio::time::sleep(Duration::from_millis(1)).await;
    assert!(!task.is_finished(), "must join both strategies");
    release.notify_one();
    release.notify_one();
    let r = task.await.unwrap();
    assert!(is_cancelled(&r.unwrap_err()));
    assert_eq!(finished.load(Ordering::SeqCst), 2);
}

// TestWatchFilesFailureCancelsAndJoinsPeer
#[tokio::test(start_paused = true)]
async fn watch_files_failure_cancels_and_joins_peer() {
    let started = Arc::new(Notify::new());
    let release = Arc::new(Notify::new());
    let s1 = started.clone();
    let (s2, r2) = (started.clone(), release.clone());
    let m = Arc::new(manager(vec![
        sc(
            "failed",
            Arc::new(WatchStrategy {
                watch: Box::new(move |_, _, _| {
                    let s1 = s1.clone();
                    Box::pin(async move {
                        s1.notified().await;
                        Err(anyhow!("watch failed"))
                    })
                }),
            }),
        ),
        sc(
            "peer",
            Arc::new(WatchStrategy {
                watch: Box::new(move |ctx, _, _| {
                    let (s2, r2) = (s2.clone(), r2.clone());
                    Box::pin(async move {
                        s2.notify_one();
                        ctx.cancelled().await;
                        r2.notified().await;
                        ctx_err(&ctx)
                    })
                }),
            }),
        ),
    ]));
    let m2 = m.clone();
    let task = tokio::spawn(async move { m2.watch_files(&bg()).await });
    tokio::time::sleep(Duration::from_millis(1)).await;
    assert!(!task.is_finished());
    release.notify_one();
    let err = task.await.unwrap().unwrap_err();
    assert_eq!(err.to_string(), "strategy failed failed: watch failed");
}

// TestWatchFilesNoOpDoesNotCancelActivePeer
#[tokio::test(start_paused = true)]
async fn watch_files_noop_does_not_cancel_active_peer() {
    let (tx, mut started) = mpsc::channel::<Context>(1);
    let m = Arc::new(manager(vec![
        sc("noop", Arc::new(MockStrategy::default())),
        sc(
            "active",
            Arc::new(WatchStrategy {
                watch: Box::new(move |ctx, _, _| {
                    let tx = tx.clone();
                    Box::pin(async move {
                        tx.send(ctx.clone()).await.unwrap();
                        ctx.cancelled().await;
                        ctx_err(&ctx)
                    })
                }),
            }),
        ),
    ]));
    let ctx = bg().child();
    let (m2, c2) = (m.clone(), ctx.clone());
    let task = tokio::spawn(async move { m2.watch_files(&c2).await });
    let running = started.recv().await.unwrap();
    tokio::time::sleep(Duration::from_millis(1)).await;
    assert!(!running.is_cancelled());
    assert!(!task.is_finished());
    ctx.cancel.cancel();
    assert!(is_cancelled(&task.await.unwrap().unwrap_err()));
}

// ---------------------------------------------------------------------------
// documents_test.go

/// Offline model: embeddings count "cat"/"dog", chat echoes the prompt,
/// rerank scores by occurrences of the query's first word.
#[derive(Default)]
struct KeywordModel {
    embeddings: AtomicI64,
}

#[async_trait]
impl Provider for KeywordModel {
    fn id(&self) -> ModelId {
        ModelId::new("mock", "keyword")
    }
    fn as_embedding(&self) -> Option<&dyn EmbeddingProvider> {
        Some(self)
    }
    fn as_reranking(&self) -> Option<&dyn RerankingProvider> {
        Some(self)
    }
    async fn create_chat_completion_stream(&self, _: &Context, messages: &[Message], _: &[Tool]) -> ruagent_core::Result<MessageStream> {
        let content = messages.last().map(|m| m.content.clone()).unwrap_or_default();
        let resp = MessageStreamResponse {
            choices: vec![MessageStreamChoice {
                delta: MessageDelta {
                    content,
                    ..Default::default()
                },
                ..Default::default()
            }],
            ..Default::default()
        };
        Ok(Box::pin(futures::stream::iter([Ok(resp)])))
    }
}

#[async_trait]
impl EmbeddingProvider for KeywordModel {
    async fn create_embedding(&self, _: &Context, text: &str) -> ruagent_core::Result<EmbeddingResult> {
        self.embeddings.fetch_add(1, Ordering::SeqCst);
        let l = text.to_lowercase();
        Ok(EmbeddingResult {
            embedding: vec![l.matches("cat").count() as f64, l.matches("dog").count() as f64, 0.1],
            total_tokens: 1,
            ..Default::default()
        })
    }
}

#[async_trait]
impl RerankingProvider for KeywordModel {
    async fn rerank(&self, _: &Context, query: &str, docs: &[crate::types::Document], _: &str) -> ruagent_core::Result<Vec<f64>> {
        let kw = query.split_whitespace().next().unwrap_or_default().to_lowercase();
        Ok(docs.iter().map(|d| d.content.to_lowercase().matches(&kw).count() as f64).collect())
    }
}

struct MockSource(Arc<KeywordModel>);

#[async_trait]
impl ProviderSource for MockSource {
    async fn new_provider(
        &self,
        _: &Context,
        cfg: &ruagent_model::config::ModelConfig,
        _: Arc<dyn ruagent_model::config::environment::Provider>,
        _: &str,
        _: &Providers,
    ) -> Result<Arc<dyn Provider>> {
        if cfg.provider != "mock" {
            return Err(anyhow!("unknown provider type {:?}", cfg.provider));
        }
        Ok(self.0.clone())
    }
}

fn test_documents() -> Documents {
    Documents::from([
        ("pets/cats.md".to_string(), b"Cats purr. A cat sleeps most of the day and a cat hunts at night.".to_vec()),
        ("pets/dogs.md".to_string(), b"Dogs bark. A dog fetches sticks and a dog guards the house.".to_vec()),
        ("notes/todo.md".to_string(), b"Buy milk, call the plumber, water the plants.".to_vec()),
    ])
}

async fn new_documents_manager(rag_yaml: &str, model: Arc<KeywordModel>, docs: Documents) -> (Result<Manager>, tempfile::TempDir) {
    let tmp = tempfile::tempdir().unwrap();
    let yaml = rag_yaml.replace("$TMP", &tmp.path().to_string_lossy().replace('\\', "/"));
    let cfg: RAGConfig = serde_yaml::from_str(&yaml).unwrap();
    let rc = Arc::new(RuntimeConfig {
        env_provider: Some(Arc::new(MapEnvProvider::default())),
        provider_registry: Some(Arc::new(MockSource(model))),
        models_dev_store: Some(Arc::new(MemoryModelStore::default())),
        ..Default::default()
    });
    let m = new_manager(
        &bg(),
        "pets",
        Some(&cfg),
        ManagersBuildConfig {
            parent_dir: "/".into(),
            models_gateway: String::new(),
            env: rc.env_provider(),
            models: Default::default(),
            providers: Default::default(),
            runtime_config: rc,
            documents: Some(docs),
        },
    )
    .await;
    (m, tmp)
}

fn source_paths(r: &[SearchResult]) -> Vec<String> {
    r.iter().map(|r| r.document.source_path.clone()).collect()
}

// TestDocumentsAreIndexedByEveryStrategy
#[tokio::test]
async fn documents_are_indexed_by_every_strategy() {
    let cases = [
        ("bm25", "docs: [pets]\nstrategies:\n  - type: bm25\n    database: $TMP/bm25.db\n"),
        (
            "chunked-embeddings",
            "docs: [pets]\nstrategies:\n  - type: chunked-embeddings\n    database: $TMP/chunked.db\n    embedding_model: mock/keyword\n    vector_dimensions: 3\n    threshold: 0\n",
        ),
        (
            "semantic-embeddings with reranking",
            "docs: [pets]\nstrategies:\n  - type: semantic-embeddings\n    database: $TMP/semantic.db\n    embedding_model: mock/keyword\n    chat_model: mock/keyword\n    vector_dimensions: 3\n    threshold: 0\nresults:\n  reranking:\n    model: mock/keyword\n",
        ),
        (
            "fusion of bm25 and chunked-embeddings",
            "docs: [pets]\nstrategies:\n  - type: bm25\n    database: $TMP/bm25.db\n  - type: chunked-embeddings\n    database: $TMP/chunked.db\n    embedding_model: mock/keyword\n    vector_dimensions: 3\n    threshold: 0\nresults:\n  limit: 2\n",
        ),
    ];
    for (name, yaml) in cases {
        let (m, _tmp) = new_documents_manager(yaml, Arc::new(KeywordModel::default()), test_documents()).await;
        let m = m.unwrap_or_else(|e| panic!("{name}: {e}"));
        m.initialize(&bg()).await.unwrap();
        m.watch_files(&bg()).await.expect("nothing to watch");
        m.check_and_reindex_changed_files(&bg()).await.expect("nothing to re-index");
        let (r, _) = m.query(&bg(), "cat").await.unwrap();
        assert!(!r.is_empty(), "{name}");
        assert_eq!(r[0].document.source_path, "pets/cats.md", "{name}");
        assert!(!source_paths(&r).contains(&"notes/todo.md".to_string()), "{name}");
        assert!(r[0].document.content.contains("Cats purr"), "{name}");
        m.close().unwrap();
    }
}

fn bound_keys(m: &Manager, name: &str) -> Vec<String> {
    let s = m.strategies[name].clone();
    let ds = s.as_any().and_then(|a| a.downcast_ref::<DocumentStrategy>()).expect("bound strategy");
    ds.docs.keys().cloned().collect()
}

// TestDocumentsSelection
#[tokio::test]
async fn documents_selection() {
    let missing = format!(
        "{:?} selects none of the supplied documents [notes/todo.md pets/cats.md pets/dogs.md]",
        std::path::Path::new("/pets/birds.md").components().collect::<std::path::PathBuf>().to_string_lossy()
    );
    let cases: [(&str, &str, Option<&str>, &[&str]); 7] = [
        ("exact", "[pets/cats.md]", None, &["pets/cats.md"]),
        ("directory", "[pets/]", None, &["pets/cats.md", "pets/dogs.md"]),
        ("root", "[.]", None, &["notes/todo.md", "pets/cats.md", "pets/dogs.md"]),
        ("glob", "['**/*.md']", None, &["notes/todo.md", "pets/cats.md", "pets/dogs.md"]),
        ("per strategy", "[]", None, &["notes/todo.md"]),
        ("missing", "[pets/birds.md]", Some(missing.as_str()), &[]),
        ("bad glob", "['pets/[']", Some("invalid glob pattern"), &[]),
    ];
    for (name, docs, want_err, want) in cases {
        let mut yaml = format!("docs: {docs}\nstrategies:\n  - type: bm25\n    database: $TMP/bm25.db\n");
        if name == "per strategy" {
            yaml += "    docs: [notes/todo.md]\n";
        }
        let (m, _tmp) = new_documents_manager(&yaml, Arc::new(KeywordModel::default()), test_documents()).await;
        if let Some(w) = want_err {
            let e = m.err().unwrap_or_else(|| panic!("{name}: expected error"));
            assert!(e.to_string().contains(w), "{name}: {e}");
            continue;
        }
        let m = m.unwrap();
        assert_eq!(bound_keys(&m, "bm25"), want, "{name}");
        m.close().unwrap();
    }
}

// TestSelectDocuments
#[test]
fn select_documents_cases() {
    let docs = Documents::from([("/abs/pets/./cats.md".to_string(), b"cat".to_vec()), ("notes/todo.md".to_string(), b"todo".to_vec())]);
    let abs = |p: &str| crate::strategy::make_absolute(p, "/");
    let ok = |paths: &[&str], d: &Documents| select_documents("/", &paths.iter().map(|p| abs(p)).collect::<Vec<_>>(), d);
    let mut keys: Vec<_> = ok(&["/"], &docs).unwrap().into_keys().collect();
    keys.sort();
    assert_eq!(keys, ["/abs/pets/./cats.md", "notes/todo.md"], "root selects everything");
    assert_eq!(ok(&["/abs/pets"], &docs).unwrap().into_keys().collect::<Vec<_>>(), ["/abs/pets/./cats.md"]);
    assert!(ok(&["/abs/pet"], &docs).unwrap_err().to_string().contains("selects none"), "sibling prefix");
    assert!(ok(&["/pets/["], &Documents::new()).unwrap_err().to_string().contains("invalid glob pattern"));
    let e = ok(&["/pets"], &Documents::new()).unwrap_err().to_string();
    assert!(e.ends_with("selects none of the supplied documents []"), "{e}");
}

// TestDocumentsRejectExplicitRespectVCS
#[tokio::test]
async fn documents_reject_explicit_respect_vcs() {
    let cases = [
        (
            "top-level true",
            "docs: [pets]\nrespect_vcs: true\nstrategies:\n  - type: bm25\n    database: $TMP/bm25.db\n",
            Some("RAG \"pets\": respect_vcs: true does not apply to supplied documents"),
        ),
        (
            "strategy true",
            "docs: [pets]\nstrategies:\n  - type: bm25\n    database: $TMP/bm25.db\n    respect_vcs: true\n",
            Some("RAG \"pets\": strategy bm25: respect_vcs: true does not apply to supplied documents"),
        ),
        (
            "explicit false",
            "docs: [pets]\nrespect_vcs: false\nstrategies:\n  - type: bm25\n    database: $TMP/bm25.db\n    respect_vcs: false\n",
            None,
        ),
    ];
    for (name, yaml, want) in cases {
        let (m, _tmp) = new_documents_manager(yaml, Arc::new(KeywordModel::default()), test_documents()).await;
        match want {
            None => m.unwrap().close().unwrap(),
            Some(w) => assert_eq!(m.err().unwrap().to_string(), w, "{name}"),
        }
    }
}

// TestDocumentsAreIndexedOnce
#[tokio::test]
async fn documents_are_indexed_once() {
    let model = Arc::new(KeywordModel::default());
    let (m, _tmp) = new_documents_manager(
        "docs: [pets]\nstrategies:\n  - type: chunked-embeddings\n    database: $TMP/chunked.db\n    embedding_model: mock/keyword\n    vector_dimensions: 3\n",
        model.clone(),
        test_documents(),
    )
    .await;
    let m = m.unwrap();
    m.initialize(&bg()).await.unwrap();
    let indexed = model.embeddings.load(Ordering::SeqCst);
    assert_eq!(indexed, 2);
    m.initialize(&bg()).await.unwrap();
    assert_eq!(model.embeddings.load(Ordering::SeqCst), indexed);
    m.close().unwrap();
}

// TestDocumentsBackFullContent
#[tokio::test]
async fn documents_back_full_content() {
    let content = format!("{}\n{}", "cat ".repeat(100), "dog ".repeat(100));
    let docs = Documents::from([("long.md".to_string(), content.clone().into_bytes())]);
    let (m, _tmp) = new_documents_manager(
        "docs: [long.md]\nstrategies:\n  - type: bm25\n    database: $TMP/bm25.db\n    chunking:\n      size: 120\nresults:\n  return_full_content: true\n  deduplicate: true\n",
        Arc::new(KeywordModel::default()),
        docs,
    )
    .await;
    let m = m.unwrap();
    m.initialize(&bg()).await.unwrap();
    let (r, _) = m.query(&bg(), "dog").await.unwrap();
    assert_eq!(r.len(), 1);
    assert_eq!(r[0].document.content, content);
    m.close().unwrap();
}

// TestDocumentsAreSnapshottedAtBuild
#[tokio::test]
async fn documents_are_snapshotted_at_build() {
    let mut docs = Documents::from([("cats.md".to_string(), b"cats purr".to_vec())]);
    let (m, _tmp) = new_documents_manager(
        "docs: [cats.md]\nstrategies:\n  - type: bm25\n    database: $TMP/bm25.db\nresults:\n  return_full_content: true\n",
        Arc::new(KeywordModel::default()),
        docs.clone(),
    )
    .await;
    docs.insert("cats.md".into(), b"dogs bark".to_vec());
    docs.insert("dogs.md".into(), b"dogs bark".to_vec());
    let m = m.unwrap();
    m.initialize(&bg()).await.unwrap();
    let (r, _) = m.query(&bg(), "cats").await.unwrap();
    assert_eq!(r.len(), 1);
    assert_eq!(r[0].document.source_path, "cats.md");
    assert_eq!(r[0].document.content, "cats purr");
    m.close().unwrap();
}

struct ClosingStrategy {
    closed: AtomicBool,
    indexer: bool,
}

#[async_trait]
impl Strategy for ClosingStrategy {
    async fn initialize(&self, _: &Context, _: &[String], _: &ChunkingConfig) -> Result<()> {
        Ok(())
    }
    async fn query(&self, _: &Context, _: &str, _: usize, _: f64) -> Result<(Vec<SearchResult>, Usage)> {
        Ok((Vec::new(), Usage::default()))
    }
    async fn check_and_reindex_changed_files(&self, _: &Context, _: &[String], _: &ChunkingConfig) -> Result<()> {
        Ok(())
    }
    async fn watch_files(&self, _: &Context, _: &[String], _: &ChunkingConfig) -> Result<()> {
        Ok(())
    }
    fn close(&self) -> Result<()> {
        self.closed.store(true, Ordering::SeqCst);
        Ok(())
    }
    fn as_document_indexer(&self) -> Option<&dyn DocumentIndexer> {
        self.indexer.then_some(self as &dyn DocumentIndexer)
    }
}

#[async_trait]
impl DocumentIndexer for ClosingStrategy {
    async fn initialize_documents(&self, _: &Context, _: &std::collections::BTreeMap<String, Vec<u8>>, _: &ChunkingConfig) -> Result<()> {
        Ok(())
    }
}

// TestBindDocumentStrategiesClosesBuiltStrategiesOnError
#[test]
fn bind_document_strategies_closes_built_strategies_on_error() {
    let bound = Arc::new(ClosingStrategy {
        closed: AtomicBool::new(false),
        indexer: true,
    });
    let plain = Arc::new(ClosingStrategy {
        closed: AtomicBool::new(false),
        indexer: false,
    });
    let mut ok = sc("ok", bound.clone());
    ok.docs = vec![crate::strategy::make_absolute("/pets", "/")];
    let mut configs = vec![ok, sc("static", plain.clone())];
    let err = crate::documents::bind_document_strategies(&mut configs, "/", &test_documents()).unwrap_err();
    assert_eq!(err.to_string(), "strategy static cannot index supplied documents");
    assert!(bound.closed.load(Ordering::SeqCst));
    assert!(plain.closed.load(Ordering::SeqCst));
}

// TestDocumentsRejectStrategiesThatCannotIndexThem
#[test]
fn documents_reject_strategies_that_cannot_index_them() {
    let s = sc("static", Arc::new(StaticStrategy { results: Vec::new() }));
    let err = new_document_strategy(&s, "/", &test_documents()).err().unwrap();
    assert_eq!(err.to_string(), "strategy static cannot index supplied documents");
}
