//! Ports of `pkg/tools/builtin/rag/*_test.go`.

use std::sync::atomic::{AtomicBool, AtomicI32, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use ruagent_core::tools::{ToolCall, ToolSet};
use ruagent_core::Context;
use ruagent_tools::startable::{StartableOpts, StartableToolSet};
use tokio::sync::{mpsc, Notify};

use super::*;
use crate::database::{Document, SearchResult};
use crate::errors::{ctx_err, is_cancelled, is_deadline_exceeded, status_code};
use crate::manager::{Config, Manager};
use crate::strategy::{ChunkingConfig, Config as StrategyConfig, Strategy};
use crate::types::{Event, EventCallback, EventForwarder, EventSubscriber, EventType, Usage};

fn bg() -> Context {
    Context::background()
}

type InitFn = Box<dyn Fn(Context) -> futures::future::BoxFuture<'static, crate::errors::Result<()>> + Send + Sync>;

#[derive(Default)]
struct StubBackend {
    results: Vec<SearchResult>,
    usage: Usage,
    query: Mutex<String>,
    fail: AtomicBool,
    events: Mutex<Option<mpsc::Receiver<Event>>>,
    initialize: Option<InitFn>,
    watch: Option<InitFn>,
    inits: AtomicI32,
    watches: AtomicI32,
    closes: AtomicI32,
    init_err: AtomicBool,
    close_hook: Option<Box<dyn Fn() + Send + Sync>>,
}

#[async_trait]
impl Backend for StubBackend {
    async fn initialize(&self, ctx: &Context) -> crate::errors::Result<()> {
        self.inits.fetch_add(1, Ordering::SeqCst);
        if let Some(f) = &self.initialize {
            return f(ctx.clone()).await;
        }
        if self.init_err.load(Ordering::SeqCst) {
            return Err(anyhow::anyhow!("embedding endpoint down"));
        }
        Ok(())
    }
    async fn watch_files(&self, ctx: &Context) -> crate::errors::Result<()> {
        self.watches.fetch_add(1, Ordering::SeqCst);
        if let Some(f) = &self.watch {
            return f(ctx.clone()).await;
        }
        Ok(())
    }
    fn take_events(&self) -> Option<mpsc::Receiver<Event>> {
        self.events.lock().unwrap().take()
    }
    fn restore_events(&self, rx: mpsc::Receiver<Event>) {
        *self.events.lock().unwrap() = Some(rx);
    }
    async fn query(&self, _: &Context, q: &str) -> crate::errors::Result<(Vec<SearchResult>, Usage)> {
        *self.query.lock().unwrap() = q.into();
        if self.fail.load(Ordering::SeqCst) {
            return Err(anyhow::anyhow!("query failed"));
        }
        Ok((self.results.clone(), self.usage.clone()))
    }
    fn description(&self) -> String {
        "backend description".into()
    }
    fn tool_instruction(&self) -> String {
        "backend instruction".into()
    }
    fn close(&self) -> crate::errors::Result<()> {
        self.closes.fetch_add(1, Ordering::SeqCst);
        if let Some(h) = &self.close_hook {
            h();
        }
        Ok(())
    }
}

fn with_events(mut b: StubBackend) -> (StubBackend, mpsc::Sender<Event>) {
    let (tx, rx) = mpsc::channel(8);
    b.events = Mutex::new(Some(rx));
    (b, tx)
}

async fn call(ts: &dyn ToolSet, args: &str) -> ruagent_core::Result<ruagent_core::tools::ToolCallResult> {
    let tools = ts.tools(&bg()).await.unwrap();
    let h = tools[0].handler.clone().unwrap();
    h.call(&bg(), &ToolCall::function("1", &tools[0].name, args), &ruagent_core::tools::NoopRuntime).await
}

// TestBackendQuery
#[tokio::test]
async fn backend_query() {
    let mut b = StubBackend::default();
    for i in 0..12 {
        b.results.push(SearchResult {
            document: Document {
                source_path: format!("{i}.txt"),
                content: format!("content {i}"),
                chunk_index: i,
                ..Default::default()
            },
            similarity: i as f64 / 12.0,
        });
    }
    let b = Arc::new(b);
    let tool = RagToolSet::new(Some(b.clone()), "search");
    let list = tool.tool_list();
    assert_eq!(list[0].description, "backend description");
    assert_eq!(tool.instructions_text(), "backend instruction");
    let r = call(&tool, r#"{"query":"needle"}"#).await.unwrap();
    assert_eq!(*b.query.lock().unwrap(), "needle");
    let results: Vec<QueryResult> = serde_json::from_str(&r.output).unwrap();
    assert_eq!(results.len(), 10);
    assert_eq!((results[0].source_path.as_str(), results[0].content.as_str(), results[0].chunk_index), ("11.txt", "content 11", 11));
    assert_eq!(results[9].source_path, "2.txt");
    b.fail.store(true, Ordering::SeqCst);
    let e = call(&tool, r#"{"query":"needle"}"#).await.unwrap_err();
    assert!(e.to_string().contains("query failed"), "{e}");
    b.query.lock().unwrap().clear();
    let e = call(&tool, "{}").await.unwrap_err();
    assert_eq!(e.to_string(), "query cannot be empty");
    assert!(b.query.lock().unwrap().is_empty());
}

// TestBackendLifecycle
#[tokio::test(start_paused = true)]
async fn backend_lifecycle() {
    let (watch_tx, mut watch_rx) = mpsc::channel::<Context>(1);
    let watcher_done = Arc::new(AtomicBool::new(false));
    let closed = Arc::new(AtomicBool::new(false));
    let (mut b, ev_tx) = with_events(StubBackend::default());
    let tx = ev_tx.clone();
    b.initialize = Some(Box::new(move |ctx| {
        let tx = tx.clone();
        Box::pin(async move {
            ctx_err(&ctx)?;
            tx.send(Event::new(EventType::INDEXING_STARTED)).await.unwrap();
            Ok(())
        })
    }));
    let wd = watcher_done.clone();
    b.watch = Some(Box::new(move |ctx| {
        let (watch_tx, wd) = (watch_tx.clone(), wd.clone());
        Box::pin(async move {
            watch_tx.send(ctx.clone()).await.unwrap();
            ctx.cancelled().await;
            wd.store(true, Ordering::SeqCst);
            ctx_err(&ctx)
        })
    }));
    let (wd, cl) = (watcher_done.clone(), closed.clone());
    b.close_hook = Some(Box::new(move || {
        assert!(wd.load(Ordering::SeqCst));
        cl.store(true, Ordering::SeqCst);
    }));
    let tool = RagToolSet::new(Some(Arc::new(b)), "search");
    let (rtx, mut received) = mpsc::unbounded_channel();
    let _unsub = tool.subscribe(Arc::new(move |e: &Event| {
        let _ = rtx.send(e.r#type);
    }));
    let ctx = bg().child();
    tool.do_start(&ctx).await.unwrap();
    ctx.cancel.cancel();
    let watch_ctx = watch_rx.recv().await.unwrap();
    assert!(!watch_ctx.is_cancelled());
    assert_eq!(received.recv().await.unwrap(), EventType::INDEXING_STARTED);
    tool.do_stop().await.unwrap();
    assert!(closed.load(Ordering::SeqCst));
    assert!(watch_ctx.is_cancelled());
}

// TestNilBackend (the typed-nil row has no Rust equivalent)
#[tokio::test]
async fn nil_backend() {
    let tool = RagToolSet::new(None, "search");
    assert!(!tool.has_manager());
    tool.do_start(&bg()).await.unwrap();
    tool.do_stop().await.unwrap();
    assert!(tool.tool_list()[0].description.contains("search"));
    assert!(tool.instructions_text().contains("search"));
}

#[derive(Default)]
struct MockStrategy;

#[async_trait]
impl Strategy for MockStrategy {
    async fn initialize(&self, _: &Context, _: &[String], _: &ChunkingConfig) -> crate::errors::Result<()> {
        Ok(())
    }
    async fn query(&self, _: &Context, _: &str, _: usize, _: f64) -> crate::errors::Result<(Vec<SearchResult>, Usage)> {
        Ok((Vec::new(), Usage::default()))
    }
    async fn check_and_reindex_changed_files(&self, _: &Context, _: &[String], _: &ChunkingConfig) -> crate::errors::Result<()> {
        Ok(())
    }
    async fn watch_files(&self, _: &Context, _: &[String], _: &ChunkingConfig) -> crate::errors::Result<()> {
        Ok(())
    }
    fn close(&self) -> crate::errors::Result<()> {
        Ok(())
    }
}

/// Configurable strategy for the toolset tests built on a real manager.
#[derive(Default)]
struct ProbeStrategy {
    init: Option<InitFn>,
    watch: Option<InitFn>,
    calls: AtomicI32,
    closes: AtomicI32,
    close_hook: Option<Box<dyn Fn() + Send + Sync>>,
}

#[async_trait]
impl Strategy for ProbeStrategy {
    async fn initialize(&self, ctx: &Context, _: &[String], _: &ChunkingConfig) -> crate::errors::Result<()> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        match &self.init {
            Some(f) => f(ctx.clone()).await,
            None => Ok(()),
        }
    }
    async fn query(&self, _: &Context, _: &str, _: usize, _: f64) -> crate::errors::Result<(Vec<SearchResult>, Usage)> {
        Ok((Vec::new(), Usage::default()))
    }
    async fn check_and_reindex_changed_files(&self, _: &Context, _: &[String], _: &ChunkingConfig) -> crate::errors::Result<()> {
        Ok(())
    }
    async fn watch_files(&self, ctx: &Context, _: &[String], _: &ChunkingConfig) -> crate::errors::Result<()> {
        match &self.watch {
            Some(f) => f(ctx.clone()).await,
            None => Ok(()),
        }
    }
    fn close(&self) -> crate::errors::Result<()> {
        self.closes.fetch_add(1, Ordering::SeqCst);
        if let Some(h) = &self.close_hook {
            h();
        }
        Ok(())
    }
}

fn manager_with(s: Arc<dyn Strategy>, events: Option<mpsc::Receiver<Event>>) -> Arc<Manager> {
    Arc::new(
        Manager::new(
            "test-rag",
            Config {
                strategy_configs: vec![StrategyConfig {
                    name: "probe".into(),
                    strategy: s,
                    docs: Vec::new(),
                    limit: 5,
                    threshold: 0.0,
                    chunking: ChunkingConfig::default(),
                }],
                ..Default::default()
            },
            events,
        )
        .unwrap(),
    )
}

// TestStopJoinsManagerStrategiesBeforeClosing
#[tokio::test(start_paused = true)]
async fn stop_joins_manager_strategies_before_closing() {
    let started = Arc::new(Notify::new());
    let release = Arc::new(Notify::new());
    let finished = Arc::new(AtomicBool::new(false));
    let (s, r, f) = (started.clone(), release.clone(), finished.clone());
    let f2 = finished.clone();
    let probe = Arc::new(ProbeStrategy {
        watch: Some(Box::new(move |ctx| {
            let (s, r, f) = (s.clone(), r.clone(), f.clone());
            Box::pin(async move {
                s.notify_one();
                ctx.cancelled().await;
                r.notified().await;
                f.store(true, Ordering::SeqCst);
                ctx_err(&ctx)
            })
        })),
        close_hook: Some(Box::new(move || assert!(f2.load(Ordering::SeqCst), "close follows watcher completion"))),
        ..Default::default()
    });
    let tool = Arc::new(RagToolSet::new(Some(manager_with(probe, None)), "search"));
    tool.do_start(&bg()).await.unwrap();
    started.notified().await;
    let t = tool.clone();
    let stop = tokio::spawn(async move { t.do_stop().await });
    tokio::time::sleep(Duration::from_millis(1)).await;
    assert!(!stop.is_finished());
    release.notify_one();
    stop.await.unwrap().unwrap();
    assert!(finished.load(Ordering::SeqCst));
}

// TestRAGTool_ToolName
#[test]
fn tool_name() {
    for name in ["custom_search", "my_docs"] {
        let t = RagToolSet::new(None, name).tool_list();
        assert_eq!(t.len(), 1);
        assert_eq!(t[0].name, name);
        assert_eq!(t[0].category, "knowledge");
        assert_eq!(t[0].annotations.read_only_hint, Some(true));
        assert_eq!(t[0].annotations.title, format!("Query {name}"));
    }
}

// TestRAGTool_DefaultDescription
#[test]
fn default_description() {
    assert!(RagToolSet::new(None, "test_docs").tool_list()[0].description.contains("test_docs"));
}

// TestRAGTool_SortResults
#[test]
fn sort_results() {
    let mut r: Vec<QueryResult> = [("a.txt", 0.5), ("b.txt", 0.9), ("c.txt", 0.3), ("d.txt", 0.7)]
        .iter()
        .map(|(p, s)| QueryResult {
            source_path: p.to_string(),
            content: String::new(),
            similarity: *s,
            chunk_index: 0,
        })
        .collect();
    r.sort_by(|a, b| crate::fusion::desc(a.similarity, b.similarity));
    let p: Vec<_> = r.iter().map(|r| r.source_path.as_str()).collect();
    assert_eq!(p, ["b.txt", "d.txt", "a.txt", "c.txt"]);
}

// TestRAGTool_HandleQuery_Telemetry (telemetry itself is not ported)
#[tokio::test]
async fn handle_query_telemetry() {
    let b = StubBackend {
        usage: Usage {
            total_tokens: 10,
            cost: 0.1,
            model_id: "test-model".into(),
        },
        ..Default::default()
    };
    let tool = RagToolSet::new(Some(Arc::new(b)), "test-rag");
    assert!(call(&tool, r#"{"query":"test"}"#).await.is_ok());
}

// TestStopAfterFailedStart
#[tokio::test(start_paused = true)]
async fn stop_after_failed_start() {
    let probe = Arc::new(ProbeStrategy {
        init: Some(Box::new(|_| Box::pin(async { Err(anyhow::anyhow!("assert.AnError general error for testing")) }))),
        ..Default::default()
    });
    let tool = RagToolSet::new(Some(manager_with(probe, None)), "failing-rag");
    assert!(tool.do_start(&bg()).await.is_err());
    tokio::time::timeout(Duration::from_secs(5), tool.do_stop()).await.expect("no deadlock").unwrap();
}

#[derive(Debug, PartialEq)]
struct WatcherKey(&'static str);

// TestStartDetachesWatcherFromCallerContext
#[tokio::test(start_paused = true)]
async fn start_detaches_watcher_from_caller_context() {
    let (tx, mut rx) = mpsc::channel::<Context>(1);
    let probe = Arc::new(ProbeStrategy {
        watch: Some(Box::new(move |ctx| {
            let tx = tx.clone();
            Box::pin(async move {
                tx.send(ctx.clone()).await.unwrap();
                ctx.cancelled().await;
                ctx_err(&ctx)
            })
        })),
        ..Default::default()
    });
    let tool = RagToolSet::new(Some(manager_with(probe, None)), "watched-rag");
    let start_ctx = bg().with_value(WatcherKey("kept")).child();
    tool.do_start(&start_ctx).await.unwrap();
    let watch_ctx = tokio::time::timeout(Duration::from_secs(5), rx.recv()).await.unwrap().unwrap();
    assert_eq!(watch_ctx.value::<WatcherKey>(), Some(&WatcherKey("kept")));
    start_ctx.cancel.cancel();
    assert!(!watch_ctx.is_cancelled(), "watcher must outlive the Start context");
    tool.do_stop().await.unwrap();
    assert!(watch_ctx.is_cancelled(), "Stop must cancel the watcher");
}

// ---------------------------------------------------------------------------
// rag_events_test.go

fn evented() -> (Arc<RagToolSet>, mpsc::Sender<Event>) {
    let (tx, rx) = mpsc::channel(16);
    let m = manager_with(Arc::new(MockStrategy), Some(rx));
    (Arc::new(RagToolSet::new(Some(m), "evented-rag")), tx)
}

fn recorder() -> (EventCallback, mpsc::UnboundedReceiver<String>) {
    let (tx, rx) = mpsc::unbounded_channel();
    (Arc::new(move |e: &Event| {
        let _ = tx.send(e.message.clone());
    }), rx)
}

fn msg(t: EventType, m: &str) -> Event {
    Event {
        r#type: t,
        message: m.into(),
        ..Default::default()
    }
}

// TestSubscribeEvents_FanOut
#[tokio::test]
async fn subscribe_events_fan_out() {
    let (ts, events) = evented();
    let (before_cb, mut before) = recorder();
    let unsub_before = ts.subscribe_events(before_cb);
    let (legacy_cb, mut legacy) = recorder();
    ts.set_event_callback(Some(legacy_cb));
    ts.do_start(&bg()).await.unwrap();
    let (after_cb, mut after) = recorder();
    let _ua = ts.subscribe_events(after_cb);
    events.send(msg(EventType::INDEXING_STARTED, "one")).await.unwrap();
    for r in [&mut before, &mut legacy, &mut after] {
        assert_eq!(r.recv().await.unwrap(), "one");
    }
    unsub_before();
    events.send(msg(EventType::INDEXING_COMPLETE, "two")).await.unwrap();
    assert_eq!(legacy.recv().await.unwrap(), "two");
    assert_eq!(after.recv().await.unwrap(), "two");
    assert!(before.try_recv().is_err());
    ts.do_stop().await.unwrap();
}

// TestSetEventCallback_ReplacesPrevious
#[tokio::test]
async fn set_event_callback_replaces_previous() {
    let (ts, events) = evented();
    let (first_cb, mut first) = recorder();
    let (second_cb, mut second) = recorder();
    ts.set_event_callback(Some(first_cb));
    ts.set_event_callback(Some(second_cb));
    ts.do_start(&bg()).await.unwrap();
    events.send(msg(EventType::INDEXING_STARTED, "one")).await.unwrap();
    assert_eq!(second.recv().await.unwrap(), "one");
    ts.set_event_callback(None);
    let (w_cb, mut w) = recorder();
    let _u = ts.subscribe_events(w_cb);
    events.send(msg(EventType::INDEXING_STARTED, "two")).await.unwrap();
    assert_eq!(w.recv().await.unwrap(), "two");
    assert!(first.try_recv().is_err());
    assert!(second.try_recv().is_err());
    ts.do_stop().await.unwrap();
}

#[tokio::test]
async fn events_resume_after_failed_start() {
    let (tx, rx) = mpsc::channel(4);
    let fail = Arc::new(AtomicBool::new(true));
    let f = fail.clone();
    let probe = Arc::new(ProbeStrategy {
        init: Some(Box::new(move |_| {
            let f = f.clone();
            Box::pin(async move {
                if f.load(Ordering::SeqCst) {
                    Err(anyhow::anyhow!("boom"))
                } else {
                    Ok(())
                }
            })
        })),
        ..Default::default()
    });
    let ts = RagToolSet::new(Some(manager_with(probe, Some(rx))), "r");
    assert!(ts.do_start(&bg()).await.is_err());
    fail.store(false, Ordering::SeqCst);
    let (cb, mut got) = recorder();
    let _u = ts.subscribe(cb);
    ts.do_start(&bg()).await.unwrap();
    tx.send(msg(EventType::USAGE, "after retry")).await.unwrap();
    assert_eq!(got.recv().await.unwrap(), "after retry");
    ts.do_stop().await.unwrap();
}

// ---------------------------------------------------------------------------
// rag_indexing_timeout_test.go

fn blocking_index(release: Arc<Notify>, ctx_tx: mpsc::Sender<Context>) -> Arc<ProbeStrategy> {
    Arc::new(ProbeStrategy {
        init: Some(Box::new(move |ctx| {
            let (release, ctx_tx) = (release.clone(), ctx_tx.clone());
            Box::pin(async move {
                let _ = ctx_tx.try_send(ctx.clone());
                tokio::select! {
                    _ = release.notified() => Ok(()),
                    _ = ctx.cancelled() => ctx_err(&ctx),
                }
            })
        })),
        ..Default::default()
    })
}

fn startable(ts: RagToolSet, opts: StartableOpts) -> Arc<StartableToolSet> {
    StartableToolSet::new(Arc::new(ts), opts)
}

// TestRAGIndexingTimeout_WaitBudgetDoesNotCancelIndexing
#[tokio::test(start_paused = true)]
async fn wait_budget_does_not_cancel_indexing() {
    let release = Arc::new(Notify::new());
    let (ctx_tx, mut ctx_rx) = mpsc::channel(1);
    let probe = blocking_index(release.clone(), ctx_tx);
    let s = startable(RagToolSet::new(Some(manager_with(probe.clone(), None)), "test-rag"), StartableOpts::default());
    let r = s.try_start_with_timeout(&bg(), Duration::from_secs(1)).await;
    assert!(ruagent_tools::errors::is_deadline_exceeded(&r.unwrap_err()));
    let captured = ctx_rx.try_recv().expect("Initialize was called");
    assert!(!captured.is_cancelled(), "indexing survives the caller's expired wait budget");
    release.notify_one();
    tokio::time::sleep(Duration::from_millis(1)).await;
    assert!(s.try_start(&bg()).await.unwrap(), "a later TryStart picks up the completed start");
    assert_eq!(probe.calls.load(Ordering::SeqCst), 1);
}

// TestRAGIndexingTimeout_Applied
#[tokio::test(start_paused = true)]
async fn indexing_timeout_applied() {
    let (ctx_tx, _rx) = mpsc::channel(1);
    let probe = blocking_index(Arc::new(Notify::new()), ctx_tx);
    let ts = RagToolSet::new(Some(manager_with(probe.clone(), None)), "test-rag").with_indexing_timeout(Duration::from_secs(5));
    let e = ts.do_start(&bg()).await.unwrap_err();
    assert!(is_deadline_exceeded(&e), "{e}");
    assert!(e.to_string().contains("indexing exceeded indexing_timeout (5s)"), "{e}");
    assert_eq!(probe.calls.load(Ordering::SeqCst), 1);
}

// TestRAGIndexingTimeout_ContextDeadline
#[tokio::test]
async fn indexing_timeout_context_deadline() {
    for (timeout, want) in [(Duration::ZERO, false), (Duration::from_secs(300), true)] {
        let (tx, mut rx) = mpsc::channel::<Context>(1);
        let probe = Arc::new(ProbeStrategy {
            init: Some(Box::new(move |ctx| {
                let _ = tx.try_send(ctx);
                Box::pin(async { Ok(()) })
            })),
            ..Default::default()
        });
        let ts = RagToolSet::new(Some(manager_with(probe, None)), "test-rag").with_indexing_timeout(timeout);
        ts.do_start(&bg()).await.unwrap();
        let c = rx.try_recv().unwrap();
        assert_eq!(c.value::<crate::errors::Deadline>().is_some(), want);
        ts.do_stop().await.unwrap();
    }
}

// TestRAGIndexingTimeout_StopAfterDetachedStartClosesOnce
#[tokio::test(start_paused = true)]
async fn stop_after_detached_start_closes_once() {
    let probe = Arc::new(ProbeStrategy::default());
    let ts = RagToolSet::new(Some(manager_with(probe.clone(), None)), "test-rag");
    ts.do_start(&bg()).await.unwrap();
    tokio::time::timeout(Duration::from_secs(5), ts.do_stop()).await.expect("no deadlock").unwrap();
    assert_eq!(probe.closes.load(Ordering::SeqCst), 1);
}

// ---------------------------------------------------------------------------
// rag_backoff_test.go

/// A Go channel that is closed once: every later wait returns at once.
#[derive(Default)]
struct Gate {
    open: AtomicBool,
    notify: Notify,
}

impl Gate {
    fn open(&self) {
        self.open.store(true, Ordering::SeqCst);
        self.notify.notify_waiters();
    }

    async fn wait(&self) {
        loop {
            let n = self.notify.notified();
            if self.open.load(Ordering::SeqCst) {
                return;
            }
            n.await;
        }
    }
}

fn status_strategy(code: u16, block: Option<Arc<Gate>>) -> Arc<ProbeStrategy> {
    Arc::new(ProbeStrategy {
        init: Some(Box::new(move |_| {
            let block = block.clone();
            Box::pin(async move {
                if let Some(b) = block {
                    b.wait().await;
                }
                Err(ruagent_core::Error::Status {
                    status: code,
                    retry_after: None,
                    message: format!("HTTP {code} error from provider"),
                }
                .into())
            })
        })),
        ..Default::default()
    })
}

fn frozen() -> (StartableOpts, Arc<Mutex<tokio::time::Instant>>) {
    let now = Arc::new(Mutex::new(tokio::time::Instant::now()));
    let n = now.clone();
    (
        StartableOpts::default()
            .with_start_retry_jitter(|d| d)
            .with_start_retry_clock(move || *n.lock().unwrap()),
        now,
    )
}

// TestRAGStartableBackoff_StatusErrorEngagesGate (429, 408, 503)
#[tokio::test]
async fn startable_backoff_status_error_engages_gate() {
    for code in [429, 408, 503] {
        let probe = status_strategy(code, None);
        let (opts, now) = frozen();
        let s = startable(RagToolSet::new(Some(manager_with(probe.clone(), None)), "test-rag"), opts);
        assert!(s.try_start(&bg()).await.is_err());
        assert_eq!(probe.calls.load(Ordering::SeqCst), 1, "{code}");
        assert!(s.try_start(&bg()).await.is_err());
        assert_eq!(probe.calls.load(Ordering::SeqCst), 1, "{code}: gated");
        let later = *now.lock().unwrap() + Duration::from_secs(360);
        *now.lock().unwrap() = later;
        assert!(s.try_start(&bg()).await.is_err());
        assert_eq!(probe.calls.load(Ordering::SeqCst), 2, "{code}: gate expired");
    }
}

// TestRAGStartableBackoff_PlainErrorNoGate
#[tokio::test]
async fn startable_backoff_plain_error_no_gate() {
    let probe = Arc::new(ProbeStrategy {
        init: Some(Box::new(|_| Box::pin(async { Err(anyhow::anyhow!("assert.AnError general error for testing")) }))),
        ..Default::default()
    });
    let s = startable(RagToolSet::new(Some(manager_with(probe.clone(), None)), "test-rag"), StartableOpts::default());
    for i in 1..=3 {
        assert!(s.try_start(&bg()).await.is_err());
        assert_eq!(probe.calls.load(Ordering::SeqCst), i);
    }
}

// TestRAGStartableBackoff_DetachedStatusErrorStillEngagesGate
#[tokio::test(start_paused = true)]
async fn startable_backoff_detached_status_error_engages_gate() {
    let release = Arc::new(Gate::default());
    let probe = status_strategy(429, Some(release.clone()));
    let (opts, now) = frozen();
    let s = startable(RagToolSet::new(Some(manager_with(probe.clone(), None)), "test-rag"), opts);
    let r = s.try_start_with_timeout(&bg(), Duration::from_millis(10)).await;
    assert!(ruagent_tools::errors::is_deadline_exceeded(&r.unwrap_err()));
    assert_eq!(probe.calls.load(Ordering::SeqCst), 1);
    release.open();
    tokio::time::sleep(Duration::from_millis(1)).await;
    assert!(s.try_start(&bg()).await.is_err(), "detached failure arms the gate");
    assert_eq!(probe.calls.load(Ordering::SeqCst), 1);
    let later = *now.lock().unwrap() + Duration::from_secs(360);
    *now.lock().unwrap() = later;
    assert!(s.try_start(&bg()).await.is_err());
    assert_eq!(probe.calls.load(Ordering::SeqCst), 2);
}

// TestRAGStartableBackoff_IndexingTimeoutDeadlineDoesNotEngageGate
#[tokio::test(start_paused = true)]
async fn startable_backoff_indexing_timeout_does_not_engage_gate() {
    let (ctx_tx, _rx) = mpsc::channel(4);
    let probe = blocking_index(Arc::new(Notify::new()), ctx_tx);
    let ts = RagToolSet::new(Some(manager_with(probe.clone(), None)), "test-rag").with_indexing_timeout(Duration::from_millis(30));
    let s = startable(ts, StartableOpts::default());
    let e = s.try_start(&bg()).await.unwrap_err();
    assert!(ruagent_tools::errors::is_deadline_exceeded(&e), "{e}");
    assert_eq!(probe.calls.load(Ordering::SeqCst), 1);
    let e = s.try_start(&bg()).await.unwrap_err();
    assert!(ruagent_tools::errors::is_deadline_exceeded(&e));
    assert_eq!(probe.calls.load(Ordering::SeqCst), 2, "no backoff gate on indexing_timeout");
}

#[test]
fn status_survives_toolset_error_conversion() {
    let e: anyhow::Error = ruagent_core::Error::Status {
        status: 503,
        retry_after: None,
        message: "x".into(),
    }
    .into();
    let e = crate::wrapf!(e, "failed to initialize RAG manager");
    assert_eq!(status_code(&e), Some(503));
    let _ = is_cancelled(&e);
}

// ---------------------------------------------------------------------------
// shared_test.go

fn counting() -> (Arc<StubBackend>, mpsc::Sender<Event>) {
    let (b, tx) = with_events(StubBackend::default());
    (Arc::new(b), tx)
}

/// `pair`'s 5-tuple, factored out for readability (clippy: complex type).
type Pair = (Arc<SharedToolSet>, Arc<SharedToolSet>, Arc<StubBackend>, Arc<StubBackend>, mpsc::Sender<Event>);

fn pair(reg: &Arc<SharedRegistry>, ka: SharedKey, kb: SharedKey) -> Pair {
    let (a, atx) = counting();
    let (b, _) = counting();
    (
        SharedToolSet::new(reg.clone(), ka, RagToolSet::new(Some(a.clone()), "knowledge")),
        SharedToolSet::new(reg.clone(), kb, RagToolSet::new(Some(b.clone()), "knowledge")),
        a,
        b,
        atx,
    )
}

// TestSharedToolSet_IdenticalKeysIndexOnce
#[tokio::test]
async fn shared_identical_keys_index_once() {
    let reg = SharedRegistry::new();
    let k = SharedKey::named("same");
    let (a, b, ba, bb, _) = pair(&reg, k.clone(), k);
    a.do_start(&bg()).await.unwrap();
    b.do_start(&bg()).await.unwrap();
    assert_eq!(ba.inits.load(Ordering::SeqCst) + bb.inits.load(Ordering::SeqCst), 1);
    assert_eq!(bb.inits.load(Ordering::SeqCst), 0);
    a.do_stop().await.unwrap();
    assert_eq!(ba.closes.load(Ordering::SeqCst), 0, "shared index outlives the first release");
    b.do_stop().await.unwrap();
    assert_eq!(ba.closes.load(Ordering::SeqCst), 1);
    assert_eq!(bb.closes.load(Ordering::SeqCst), 1);
    assert!(reg.is_empty());
}

// TestSharedToolSet_DifferentKeysDoNotShare
#[tokio::test]
async fn shared_different_keys_do_not_share() {
    let reg = SharedRegistry::new();
    let (a, b, ba, bb, _) = pair(&reg, SharedKey::named("one"), SharedKey::named("two"));
    a.do_start(&bg()).await.unwrap();
    b.do_start(&bg()).await.unwrap();
    assert_eq!((ba.inits.load(Ordering::SeqCst), bb.inits.load(Ordering::SeqCst)), (1, 1));
    a.do_stop().await.unwrap();
    b.do_stop().await.unwrap();
}

// TestSharedToolSet_UnshareableKeyNeverRegisters
#[tokio::test]
async fn shared_unshareable_key_never_registers() {
    let reg = SharedRegistry::new();
    let (a, b, ba, bb, _) = pair(&reg, SharedKey::default(), SharedKey::default());
    a.do_start(&bg()).await.unwrap();
    b.do_start(&bg()).await.unwrap();
    assert_eq!((ba.inits.load(Ordering::SeqCst), bb.inits.load(Ordering::SeqCst)), (1, 1));
    assert!(reg.is_empty());
    a.do_stop().await.unwrap();
    b.do_stop().await.unwrap();
    assert_eq!((ba.closes.load(Ordering::SeqCst), bb.closes.load(Ordering::SeqCst)), (1, 1));
}

// TestSharedToolSet_FailedStartIsRetriedByLaterReference
#[tokio::test]
async fn shared_failed_start_is_retried_by_later_reference() {
    let reg = SharedRegistry::new();
    let k = SharedKey::named("same");
    let (a, b, ba, bb, _) = pair(&reg, k.clone(), k);
    ba.init_err.store(true, Ordering::SeqCst);
    assert!(a.do_start(&bg()).await.is_err());
    assert!(reg.is_empty());
    b.do_start(&bg()).await.unwrap();
    assert_eq!(bb.inits.load(Ordering::SeqCst), 1);
    b.do_stop().await.unwrap();
    assert_eq!(bb.closes.load(Ordering::SeqCst), 1);
}

// TestSharedToolSet_ConcurrentStartsIndexOnce
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn shared_concurrent_starts_index_once() {
    let reg = SharedRegistry::new();
    let k = SharedKey::named("same");
    let mut backends = Vec::new();
    let mut handles = Vec::new();
    for _ in 0..16 {
        let (b, _) = counting();
        handles.push(SharedToolSet::new(reg.clone(), k.clone(), RagToolSet::new(Some(b.clone()), "knowledge")));
        backends.push(b);
    }
    let tasks: Vec<_> = handles
        .iter()
        .map(|h| {
            let h = h.clone();
            tokio::spawn(async move { h.do_start(&bg()).await.unwrap() })
        })
        .collect();
    for t in tasks {
        t.await.unwrap();
    }
    let inits: i32 = backends.iter().map(|b| b.inits.load(Ordering::SeqCst)).sum();
    assert_eq!(inits, 1);
    for h in &handles {
        h.do_stop().await.unwrap();
    }
    assert!(reg.is_empty());
}

// TestSharedToolSet_EventsReachEveryReference
#[tokio::test]
async fn shared_events_reach_every_reference() {
    let reg = SharedRegistry::new();
    let k = SharedKey::named("same");
    let (a, b, _, _, atx) = pair(&reg, k.clone(), k);
    let (ga_tx, mut ga) = mpsc::unbounded_channel();
    let (gb_tx, mut gb) = mpsc::unbounded_channel();
    a.set_event_callback(Some(Arc::new(move |e: &Event| {
        let _ = ga_tx.send(e.r#type);
    })));
    let _u = b.subscribe_events(Arc::new(move |e: &Event| {
        let _ = gb_tx.send(e.r#type);
    }));
    a.do_start(&bg()).await.unwrap();
    b.do_start(&bg()).await.unwrap();
    atx.send(Event::new(EventType::INDEXING_STARTED)).await.unwrap();
    for r in [&mut ga, &mut gb] {
        let got = tokio::time::timeout(Duration::from_secs(5), r.recv()).await.unwrap().unwrap();
        assert_eq!(got, EventType::INDEXING_STARTED);
    }
    a.do_stop().await.unwrap();
    b.do_stop().await.unwrap();
}

// TestSharedToolSet_QueriesUseSharedIndex
#[tokio::test]
async fn shared_queries_use_shared_index() {
    let reg = SharedRegistry::new();
    let k = SharedKey::named("same");
    let (a, b, ba, bb, _) = pair(&reg, k.clone(), k);
    a.do_start(&bg()).await.unwrap();
    b.do_start(&bg()).await.unwrap();
    call(b.as_ref(), r#"{"query":"hello"}"#).await.unwrap();
    assert_eq!(*ba.query.lock().unwrap(), "hello");
    assert!(bb.query.lock().unwrap().is_empty());
    a.do_stop().await.unwrap();
    b.do_stop().await.unwrap();
}

// TestSharedKeyFor
#[test]
fn shared_key_for_cases() {
    use ruagent_model::config::environment::MapEnvProvider;
    let rag_cfg = ruagent_config::latest::RAGConfig {
        docs: vec!["./docs".into()],
        ..Default::default()
    };
    let env: Arc<dyn ruagent_model::config::environment::Provider> = Arc::new(MapEnvProvider::new([("OPENAI_API_KEY", "a")]));
    let rc = |env: Arc<dyn ruagent_model::config::environment::Provider>| RuntimeConfig {
        env_provider: Some(env),
        ..Default::default()
    };
    let dir = tempfile::tempdir().unwrap();
    let d = dir.path().to_string_lossy().into_owned();
    let k1 = shared_key_for("knowledge", &rag_cfg, &d, &rc(env.clone())).unwrap();
    let k2 = shared_key_for("knowledge", &rag_cfg.clone(), &d, &rc(env.clone())).unwrap();
    assert_eq!(k1, k2, "identical inputs share");
    let other = shared_key_for("knowledge", &rag_cfg, &d, &rc(Arc::new(MapEnvProvider::new([("OPENAI_API_KEY", "a")])))).unwrap();
    assert_ne!(k1, other, "a different credential source never shares");
    assert_ne!(k1, shared_key_for("other", &rag_cfg, &d, &rc(env.clone())).unwrap());
    let d2 = tempfile::tempdir().unwrap();
    assert_ne!(k1, shared_key_for("knowledge", &rag_cfg, &d2.path().to_string_lossy(), &rc(env.clone())).unwrap());
    #[cfg(unix)]
    {
        // Keep the parent TempDir alive: a bare `tempdir().unwrap().path()`
        // drops (and deletes) the directory at the end of the statement.
        let link_dir = tempfile::tempdir().unwrap();
        let link = link_dir.path().join("link");
        std::os::unix::fs::symlink(dir.path(), &link).unwrap();
        assert_eq!(k1, shared_key_for("knowledge", &rag_cfg, &link.to_string_lossy(), &rc(env.clone())).unwrap());
    }
}

// TestSharedToolSet_ToolsDoesNotWaitForIndexing
#[tokio::test]
async fn shared_tools_does_not_wait_for_indexing() {
    let release = Arc::new(Notify::new());
    let r = release.clone();
    let b = StubBackend {
        initialize: Some(Box::new(move |_| {
            let r = r.clone();
            Box::pin(async move {
                r.notified().await;
                Ok(())
            })
        })),
        ..Default::default()
    };
    let b = Arc::new(b);
    let s = SharedToolSet::new(SharedRegistry::new(), SharedKey::named("same"), RagToolSet::new(Some(b.clone()), "knowledge"));
    let s2 = s.clone();
    let started = tokio::spawn(async move { s2.do_start(&bg()).await });
    while b.inits.load(Ordering::SeqCst) == 0 {
        tokio::task::yield_now().await;
    }
    tokio::time::timeout(Duration::from_secs(5), s.tools(&bg())).await.expect("Tools blocked while indexing").unwrap();
    release.notify_one();
    started.await.unwrap().unwrap();
    s.do_stop().await.unwrap();
}

// ---------------------------------------------------------------------------
// workspace_test.go

#[derive(Default)]
struct WorkspaceEmbedder {
    calls: AtomicI32,
}

#[async_trait]
impl ruagent_core::provider::Provider for WorkspaceEmbedder {
    fn id(&self) -> ruagent_core::provider::ModelId {
        ruagent_core::provider::ModelId::new("mock", "embedding")
    }
    fn as_embedding(&self) -> Option<&dyn ruagent_core::provider::EmbeddingProvider> {
        Some(self)
    }
    async fn create_chat_completion_stream(
        &self,
        _: &Context,
        _: &[ruagent_core::chat::Message],
        _: &[ruagent_core::tools::Tool],
    ) -> ruagent_core::Result<ruagent_core::provider::MessageStream> {
        Err(ruagent_core::Error::Provider("chat completions are not supported".into()))
    }
}

#[async_trait]
impl ruagent_core::provider::EmbeddingProvider for WorkspaceEmbedder {
    async fn create_embedding(&self, _: &Context, _: &str) -> ruagent_core::Result<ruagent_core::provider::EmbeddingResult> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        Ok(ruagent_core::provider::EmbeddingResult {
            embedding: vec![0.1, 0.2],
            total_tokens: 1,
            ..Default::default()
        })
    }
}

struct Source(Arc<WorkspaceEmbedder>);

#[async_trait]
impl crate::seams::ProviderSource for Source {
    async fn new_provider(
        &self,
        _: &Context,
        _: &ruagent_model::config::ModelConfig,
        _: Arc<dyn ruagent_model::config::environment::Provider>,
        _: &str,
        _: &crate::seams::Providers,
    ) -> crate::errors::Result<Arc<dyn ruagent_core::provider::Provider>> {
        Ok(self.0.clone())
    }
}

fn workspace_rc() -> (RuntimeConfig, Arc<WorkspaceEmbedder>) {
    let m = Arc::new(WorkspaceEmbedder::default());
    (
        RuntimeConfig {
            env_provider: Some(Arc::new(ruagent_model::config::environment::MapEnvProvider::default())),
            provider_registry: Some(Arc::new(Source(m.clone()))),
            models_dev_store: Some(Arc::new(crate::seams::MemoryModelStore::default())),
            ..Default::default()
        },
        m,
    )
}

fn rag_yaml(doc: &str, db: &str) -> ruagent_config::latest::RAGConfig {
    serde_yaml::from_str(&format!(
        "respect_vcs: false\ndocs: [{doc:?}]\nstrategies:\n  - type: chunked-embeddings\n    embedding_model: mock/embedding\n    vector_dimensions: 2\n    database: {db:?}\n"
    ))
    .unwrap()
}

// TestCreateToolSetWorkspacePaths
#[tokio::test]
async fn create_tool_set_workspace_paths() {
    struct Case {
        name: &'static str,
        working_dir: bool,
        strategy_docs: bool,
        absolute_docs: bool,
        absolute_db: bool,
    }
    let cases = [
        Case { name: "workspace shared docs", working_dir: true, strategy_docs: false, absolute_docs: false, absolute_db: false },
        Case { name: "workspace strategy docs", working_dir: true, strategy_docs: true, absolute_docs: false, absolute_db: false },
        Case { name: "parent fallback", working_dir: false, strategy_docs: false, absolute_docs: false, absolute_db: false },
        Case { name: "absolute docs", working_dir: true, strategy_docs: false, absolute_docs: true, absolute_db: false },
        Case { name: "absolute database", working_dir: true, strategy_docs: false, absolute_docs: false, absolute_db: true },
    ];
    for tc in cases {
        let (parent, workspace) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        std::fs::write(parent.path().join("note.md"), "parent document").unwrap();
        std::fs::write(workspace.path().join("note.md"), "workspace document").unwrap();
        let (mut rc, _) = workspace_rc();
        let mut base = parent.path().to_path_buf();
        if tc.working_dir {
            rc.working_dir = workspace.path().to_string_lossy().into_owned();
            base = workspace.path().to_path_buf();
        }
        let (mut doc, mut db) = ("note.md".to_string(), "rag.db".to_string());
        let (mut want_doc, mut want_db) = (base.join(&doc), base.join(&db));
        if tc.absolute_docs {
            doc = parent.path().join("note.md").to_string_lossy().into_owned();
            want_doc = doc.clone().into();
        }
        if tc.absolute_db {
            db = parent.path().join("rag.db").to_string_lossy().into_owned();
            want_db = db.clone().into();
        }
        let mut cfg = rag_yaml(&doc, &db);
        if tc.strategy_docs {
            cfg.strategies[0].docs = std::mem::take(&mut cfg.docs);
        }
        let toolset = ruagent_config::latest::Toolset {
            r#type: "rag".into(),
            name: "knowledge".into(),
            rag_config: Some(cfg.clone()),
            ..Default::default()
        };
        let rc = Arc::new(rc);
        let ts = creator(&bg(), &toolset, &parent.path().to_string_lossy(), &rc, "agent").await.unwrap();
        assert!(want_db.exists(), "{}: db at {}", tc.name, want_db.display());
        if want_db != parent.path().join("rag.db") {
            assert!(!parent.path().join("rag.db").exists(), "{}", tc.name);
        }
        let st = ruagent_core::tools::as_cap::<dyn ruagent_tools::capabilities::Startable>(&ts).unwrap();
        st.start(&bg()).await.unwrap();
        let r = call(ts.as_ref(), r#"{"query":"document"}"#).await.unwrap();
        assert!(!r.is_error, "{}", r.output);
        let m: Vec<QueryResult> = serde_json::from_str(&r.output).unwrap();
        assert_eq!(m.len(), 1, "{}", tc.name);
        assert_eq!(m[0].source_path, want_doc.to_string_lossy(), "{}", tc.name);
        assert_eq!(m[0].content, std::fs::read_to_string(&want_doc).unwrap());
        assert_eq!(cfg.strategies[0].database.as_string(), db, "the reusable config is not rewritten");
        st.stop(&bg()).await.unwrap();
    }
}

// TestCreateToolSetSharesOnlyWithinWorkspace
#[tokio::test]
async fn create_tool_set_shares_only_within_workspace() {
    for explicit in [true, false] {
        let (parent, workspace) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        let data = tempfile::tempdir().unwrap();
        std::fs::write(parent.path().join("note.md"), "parent document").unwrap();
        std::fs::write(workspace.path().join("note.md"), "workspace document").unwrap();
        let mut cfg = rag_yaml("note.md", "rag.db");
        if !explicit {
            // Default databases live under the data dir; keep it per test.
            cfg.strategies[0].database = Default::default();
            ruagent_support::paths::set_data_dir(data.path());
        }
        let (rc, model) = workspace_rc();
        let toolset = ruagent_config::latest::Toolset {
            name: "knowledge".into(),
            rag_config: Some(cfg),
            ..Default::default()
        };
        let mut refs = Vec::new();
        for wd in [parent.path(), workspace.path(), workspace.path()] {
            let mut r = rc.clone();
            r.working_dir = wd.to_string_lossy().into_owned();
            refs.push(create_tool_set(&bg(), &toolset, &parent.path().to_string_lossy(), &Arc::new(r)).await.unwrap());
        }
        assert_ne!(refs[0].key, refs[1].key, "parent and workspace indexes must not share");
        assert_eq!(refs[1].key, refs[2].key, "references within one workspace still share");
        for r in &refs {
            r.do_start(&bg()).await.unwrap();
        }
        let (e0, e1, e2) = (refs[0].current_entry().unwrap(), refs[1].current_entry().unwrap(), refs[2].current_entry().unwrap());
        assert!(!Arc::ptr_eq(&e0, &e1));
        assert!(Arc::ptr_eq(&e1, &e2));
        assert_eq!(model.calls.load(Ordering::SeqCst), 2, "one document indexed per workspace");
        for (i, r) in refs.iter().enumerate() {
            let target = r.target();
            let res = call(target.as_ref(), r#"{"query":"document"}"#).await.unwrap();
            let m: Vec<QueryResult> = serde_json::from_str(&res.output).unwrap();
            let want = if i == 0 { "parent document" } else { "workspace document" };
            assert_eq!(m[0].content, want);
        }
        for r in &refs {
            r.do_stop().await.unwrap();
        }
        if !explicit {
            ruagent_support::paths::set_data_dir("");
        }
    }
}
