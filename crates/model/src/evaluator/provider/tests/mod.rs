//! Shared helpers for the evaluator provider tests, ported from the
//! package-level helpers of Go `provider_test.go` / `typesafe_test.go`.

mod endpoint;
mod gateway;
mod google;
mod openai;
mod provider;
mod typesafe;
mod usage;

// `pub(super)`: visible here and to the sibling test modules via `super::`.
use super::usage::reported_google_usage;
use super::usage::reported_openai_usage;
pub(crate) use super::{
    new_backend, Backend, DEFAULT_BASE_URL, DEFAULT_TIMEOUT, GOOGLE_BASE_URL, GOOGLE_SUM_TOLERANCE,
    MAX_RESPONSE_BYTES, OPENAI_BASE_URL,
};

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use ruagent_config::latest::EvaluatorConfig;
use ruagent_core::Context;
use ruagent_platform::environment::{MapEnvProvider, NoEnvProvider, Provider as EnvProvider};
use ruagent_platform::evaluator::{with_usage_observer, UsageRecord};
use serde_json::Value;

// Go `environmentFunc`-style env providers below close over test state;
// `map_env` covers the plain lookup cases.

pub(crate) fn map_env(vars: &[(&str, &str)]) -> Arc<dyn EnvProvider> {
    Arc::new(MapEnvProvider::new(vars.iter().copied()))
}

pub(crate) fn no_env() -> Arc<dyn EnvProvider> {
    Arc::new(NoEnvProvider::new())
}

/// An env provider that fails the test when consulted; Go's `t.Error` inside
/// an `environmentFunc` that must never run (credential lookups the Go test
/// forbids).
#[derive(Clone)]
pub(crate) struct ForbiddenEnv(Arc<AtomicBool>);

impl ForbiddenEnv {
    /// Returns the provider and the flag a test asserts stays `false`.
    pub(crate) fn new() -> (Self, Arc<AtomicBool>) {
        let flag = Arc::new(AtomicBool::new(false));
        (Self(flag.clone()), flag)
    }
}

#[async_trait::async_trait]
impl EnvProvider for ForbiddenEnv {
    async fn get(&self, _: &Context, _: &str) -> Option<String> {
        self.0.store(true, Ordering::SeqCst);
        None
    }
}

/// Go `<-ctx.Done()` env func (provider_test.go
/// TestEvaluateTimeoutIncludesKeyLookup): blocks until the evaluation is
/// cancelled, then reports no key.
pub(crate) struct BlockingEnv;

#[async_trait::async_trait]
impl EnvProvider for BlockingEnv {
    async fn get(&self, ctx: &Context, _: &str) -> Option<String> {
        ctx.cancelled().await;
        None
    }
}

/// Go `testConfig` (provider_test.go:26).
pub(crate) fn test_config(kind: &str) -> EvaluatorConfig {
    let mut cfg = EvaluatorConfig {
        provider: "typesafe".into(),
        model: "jev-test".into(),
        r#type: kind.into(),
        instructions: "Assess the state.".into(),
        ..Default::default()
    };
    match kind {
        "choice" => {
            cfg.choices.insert("safe".into(), "Safe to proceed".into());
            cfg.choices.insert("unsafe".into(), "Do not proceed".into());
        }
        "score" => cfg.levels = vec!["Low".into(), "Medium".into(), "High".into()],
        _ => {}
    }
    cfg
}

/// Go `responseBody` (typesafe_test.go:24).
pub(crate) fn response_body(answer: &str) -> String {
    format!(
        r#"{{"model":"jev-resolved","answers":{{"evaluation":{answer}}},"usage":{{"input_tokens":12,"output_tokens":3}}}}"#
    )
}

/// Go `assert.JSONEq`: object key order and number representation (0 vs 0.0)
/// do not matter.
pub(crate) fn json_eq(a: &Value, b: &Value) -> bool {
    match (a, b) {
        (Value::Number(x), Value::Number(y)) => x.as_f64() == y.as_f64(),
        (Value::Object(x), Value::Object(y)) => {
            x.len() == y.len()
                && x.iter()
                    .all(|(k, v)| y.get(k).is_some_and(|w| json_eq(v, w)))
        }
        (Value::Array(x), Value::Array(y)) => {
            x.len() == y.len() && x.iter().zip(y).all(|(p, q)| json_eq(p, q))
        }
        _ => a == b,
    }
}

/// Collects [`UsageRecord`]s for a per-test usage observer.
pub(crate) type Records = Arc<Mutex<Vec<UsageRecord>>>;

pub(crate) fn record_collector() -> Records {
    Arc::new(Mutex::new(Vec::new()))
}

/// Go `evaluator.WithUsageObserver(ctx, func(record) { records = append(...) })`.
pub(crate) fn observe(ctx: &Context, records: Records) -> Context {
    with_usage_observer(
        ctx,
        Some(Arc::new(move |record: UsageRecord| {
            records.lock().unwrap().push(record);
        })),
    )
}

/// Polls `pred` until true; panics after ~5s like Go's 5s test deadlines.
pub(crate) async fn wait_until(pred: impl Fn() -> bool) {
    for _ in 0..500 {
        if pred() {
            return;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    panic!("condition not met within 5s");
}

/// The two phases Go `TestEvaluateCancellationAndTimeout` stalls a request in,
/// plus the short-write shape Go `TestEvaluateTruncatedResponse` needs.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) enum StallPhase {
    /// Connection accepted, request read, no response bytes written.
    Headers,
    /// Response headers written and flushed, body withheld.
    Body,
    /// `Content-Length: 1000` announced, 13-byte body written, then the
    /// connection closes: an incomplete message for any HTTP client.
    /// wiremock cannot express this — hyper rejects a server response whose
    /// custom content-length header disagrees with the payload — so the
    /// case runs on a raw loopback listener (deviation 18 pattern).
    Truncated,
}

/// A minimal HTTP mock on a raw loopback listener for the "body" phase.
///
/// wiremock always frames a complete response (Content-Length set up front,
/// the same limitation recorded in crates/tools `skills/cache.rs`
/// deviation 18), so it cannot send headers and then stall the body. The
/// listener still never leaves the machine — no real API calls.
pub(crate) struct StalledServer {
    pub(crate) base_url: String,
    /// Notified once the stall point is reached (request read for `Headers`,
    /// headers flushed for `Body`).
    pub(crate) reached: Arc<AtomicBool>,
}

impl StalledServer {
    pub(crate) async fn start(phase: StallPhase) -> Self {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind loopback");
        let addr = listener.local_addr().expect("local addr");
        let reached = Arc::new(AtomicBool::new(false));
        let server_reached = reached.clone();
        tokio::spawn(async move {
            use tokio::io::{AsyncReadExt, AsyncWriteExt};
            let (mut socket, _peer) = listener.accept().await.expect("accept");
            // Drain the request head and body so the client never blocks on
            // the write side.
            let mut buf: Vec<u8> = Vec::new();
            let mut tmp = [0u8; 4096];
            loop {
                let n = socket.read(&mut tmp).await.unwrap_or(0);
                if n == 0 {
                    return;
                }
                buf.extend_from_slice(&tmp[..n]);
                if let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                    let head = String::from_utf8_lossy(&buf[..pos]).to_ascii_lowercase();
                    let content_length = head
                        .lines()
                        .find_map(|l| l.strip_prefix("content-length:"))
                        .and_then(|v| v.trim().parse::<usize>().ok())
                        .unwrap_or(0);
                    let mut seen = buf.len() - pos - 4;
                    while seen < content_length {
                        let n = socket.read(&mut tmp).await.unwrap_or(0);
                        if n == 0 {
                            return;
                        }
                        seen += n;
                    }
                    break;
                }
            }
            if phase == StallPhase::Body {
                socket
                    .write_all(b"HTTP/1.1 200 OK\r\ncontent-type: application/json\r\n\r\n")
                    .await
                    .expect("write headers");
                socket.flush().await.expect("flush headers");
            }
            if phase == StallPhase::Truncated {
                socket
                    .write_all(
                        b"HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: 1000\r\n\r\nprivate-state",
                    )
                    .await
                    .expect("write truncated response");
                socket.flush().await.expect("flush truncated response");
                server_reached.store(true, Ordering::SeqCst);
                // Dropping the socket sends FIN: the client sees EOF before
                // 1000 body bytes and reports an incomplete message.
                return;
            }
            server_reached.store(true, Ordering::SeqCst);
            // Hold the connection open until the client cancels or the test
            // runtime shuts down.
            let mut sink = [0u8; 64];
            let _ = socket.read(&mut sink).await;
        });
        Self {
            base_url: format!("http://{addr}"),
            reached,
        }
    }

    pub(crate) fn reached(&self) -> bool {
        self.reached.load(Ordering::SeqCst)
    }
}
