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
