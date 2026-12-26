//! Shared helpers for the `pkg/fake` parity tests — Rust equivalents of the
//! Go test infrastructure (`httptest.NewServer`, `hostRewriteRoundTripper`).
//!
//! These live under `tests/` (integration tests) so the port touches no
//! production file; everything they use is public API. Each test binary uses
//! only part of the helpers, hence the module-wide allow.
#![allow(dead_code)]

use std::io;
use std::sync::Arc;

use bytes::Bytes;
use http::{Request, Response};
use http_body_util::{BodyExt, Full};
use hyper::body::Incoming;
use hyper::service::service_fn;
use hyper_util::rt::{TokioExecutor, TokioIo};
use hyper_util::server::conn::auto::Builder;
use tokio::net::TcpListener;
use tokio::sync::mpsc;

use ruagent_fake::transport::{ProxyRequest, ProxyResponse, RoundTripper, SharedTransport};
use ruagent_fake::FakeError;

/// Coordinator rule: an async test that waits on a server must surface a hang
/// as a fast failure instead of stalling the whole suite.
pub async fn deadline<T>(what: &str, fut: impl std::future::Future<Output = T>) -> T {
    match tokio::time::timeout(std::time::Duration::from_secs(10), fut).await {
        Ok(v) => v,
        Err(_) => panic!("{what} exceeded the 10s deadline (hung waiting on a server?)"),
    }
}

/// A handler over fully-buffered requests (the bodies here are small JSON,
/// exactly what the Go `httptest` handlers read).
pub type Handler = Arc<dyn Fn(Request<Bytes>) -> Response<Bytes> + Send + Sync>;

/// `httptest.NewServer`: serves `handler` on an ephemeral loopback port for
/// the test's lifetime. Go closes servers with `defer srv.Close()`; here the
/// spawned tasks simply die with the test runtime.
pub async fn spawn_server(handler: Handler) -> String {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        loop {
            let Ok((stream, _)) = listener.accept().await else {
                break;
            };
            let handler = handler.clone();
            tokio::spawn(async move {
                let svc = service_fn(move |req: Request<Incoming>| {
                    let handler = handler.clone();
                    async move {
                        // Keep the original parts (method, URI, headers) —
                        // `Request::new` would reset them to GET / with none.
                        let (parts, body) = req.into_parts();
                        let body = body.collect().await.unwrap().to_bytes();
                        let resp = handler(Request::from_parts(parts, body));
                        Ok::<_, std::convert::Infallible>(resp.map(Full::new))
                    }
                });
                let _ = Builder::new(TokioExecutor::new())
                    .serve_connection(TokioIo::new(stream), svc)
                    .await;
            });
        }
    });
    format!("http://127.0.0.1:{}", addr.port())
}

/// `hostRewriteRoundTripper`: retargets every request at `target`, keeping
/// path/query escaping and headers — the Go seam that points provider URLs
/// (which must never be dialled for real) at a local test server.
pub struct HostRewrite {
    pub target: String,
    pub base: SharedTransport,
}

#[async_trait::async_trait]
impl RoundTripper for HostRewrite {
    async fn round_trip(&self, req: ProxyRequest) -> Result<ProxyResponse, FakeError> {
        let u = url::Url::parse(&req.url).map_err(|e| FakeError::Http(e.to_string()))?;
        // Go: t.target + req.URL.RequestURI() (escaped path + query).
        let uri = match u.query() {
            Some(q) => format!("{}?{q}", u.path()),
            None => u.path().to_owned(),
        };
        let mut rewritten = req;
        rewritten.url = format!("{}{}", self.target, uri);
        self.base.round_trip(rewritten).await
    }
}

/// Env lookup over a fixed map — the Rust stand-in for Go's `t.Setenv`
/// (the `_with` seams exist precisely to avoid racing on the process env).
pub fn env_map(pairs: Vec<(&'static str, &'static str)>) -> impl Fn(&str) -> Option<String> {
    move |k: &str| {
        pairs
            .iter()
            .find(|(name, _)| *name == k)
            .map(|(_, v)| (*v).to_owned())
    }
}

/// Collects everything a stream-copy wrote before its task finished. All
/// writes happen-before completion, and the channel stays open (the
/// `Writer`'s monitor task holds a sender), so `try_recv` until Empty is the
/// deterministic drain.
pub fn drain(rx: &mut mpsc::Receiver<io::Result<Bytes>>) -> Vec<u8> {
    let mut out = Vec::new();
    while let Ok(item) = rx.try_recv() {
        match item {
            Ok(b) => out.extend_from_slice(&b),
            Err(_) => break,
        }
    }
    out
}

/// Asserts two JSON bodies are equal (Go's `assert.JSONEq`).
pub fn assert_json_eq(got: &str, want: &str) {
    let g: serde_json::Value =
        serde_json::from_str(got).unwrap_or_else(|e| panic!("invalid JSON {got}: {e}"));
    let w: serde_json::Value =
        serde_json::from_str(want).unwrap_or_else(|e| panic!("invalid JSON {want}: {e}"));
    assert_eq!(g, w);
}
