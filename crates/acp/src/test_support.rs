//! Shared test fixtures for the Agent-layer ports (Go test helpers that
//! several `*_test.go` files share).

use std::sync::Mutex;

use async_trait::async_trait;
use ruagent_core::{Error as CoreError, Result};
use ruagent_runtime::session::store::{InMemorySessionStore, Store, Summary};
use ruagent_runtime::session::{
    Error as SessionError, Evaluation, Item, Message, Session, Termination,
};
use serde_json::{json, Value};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader, BufWriter, DuplexStream};

/// Go `summariesOnlyStore` (list_test.go:26-43): summaries come from the
/// configured list (or error); history loads panic. Writes delegate to an
/// in-memory store, mirroring Go's embedded `session.Store`.
#[derive(Default)]
pub(crate) struct SummariesOnlyStore {
    pub summaries: Mutex<Vec<Summary>>,
    pub err: Option<String>,
    inner: InMemorySessionStore,
}

impl SummariesOnlyStore {
    pub fn new(summaries: Vec<Summary>) -> Self {
        Self {
            summaries: Mutex::new(summaries),
            ..Default::default()
        }
    }

    pub fn failing(err: &str) -> Self {
        Self {
            err: Some(err.to_string()),
            ..Default::default()
        }
    }
}

#[async_trait]
impl Store for SummariesOnlyStore {
    async fn add_session(&self, s: &Session) -> Result<()> {
        self.inner.add_session(s).await
    }
    async fn get_session(&self, _: &str) -> Result<Session> {
        panic!("listing must not load histories")
    }
    async fn get_sessions(&self) -> Result<Vec<Session>> {
        panic!("listing must not load histories")
    }
    async fn get_session_summaries(&self) -> Result<Vec<Summary>> {
        if let Some(err) = &self.err {
            return Err(CoreError::Other(anyhow::anyhow!("{err}")));
        }
        Ok(self.summaries.lock().unwrap().clone())
    }
    async fn delete_session(&self, id: &str) -> Result<()> {
        self.inner.delete_session(id).await
    }
    async fn update_session(&self, s: &Session) -> Result<()> {
        self.inner.update_session(s).await
    }
    async fn set_session_starred(&self, id: &str, starred: bool) -> Result<()> {
        self.inner.set_session_starred(id, starred).await
    }
    async fn add_message(&self, session_id: &str, msg: &Message) -> Result<i64> {
        self.inner.add_message(session_id, msg).await
    }
    async fn update_message(&self, session_id: &str, message_id: i64, msg: &Message) -> Result<()> {
        self.inner.update_message(session_id, message_id, msg).await
    }
    async fn add_sub_session(&self, parent_id: &str, sub: &Session) -> Result<()> {
        self.inner.add_sub_session(parent_id, sub).await
    }
    async fn add_summary(&self, session_id: &str, item: &Item) -> Result<()> {
        self.inner.add_summary(session_id, item).await
    }
    async fn persist_compaction(
        &self,
        s: &Session,
        input: i64,
        output: i64,
        item: &Item,
    ) -> Result<()> {
        self.inner.persist_compaction(s, input, output, item).await
    }
    async fn add_error(&self, session_id: &str, e: &SessionError) -> Result<()> {
        self.inner.add_error(session_id, e).await
    }
    async fn add_termination(&self, session_id: &str, t: &Termination) -> Result<()> {
        self.inner.add_termination(session_id, t).await
    }
    async fn add_evaluation(&self, session_id: &str, e: &Evaluation) -> Result<()> {
        self.inner.add_evaluation(session_id, e).await
    }
    async fn update_session_tokens(
        &self,
        session_id: &str,
        input: i64,
        output: i64,
        cost: f64,
    ) -> Result<()> {
        self.inner
            .update_session_tokens(session_id, input, output, cost)
            .await
    }
    async fn update_session_title(&self, session_id: &str, title: &str) -> Result<()> {
        self.inner.update_session_title(session_id, title).await
    }
}

/// Bounded wait for one outbound line.
pub(crate) const LINE_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(10);

/// Write one JSON-RPC request line (Go `json.NewEncoder(send).Encode`).
pub(crate) async fn send_request(
    writer: &mut BufWriter<DuplexStream>,
    id: i64,
    method: &str,
    params: Value,
) {
    let line = json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params});
    writer
        .write_all(format!("{line}\n").as_bytes())
        .await
        .expect("write request");
    writer.flush().await.expect("flush request");
}

/// Read one outbound line as JSON.
pub(crate) async fn read_message(reader: &mut BufReader<DuplexStream>) -> Value {
    let mut buf = Vec::new();
    let n = tokio::time::timeout(LINE_TIMEOUT, reader.read_until(b'\n', &mut buf))
        .await
        .expect("outbound line within timeout")
        .expect("read error");
    assert_ne!(n, 0, "connection closed before a line arrived");
    serde_json::from_slice(&buf).expect("valid JSON-RPC line")
}

/// Skip notifications until the response with `id` arrives.
pub(crate) async fn next_response(reader: &mut BufReader<DuplexStream>, id: i64) -> Value {
    loop {
        let msg = read_message(reader).await;
        if msg.get("id").and_then(Value::as_i64) == Some(id) && msg.get("method").is_none() {
            return msg;
        }
    }
}

/// A one-shot gate usable from async code and from blocking code (Go's
/// `close(ch)` / `<-ch` on a `chan struct{}`).
#[derive(Default)]
pub(crate) struct Latch {
    open: Mutex<bool>,
    cv: std::sync::Condvar,
    notify: tokio::sync::Notify,
}

impl Latch {
    pub fn new() -> std::sync::Arc<Self> {
        std::sync::Arc::new(Self::default())
    }

    /// Go `close(ch)`.
    pub fn open(&self) {
        *self.open.lock().unwrap() = true;
        self.cv.notify_all();
        self.notify.notify_waiters();
    }

    pub fn is_open(&self) -> bool {
        *self.open.lock().unwrap()
    }

    /// Go `<-ch` from async code, bounded by [`LINE_TIMEOUT`].
    pub async fn wait(&self) {
        tokio::time::timeout(LINE_TIMEOUT, async {
            loop {
                let notified = self.notify.notified();
                tokio::pin!(notified);
                notified.as_mut().enable();
                if self.is_open() {
                    return;
                }
                notified.await;
            }
        })
        .await
        .expect("latch opened within timeout");
    }

    /// Go `<-ch` from a blocking context (sync trait methods).
    pub fn wait_blocking(&self) {
        let guard = self.open.lock().unwrap();
        let (_guard, timeout) = self
            .cv
            .wait_timeout_while(guard, LINE_TIMEOUT, |open| !*open)
            .unwrap();
        assert!(!timeout.timed_out(), "latch opened within timeout");
    }
}

/// Go `deletionStore` (delete_test.go:38-58): counts `DeleteSession`
/// calls, optionally parks the first one (`started` opens, then it waits
/// for `release`) and can fail it.
pub(crate) struct DeletionStore {
    pub inner: std::sync::Arc<dyn Store>,
    pub started: Option<std::sync::Arc<Latch>>,
    pub release: Option<std::sync::Arc<Latch>>,
    pub calls: std::sync::atomic::AtomicI32,
    pub failure: Mutex<Option<String>>,
    /// Go `failingConfigStore` (configuration_test.go:131): fail
    /// `UpdateSession` with this message.
    pub update_failure: Mutex<Option<String>>,
    /// Go `blockedConfigStore` (configuration_test.go:216): `UpdateSession`
    /// opens the first latch, then waits on the second.
    pub update_gate: Option<(std::sync::Arc<Latch>, std::sync::Arc<Latch>)>,
}

impl DeletionStore {
    pub fn new(inner: std::sync::Arc<dyn Store>) -> Self {
        Self {
            inner,
            started: None,
            release: None,
            calls: Default::default(),
            failure: Mutex::new(None),
            update_failure: Mutex::new(None),
            update_gate: None,
        }
    }

    /// The parked variant: `(store, started, release)`.
    pub fn gated(inner: std::sync::Arc<dyn Store>) -> Self {
        Self {
            started: Some(Latch::new()),
            release: Some(Latch::new()),
            ..Self::new(inner)
        }
    }

    pub fn calls(&self) -> i32 {
        self.calls.load(std::sync::atomic::Ordering::SeqCst)
    }
}

#[async_trait]
impl Store for DeletionStore {
    async fn add_session(&self, s: &Session) -> Result<()> {
        self.inner.add_session(s).await
    }
    async fn get_session(&self, id: &str) -> Result<Session> {
        self.inner.get_session(id).await
    }
    async fn get_sessions(&self) -> Result<Vec<Session>> {
        self.inner.get_sessions().await
    }
    async fn get_session_summaries(&self) -> Result<Vec<Summary>> {
        self.inner.get_session_summaries().await
    }
    async fn delete_session(&self, id: &str) -> Result<()> {
        self.calls.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        if let (Some(started), Some(release)) = (&self.started, &self.release) {
            started.open();
            release.wait().await;
        }
        if let Some(err) = self.failure.lock().unwrap().clone() {
            return Err(CoreError::Other(anyhow::anyhow!("{err}")));
        }
        self.inner.delete_session(id).await
    }
    async fn update_session(&self, s: &Session) -> Result<()> {
        if let Some((entered, release)) = &self.update_gate {
            entered.open();
            release.wait().await;
        }
        if let Some(err) = self.update_failure.lock().unwrap().clone() {
            return Err(CoreError::Other(anyhow::anyhow!("{err}")));
        }
        self.inner.update_session(s).await
    }
    async fn set_session_starred(&self, id: &str, starred: bool) -> Result<()> {
        self.inner.set_session_starred(id, starred).await
    }
    async fn add_message(&self, session_id: &str, msg: &Message) -> Result<i64> {
        self.inner.add_message(session_id, msg).await
    }
    async fn update_message(&self, session_id: &str, message_id: i64, msg: &Message) -> Result<()> {
        self.inner.update_message(session_id, message_id, msg).await
    }
    async fn add_sub_session(&self, parent_id: &str, sub: &Session) -> Result<()> {
        self.inner.add_sub_session(parent_id, sub).await
    }
    async fn add_summary(&self, session_id: &str, item: &Item) -> Result<()> {
        self.inner.add_summary(session_id, item).await
    }
    async fn persist_compaction(
        &self,
        s: &Session,
        input: i64,
        output: i64,
        item: &Item,
    ) -> Result<()> {
        self.inner.persist_compaction(s, input, output, item).await
    }
    async fn add_error(&self, session_id: &str, e: &SessionError) -> Result<()> {
        self.inner.add_error(session_id, e).await
    }
    async fn add_termination(&self, session_id: &str, t: &Termination) -> Result<()> {
        self.inner.add_termination(session_id, t).await
    }
    async fn add_evaluation(&self, session_id: &str, e: &Evaluation) -> Result<()> {
        self.inner.add_evaluation(session_id, e).await
    }
    async fn update_session_tokens(
        &self,
        session_id: &str,
        input: i64,
        output: i64,
        cost: f64,
    ) -> Result<()> {
        self.inner
            .update_session_tokens(session_id, input, output, cost)
            .await
    }
    async fn update_session_title(&self, session_id: &str, title: &str) -> Result<()> {
        self.inner.update_session_title(session_id, title).await
    }
    async fn get_session_by_origin(&self, id: &str, origin: &str) -> Result<Session> {
        self.inner.get_session_by_origin(id, origin).await
    }
    async fn update_title_state(
        &self,
        id: &str,
        origin: &str,
        change: ruagent_runtime::session::title::TitleChange,
    ) -> Result<(ruagent_runtime::session::TitleState, bool)> {
        self.inner.update_title_state(id, origin, change).await
    }
}
