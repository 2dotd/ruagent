//! Shared fixtures for the manager/route tests: Go's `fakeRuntime` family
//! (session_manager_test.go:46) folded into one configurable runtime, plus
//! router request helpers.

use std::sync::atomic::{AtomicI32, Ordering};
use std::sync::{Arc, Mutex, RwLock};
use std::time::Duration;

use async_trait::async_trait;
use axum::body::Body;
use axum::http::{Request, StatusCode};
use axum::Router;
use futures::StreamExt;
use ruagent_configload::config::{RuntimeConfig, Sources};
use ruagent_core::tools::Tool;
use ruagent_core::{Context, Result};
use ruagent_runtime::runtime::modelcatalog::ModelChoice;
use ruagent_runtime::runtime::{
    CurrentAgentInfo, ElicitationAction, Event, EventSink, QueueStatus, QueuedMessage,
    ResumeRequest, Runtime,
};
use ruagent_runtime::session::store::{InMemorySessionStore, Store};
use ruagent_runtime::session::{Message, Session, SharedSession};
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;
use tower::ServiceExt;

use crate::seams::ServerRuntime;
use crate::session_manager::{new_session_manager, ActiveRuntimes, SessionManager};

/// Go `fakeRuntime` + `recordingFollowUpRuntime` + `queueStatusRuntime` +
/// `resumeRecordingRuntime` + `elicitationRecordingRuntime`.
#[derive(Default)]
pub(crate) struct TestRuntime {
    /// Go `release`: when set, the stream stays open until it is cancelled
    /// or the stream ctx ends; when unset the stream ends at once.
    pub(crate) release: Option<CancellationToken>,
    /// Events the stream emits before waiting on `release`.
    pub(crate) events: Mutex<Vec<Event>>,
    pub(crate) concurrent: Arc<AtomicI32>,
    pub(crate) max_concurrent: Arc<AtomicI32>,
    pub(crate) follow_ups: Mutex<Vec<String>>,
    pub(crate) steers: Mutex<Vec<String>>,
    pub(crate) resumes: Mutex<Vec<ResumeRequest>>,
    pub(crate) elicitations: Mutex<Vec<(ElicitationAction, String)>>,
    pub(crate) queue: Option<QueueStatus>,
    pub(crate) runs: AtomicI32,
    /// Go `modelSwitchingRuntime`: `Some` enables model switching with
    /// these picker choices.
    pub(crate) models: Option<Vec<ModelChoice>>,
    pub(crate) overrides: Mutex<std::collections::BTreeMap<String, String>>,
}

impl TestRuntime {
    pub(crate) fn with_release(release: CancellationToken) -> Self {
        Self {
            release: Some(release),
            ..Self::default()
        }
    }
}

#[async_trait]
impl Runtime for TestRuntime {
    fn current_agent_info(&self, _ctx: &Context) -> CurrentAgentInfo {
        CurrentAgentInfo::default()
    }
    fn current_agent_name(&self, _ctx: &Context) -> String {
        "root".to_string()
    }
    fn set_current_agent(&self, _ctx: &Context, _agent_name: &str) -> Result<()> {
        Ok(())
    }
    async fn current_agent_tools(&self, _ctx: &Context) -> Result<Vec<Tool>> {
        Ok(Vec::new())
    }
    async fn restart_toolset(&self, _ctx: &Context, _name: &str) -> Result<()> {
        Ok(())
    }
    async fn emit_startup_info(&self, _ctx: &Context, _sess: &SharedSession, _events: &EventSink) {}
    fn emit_agent_info(&self, _ctx: &Context, _events: &EventSink) {}
    fn reset_startup_info(&self) {}
    fn run_stream(&self, ctx: &Context, _sess: SharedSession) -> mpsc::UnboundedReceiver<Event> {
        self.runs.fetch_add(1, Ordering::SeqCst);
        let cur = self.concurrent.fetch_add(1, Ordering::SeqCst) + 1;
        self.max_concurrent.fetch_max(cur, Ordering::SeqCst);
        let (tx, rx) = mpsc::unbounded_channel();
        let events = std::mem::take(&mut *self.events.lock().unwrap());
        let release = self.release.clone();
        let concurrent = Arc::clone(&self.concurrent);
        let ctx = ctx.clone();
        tokio::spawn(async move {
            for ev in events {
                let _ = tx.send(ev);
            }
            if let Some(release) = release {
                tokio::select! {
                    _ = release.cancelled() => {}
                    _ = ctx.cancelled() => {}
                }
            }
            concurrent.fetch_sub(1, Ordering::SeqCst);
            drop(tx);
        });
        rx
    }
    async fn run(&self, _ctx: &Context, _sess: SharedSession) -> Result<Vec<Message>> {
        Ok(Vec::new())
    }
    fn resume(&self, _ctx: &Context, req: ResumeRequest) {
        self.resumes.lock().unwrap().push(req);
    }
    fn resume_elicitation(
        &self,
        _ctx: &Context,
        action: ElicitationAction,
        _content: serde_json::Map<String, serde_json::Value>,
        elicitation_id: Option<&str>,
    ) -> Result<()> {
        self.elicitations
            .lock()
            .unwrap()
            .push((action, elicitation_id.unwrap_or_default().to_string()));
        Ok(())
    }
    fn session_store(&self) -> Arc<dyn Store> {
        Arc::new(InMemorySessionStore::new())
    }
    async fn summarize(
        &self,
        _ctx: &Context,
        _sess: &SharedSession,
        _additional_prompt: &str,
        _events: &EventSink,
    ) {
    }
    async fn update_session_title(
        &self,
        _ctx: &Context,
        _sess: &SharedSession,
        _title: &str,
    ) -> Result<()> {
        Ok(())
    }
    fn close(&self) -> Result<()> {
        Ok(())
    }
    fn steer(&self, _ctx: &Context, msg: QueuedMessage) -> Result<()> {
        self.steers.lock().unwrap().push(msg.content);
        Ok(())
    }
    fn follow_up(&self, _ctx: &Context, msg: QueuedMessage) -> Result<()> {
        self.follow_ups.lock().unwrap().push(msg.content);
        Ok(())
    }
    fn supports_model_switching(&self) -> bool {
        self.models.is_some()
    }
    fn available_models(&self, _ctx: &Context) -> Vec<ModelChoice> {
        self.models.clone().unwrap_or_default()
    }
    fn set_agent_model(&self, _ctx: &Context, agent_name: &str, model_ref: &str) -> Result<()> {
        let mut o = self.overrides.lock().unwrap();
        if model_ref.is_empty() {
            o.remove(agent_name);
        } else {
            o.insert(agent_name.to_string(), model_ref.to_string());
        }
        Ok(())
    }
    fn queue_status(&self) -> QueueStatus {
        self.queue.unwrap_or_default()
    }
}

impl ServerRuntime for TestRuntime {}

pub(crate) fn shared(sess: Session) -> SharedSession {
    Arc::new(RwLock::new(sess))
}

/// Go `NewSessionManager(ctx, config.Sources{}, store, 0, &config.RuntimeConfig{})`.
pub(crate) async fn manager(store: Arc<InMemorySessionStore>) -> Arc<SessionManager> {
    manager_with_sources(store, Sources::new()).await
}

pub(crate) async fn manager_with_sources(
    store: Arc<InMemorySessionStore>,
    sources: Sources,
) -> Arc<SessionManager> {
    new_session_manager(
        &Context::background(),
        sources,
        store,
        Duration::from_secs(0),
        RuntimeConfig::default(),
        Vec::new(),
    )
    .await
}

/// Go `newTestSessionManager` (session_manager_test.go:142): stores `sess`
/// and pre-registers `rt` so RunSession skips agent loading.
pub(crate) async fn new_test_session_manager(
    sess: &SharedSession,
    rt: Arc<dyn ServerRuntime>,
) -> (Arc<SessionManager>, Arc<InMemorySessionStore>) {
    let store = Arc::new(InMemorySessionStore::new());
    let snapshot = sess.read().unwrap().clone();
    store.add_session(&snapshot).await.unwrap();
    let sm = manager(Arc::clone(&store)).await;
    sm.runtime_sessions.store(
        snapshot.id.clone(),
        ActiveRuntimes::new(rt, None, None, None, Some(Arc::clone(sess))),
    );
    (sm, store)
}

pub(crate) fn request(method: &str, path: &str) -> Request<Body> {
    Request::builder()
        .method(method)
        .uri(format!("http://localhost:8080{path}"))
        .header(axum::http::header::HOST, "localhost:8080")
        .body(Body::empty())
        .unwrap()
}

pub(crate) fn json_request(method: &str, path: &str, body: serde_json::Value) -> Request<Body> {
    Request::builder()
        .method(method)
        .uri(format!("http://localhost:8080{path}"))
        .header(axum::http::header::HOST, "localhost:8080")
        .header(axum::http::header::CONTENT_TYPE, "application/json")
        .body(Body::from(body.to_string()))
        .unwrap()
}

/// Sends a request and returns status + full body.
pub(crate) async fn send(router: &Router, req: Request<Body>) -> (StatusCode, String) {
    let res = router.clone().oneshot(req).await.unwrap();
    let status = res.status();
    let bytes = axum::body::to_bytes(res.into_body(), 64 << 20)
        .await
        .unwrap();
    (status, String::from_utf8_lossy(&bytes).into_owned())
}

/// Go `readSSE` (server_attached_test.go): reads `n` `data:` payloads from
/// an SSE body, returning each payload's preceding `id:` (or "") and the
/// parsed JSON.
pub(crate) struct SseReader {
    stream: axum::body::BodyDataStream,
    buf: String,
}

impl SseReader {
    pub(crate) fn new(body: Body) -> Self {
        Self {
            stream: body.into_data_stream(),
            buf: String::new(),
        }
    }

    /// Next full line (without the trailing newline); panics after 10s.
    pub(crate) async fn line(&mut self) -> String {
        loop {
            if let Some(pos) = self.buf.find('\n') {
                let line = self.buf[..pos].to_string();
                self.buf.drain(..=pos);
                return line;
            }
            let chunk = tokio::time::timeout(Duration::from_secs(10), self.stream.next())
                .await
                .expect("SSE read timed out")
                .expect("SSE stream ended")
                .expect("SSE body error");
            self.buf.push_str(&String::from_utf8_lossy(&chunk));
        }
    }

    pub(crate) async fn read(&mut self, n: usize) -> Vec<(String, serde_json::Value)> {
        let mut out = Vec::new();
        let mut pending = String::new();
        while out.len() < n {
            let line = self.line().await;
            if let Some(id) = line.strip_prefix("id: ") {
                pending = id.trim().to_string();
            } else if let Some(data) = line.strip_prefix("data: ") {
                out.push((
                    std::mem::take(&mut pending),
                    serde_json::from_str(data).unwrap(),
                ));
            }
        }
        out
    }
}

/// Go's channel-fed event source: captures the log's send function, then
/// waits until the pump ctx ends.
pub(crate) fn capturing_source(
    slot: Arc<Mutex<Option<crate::session_manager::SendFn>>>,
) -> crate::session_manager::EventSource {
    Arc::new(move |ctx: Context, send| {
        *slot.lock().unwrap() = Some(send);
        Box::pin(async move { ctx.cancel.cancelled().await })
    })
}

/// A labelled event for event-log tests (Go appends `map{"type": name}`;
/// the Rust log is typed, so the label rides in a warning's message).
pub(crate) fn labelled(name: &str) -> Event {
    Event::warning(name, "")
}

/// The label of an SSE payload: a warning's message, else its type.
pub(crate) fn label(v: &serde_json::Value) -> String {
    if v["type"] == "warning" {
        v["message"].as_str().unwrap_or_default().to_string()
    } else {
        v["type"].as_str().unwrap_or_default().to_string()
    }
}
