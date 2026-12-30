//! Port of `tools/builtin/rag/rag.go`.

use std::any::{Any, TypeId};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use ruagent_core::tools::{Tool, ToolAnnotations, ToolCallResult, ToolSet};
use ruagent_core::Context;
use ruagent_tools::capabilities::{Instructable, Named, Startable, Subscribers, Unsubscribe};
use ruagent_tools::handler::new_handler;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use tokio::sync::mpsc;
use tokio::task::JoinHandle;
use tokio_util::sync::CancellationToken;

use crate::database::SearchResult;
use crate::errors::{into_core, is_cancelled, with_timeout, Deadline, Result};
use crate::fusion::desc;
use crate::manager::Manager;
use crate::types::{Event, EventCallback, EventForwarder, EventSubscriber, Usage};

/// Go `backend`: what the toolset needs from a RAG manager.
#[async_trait]
pub trait Backend: Send + Sync {
    async fn initialize(&self, ctx: &Context) -> Result<()>;
    async fn watch_files(&self, ctx: &Context) -> Result<()>;
    /// Go `Events()`; the receiver is handed back after Stop.
    fn take_events(&self) -> Option<mpsc::Receiver<Event>>;
    fn restore_events(&self, rx: mpsc::Receiver<Event>);
    async fn query(&self, ctx: &Context, query: &str) -> Result<(Vec<SearchResult>, Usage)>;
    fn description(&self) -> String;
    fn tool_instruction(&self) -> String;
    fn close(&self) -> Result<()>;
}

#[async_trait]
impl Backend for Manager {
    async fn initialize(&self, ctx: &Context) -> Result<()> {
        Manager::initialize(self, ctx).await
    }
    async fn watch_files(&self, ctx: &Context) -> Result<()> {
        Manager::watch_files(self, ctx).await
    }
    fn take_events(&self) -> Option<mpsc::Receiver<Event>> {
        Manager::take_events(self)
    }
    fn restore_events(&self, rx: mpsc::Receiver<Event>) {
        Manager::restore_events(self, rx)
    }
    async fn query(&self, ctx: &Context, query: &str) -> Result<(Vec<SearchResult>, Usage)> {
        Manager::query(self, ctx, query).await
    }
    fn description(&self) -> String {
        Manager::description(self).to_string()
    }
    fn tool_instruction(&self) -> String {
        Manager::tool_instruction(self).to_string()
    }
    fn close(&self) -> Result<()> {
        Manager::close(self)
    }
}

/// Go `queryResult`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct QueryResult {
    pub source_path: String,
    pub content: String,
    pub similarity: f64,
    pub chunk_index: i64,
}

#[derive(Deserialize)]
struct QueryArgs {
    #[serde(default)]
    query: String,
}

#[derive(Default)]
struct Run {
    cancel: Option<CancellationToken>,
    watcher: Option<JoinHandle<()>>,
    forwarder: Option<JoinHandle<Option<mpsc::Receiver<Event>>>>,
}

/// Go `ToolSet`: document querying for one RAG source.
pub struct RagToolSet {
    manager: Option<Arc<dyn Backend>>,
    tool_name: String,
    subscribers: Arc<Subscribers<Event>>,
    /// Bounds one Initialize run started by Start; zero = unbounded.
    indexing_timeout: Duration,
    run: Mutex<Run>,
    legacy: Mutex<Option<Unsubscribe>>,
}

const MAX_RESULTS: usize = 10;

impl RagToolSet {
    /// Go `New`.
    pub fn new(manager: Option<Arc<dyn Backend>>, tool_name: &str) -> Self {
        Self {
            manager,
            tool_name: tool_name.into(),
            subscribers: Arc::new(Subscribers::default()),
            indexing_timeout: Duration::ZERO,
            run: Mutex::new(Run::default()),
            legacy: Mutex::new(None),
        }
    }

    /// Go `WithIndexingTimeout`: bounds Initialize independently of the
    /// caller's start-wait budget. Zero means unbounded.
    pub fn with_indexing_timeout(mut self, d: Duration) -> Self {
        self.indexing_timeout = d;
        self
    }

    pub fn name(&self) -> &str {
        &self.tool_name
    }

    #[cfg(test)]
    pub(crate) fn has_manager(&self) -> bool {
        self.manager.is_some()
    }

    pub fn subscribe(&self, cb: EventCallback) -> Unsubscribe {
        self.subscribers.subscribe(Some(cb))
    }

    pub fn set_callback(&self, cb: Option<EventCallback>) {
        let mut g = self.legacy.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(u) = g.take() {
            u();
        }
        *g = Some(self.subscribers.subscribe(cb));
    }

    /// Go `Start`: indexes, then watches files. Indexing and watching are
    /// detached from the caller's cancellation (only Stop and the indexing
    /// timeout end them) but keep its values.
    pub async fn do_start(&self, ctx: &Context) -> Result<()> {
        let Some(m) = self.manager.clone() else {
            return Ok(());
        };
        let watch_ctx = ctx.without_cancel();
        let forwarder = m.take_events().map(|rx| {
            let (subs, wctx) = (self.subscribers.clone(), watch_ctx.clone());
            tokio::spawn(forward_events(wctx, rx, subs))
        });
        {
            let mut run = self.run.lock().unwrap_or_else(|e| e.into_inner());
            run.cancel = Some(watch_ctx.cancel.clone());
            run.forwarder = forwarder;
        }
        let (init_ctx, _guard) = if self.indexing_timeout > Duration::ZERO {
            let (c, g) = with_timeout(&watch_ctx, self.indexing_timeout);
            (c, Some(g))
        } else {
            (watch_ctx.clone(), None)
        };
        if let Err(e) = m.initialize(&init_ctx).await {
            watch_ctx.cancel.cancel();
            self.join().await;
            if init_ctx.value::<Deadline>().is_some_and(Deadline::fired) {
                let t = ruagent_config::GoDuration(self.indexing_timeout.as_nanos() as i64);
                tracing::warn!(tool = %self.tool_name, indexing_timeout = %t,
                    "RAG indexing exceeded indexing_timeout; progress is saved and resumes on the next start");
                return Err(crate::wrapf!(
                    e,
                    "RAG manager {:?}: indexing exceeded indexing_timeout ({t}); progress is saved and resumes on the next start",
                    self.tool_name
                ));
            }
            return Err(crate::wrapf!(
                e,
                "failed to initialize RAG manager {:?}",
                self.tool_name
            ));
        }
        let name = self.tool_name.clone();
        let watcher = tokio::spawn(async move {
            if let Err(e) = m.watch_files(&watch_ctx).await {
                if !is_cancelled(&e) {
                    tracing::error!(tool = %name, error = %e, "Failed to start RAG file watcher");
                }
            }
        });
        self.run.lock().unwrap_or_else(|e| e.into_inner()).watcher = Some(watcher);
        Ok(())
    }

    /// Cancels and joins background work; the event receiver goes back to
    /// the manager so a later Start can forward again.
    async fn join(&self) {
        let (cancel, watcher, forwarder) = {
            let mut run = self.run.lock().unwrap_or_else(|e| e.into_inner());
            (run.cancel.take(), run.watcher.take(), run.forwarder.take())
        };
        if let Some(c) = cancel {
            c.cancel();
        }
        if let Some(w) = watcher {
            let _ = w.await;
        }
        if let Some(f) = forwarder {
            if let (Ok(Some(rx)), Some(m)) = (f.await, &self.manager) {
                m.restore_events(rx);
            }
        }
    }

    /// Go `Stop`: joins the watcher before closing the manager.
    pub async fn do_stop(&self) -> Result<()> {
        let Some(m) = &self.manager else {
            return Ok(());
        };
        self.join().await;
        m.close()
    }

    pub fn instructions_text(&self) -> String {
        if let Some(m) = &self.manager {
            let i = m.tool_instruction();
            if !i.is_empty() {
                return i;
            }
        }
        format!(
            "Search documents in {} to find relevant code or documentation. Provide a clear search query describing what you need.",
            self.tool_name
        )
    }

    /// Go `handleQueryRAG`.
    pub(crate) async fn handle_query_rag(
        manager: Option<&Arc<dyn Backend>>,
        tool_name: &str,
        ctx: &Context,
        query: &str,
    ) -> ruagent_core::Result<ToolCallResult> {
        if query.is_empty() {
            return Err(ruagent_core::Error::Other(anyhow::anyhow!(
                "query cannot be empty"
            )));
        }
        let m = manager.ok_or_else(|| {
            ruagent_core::Error::Other(anyhow::anyhow!("RAG query failed: no manager"))
        })?;
        let (results, usage) = m
            .query(ctx, query)
            .await
            .map_err(|e| into_core(crate::wrapf!(e, "RAG query failed")))?;
        if usage.total_tokens > 0 || usage.cost > 0.0 {
            // Strategies without a model ID (e.g. BM25) report under the tool name.
            let model = if usage.model_id.is_empty() {
                tool_name
            } else {
                usage.model_id.as_str()
            };
            ruagent_platform::telemetry::record_token_usage(
                ctx,
                model,
                usage.total_tokens,
                0,
                usage.cost,
            );
        }
        let mut out: Vec<QueryResult> = results
            .into_iter()
            .map(|r| QueryResult {
                source_path: r.document.source_path,
                content: r.document.content,
                similarity: r.similarity,
                chunk_index: r.document.chunk_index,
            })
            .collect();
        out.sort_by(|a, b| desc(a.similarity, b.similarity));
        out.truncate(MAX_RESULTS);
        Ok(ToolCallResult::success(serde_json::to_string(&out)?))
    }

    pub(crate) fn tool_list(&self) -> Vec<Tool> {
        let mut description = self
            .manager
            .as_ref()
            .map(|m| m.description())
            .unwrap_or_default();
        if description.is_empty() {
            description = format!(
                "Search project documents from {} to find relevant code or documentation. Provide a natural language query describing what you need. Returns the most relevant document chunks with file paths.",
                self.tool_name
            );
        }
        let params = parameters_schema();
        let manager = self.manager.clone();
        let tool_name = self.tool_name.clone();
        let handler = new_handler(params.clone(), move |ctx: Context, args: QueryArgs| {
            let (manager, tool_name) = (manager.clone(), tool_name.clone());
            async move {
                RagToolSet::handle_query_rag(manager.as_ref(), &tool_name, &ctx, &args.query).await
            }
        });
        vec![Tool {
            name: self.tool_name.clone(),
            category: "knowledge".into(),
            description,
            parameters: params,
            output_schema: output_schema(),
            handler: Some(handler),
            annotations: ToolAnnotations {
                read_only_hint: Some(true),
                title: format!("Query {}", self.tool_name),
                ..Default::default()
            },
            ..Default::default()
        }]
    }
}

fn parameters_schema() -> Value {
    json!({
        "type": "object",
        "properties": {"query": {"type": "string", "description": "Search query"}},
        "additionalProperties": false,
        "required": ["query"]
    })
}

fn output_schema() -> Value {
    json!({
        "type": "array",
        "items": {
            "type": "object",
            "properties": {
                "source_path": {"type": "string", "description": "Path to the source document"},
                "content": {"type": "string", "description": "Relevant document chunk content"},
                "similarity": {"type": "number", "description": "Similarity score (0-1)"},
                "chunk_index": {"type": "integer", "description": "Index of the chunk within the source document"}
            },
            "additionalProperties": false,
            "required": ["source_path", "content", "similarity", "chunk_index"]
        }
    })
}

async fn forward_events(
    ctx: Context,
    mut rx: mpsc::Receiver<Event>,
    subs: Arc<Subscribers<Event>>,
) -> Option<mpsc::Receiver<Event>> {
    loop {
        tokio::select! {
            _ = ctx.cancelled() => return Some(rx),
            ev = rx.recv() => match ev {
                Some(ev) => subs.notify(&ev),
                None => return None,
            },
        }
    }
}

#[async_trait]
impl ToolSet for RagToolSet {
    async fn tools(&self, _: &Context) -> ruagent_core::Result<Vec<Tool>> {
        Ok(self.tool_list())
    }

    fn provide(self: Arc<Self>, cap: TypeId) -> Option<Box<dyn Any + Send + Sync>> {
        ruagent_tools::provide_caps!(
            self,
            cap,
            dyn Startable,
            dyn Instructable,
            dyn Named,
            dyn EventForwarder,
            dyn EventSubscriber,
            Self
        )
    }
}

#[async_trait]
impl Startable for RagToolSet {
    async fn start(&self, ctx: &Context) -> ruagent_core::Result<()> {
        self.do_start(ctx).await.map_err(into_core)
    }
    async fn stop(&self, _: &Context) -> ruagent_core::Result<()> {
        self.do_stop().await.map_err(into_core)
    }
}

impl Instructable for RagToolSet {
    fn instructions(&self) -> String {
        self.instructions_text()
    }
}

impl Named for RagToolSet {
    fn name(&self) -> String {
        self.tool_name.clone()
    }
}

impl EventForwarder for RagToolSet {
    fn name(&self) -> String {
        self.tool_name.clone()
    }
    fn set_event_callback(&self, callback: Option<EventCallback>) {
        self.set_callback(callback)
    }
}

impl EventSubscriber for RagToolSet {
    fn name(&self) -> String {
        self.tool_name.clone()
    }
    fn subscribe_events(&self, callback: EventCallback) -> Unsubscribe {
        self.subscribe(callback)
    }
}
