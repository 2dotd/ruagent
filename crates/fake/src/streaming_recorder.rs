//! Port of `pkg/fake/streaming_recorder.go`: forwards requests, tees the
//! response stream to the client while capturing it, and records the
//! interaction when the body is finished or dropped (Go: `Close`).

use std::io;
use std::pin::Pin;
use std::sync::{Arc, Mutex};
use std::task::{Context, Poll};

use async_trait::async_trait;
use bytes::Bytes;
use futures::Stream;

use crate::transport::{
    Body, HttpTransport, ProxyRequest, ProxyResponse, RoundTripper, SharedTransport,
};
use crate::vcr::cassette::{Cassette, Interaction, Request, Response};
use crate::FakeError;

/// `captureRequestFunc`: derives the cassette body from the forwarded request.
pub type CaptureRequestFn = Arc<dyn Fn(&ProxyRequest) -> Result<Bytes, FakeError> + Send + Sync>;

pub struct StreamingRecorder {
    pub(crate) transport: SharedTransport,
    cassette: Arc<Cassette>,
    capture_request: Option<CaptureRequestFn>,
    // Serialises Stop with in-flight addInteraction (Go: r.mu).
    mu: Arc<Mutex<()>>,
}

impl StreamingRecorder {
    /// `NewStreamingRecorder`.
    pub fn new(cassette_path: &str) -> Self {
        Self {
            transport: Arc::new(HttpTransport::default()),
            cassette: Arc::new(Cassette::new(cassette_path)),
            capture_request: None,
            mu: Arc::new(Mutex::new(())),
        }
    }

    pub fn with_transport(mut self, t: SharedTransport) -> Self {
        self.transport = t;
        self
    }

    /// `SetCaptureRequest`.
    pub fn set_capture_request(&mut self, f: CaptureRequestFn) {
        self.capture_request = Some(f);
    }

    pub fn cassette(&self) -> &Cassette {
        &self.cassette
    }

    /// `Stop`: saves the cassette.
    pub fn stop(&self) -> Result<(), FakeError> {
        let _g = self.mu.lock().unwrap();
        self.cassette.save()
    }
}

#[async_trait]
impl RoundTripper for StreamingRecorder {
    async fn round_trip(&self, req: ProxyRequest) -> Result<ProxyResponse, FakeError> {
        let recorded_url = req
            .record_url
            .clone()
            .filter(|u| !u.is_empty())
            .unwrap_or_else(|| req.url.clone());
        let host = url::Url::parse(&req.url)
            .ok()
            .and_then(|u| u.host_str().map(str::to_owned))
            .unwrap_or_default();
        let method = req.method.to_string();
        let content_length = req.body.len() as i64;
        // Sanitize an independent capture; the forwarded request is untouched.
        let recorded_body = match &self.capture_request {
            Some(f) => f(&req)?,
            None => req.body.clone(),
        };
        let resp = self.transport.round_trip(req).await?;
        let pending = Pending {
            cassette: self.cassette.clone(),
            mu: self.mu.clone(),
            request: Request {
                proto: "HTTP/1.1".into(),
                proto_major: 1,
                proto_minor: 1,
                content_length,
                host,
                method,
                url: recorded_url,
                body: String::from_utf8_lossy(&recorded_body).into_owned(),
                // Headers intentionally omitted for security.
                ..Default::default()
            },
            code: resp.status.as_u16(),
            captured: Vec::new(),
            done: false,
        };
        Ok(ProxyResponse {
            status: resp.status,
            headers: resp.headers,
            body: Box::pin(Tee {
                inner: resp.body,
                pending,
            }),
        })
    }
}

struct Pending {
    cassette: Arc<Cassette>,
    mu: Arc<Mutex<()>>,
    request: Request,
    code: u16,
    captured: Vec<u8>,
    done: bool,
}

impl Pending {
    fn record(&mut self) {
        if std::mem::replace(&mut self.done, true) {
            return;
        }
        let _g = self.mu.lock().unwrap();
        self.cassette.add_interaction(Interaction {
            request: std::mem::take(&mut self.request),
            response: Response {
                code: self.code,
                body: String::from_utf8_lossy(&self.captured).into_owned(),
                ..Default::default()
            },
            ..Default::default()
        });
    }
}

/// `recordingReadCloser`: records whatever was read when the stream ends or is
/// dropped early (client gone), never draining the upstream.
struct Tee {
    inner: Body,
    pending: Pending,
}

impl Stream for Tee {
    type Item = io::Result<Bytes>;
    fn poll_next(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<Self::Item>> {
        let this = &mut *self;
        match this.inner.as_mut().poll_next(cx) {
            Poll::Ready(Some(Ok(b))) => {
                this.pending.captured.extend_from_slice(&b);
                Poll::Ready(Some(Ok(b)))
            }
            Poll::Ready(None) => {
                this.pending.record();
                Poll::Ready(None)
            }
            other => other,
        }
    }
}

impl Drop for Tee {
    fn drop(&mut self) {
        self.pending.record();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::transport::full_body;
    use futures::StreamExt;
    use http::{HeaderMap, Method, StatusCode};

    struct Fixed(&'static str);
    #[async_trait]
    impl RoundTripper for Fixed {
        async fn round_trip(&self, _req: ProxyRequest) -> Result<ProxyResponse, FakeError> {
            let chunks = self
                .0
                .as_bytes()
                .chunks(3)
                .map(|c| Ok(Bytes::copy_from_slice(c)))
                .collect::<Vec<_>>();
            Ok(ProxyResponse {
                status: StatusCode::CREATED,
                headers: HeaderMap::new(),
                body: Box::pin(futures::stream::iter(chunks)),
            })
        }
    }

    fn rec(dir: &tempfile::TempDir) -> (String, StreamingRecorder) {
        let name = dir.path().join("rec").display().to_string();
        let r = StreamingRecorder::new(&name).with_transport(Arc::new(Fixed("data: hello\n\n")));
        (name, r)
    }

    #[tokio::test]
    async fn records_full_stream_with_record_url_and_capture() {
        let dir = tempfile::tempdir().unwrap();
        let (name, mut r) = rec(&dir);
        r.set_capture_request(Arc::new(|_r: &ProxyRequest| {
            Ok(Bytes::from_static(b"sanitized"))
        }));
        let mut req = ProxyRequest::new(Method::POST, "https://gw.example/v1/x?k=secret")
            .with_body("raw")
            .with_header("authorization", "Bearer s");
        req.record_url = Some("https://api.openai.com/v1/x".into());
        let resp = r.round_trip(req).await.unwrap();
        assert_eq!(&resp.collect().await.unwrap()[..], b"data: hello\n\n");
        r.stop().unwrap();
        let c = Cassette::load(&name).unwrap();
        let i = &c.interactions()[0];
        assert_eq!(i.request.url, "https://api.openai.com/v1/x");
        assert_eq!(i.request.body, "sanitized");
        assert_eq!(i.response.code, 201);
        assert_eq!(i.response.body, "data: hello\n\n");
        let raw = std::fs::read_to_string(format!("{name}.yaml")).unwrap();
        assert!(
            !raw.contains("Bearer s") && !raw.contains("secret"),
            "{raw}"
        );
    }

    #[tokio::test]
    async fn early_drop_records_partial_body() {
        let dir = tempfile::tempdir().unwrap();
        let (_name, r) = rec(&dir);
        let mut resp = r
            .round_trip(ProxyRequest::new(Method::POST, "https://x/y"))
            .await
            .unwrap();
        let first = resp.body.next().await.unwrap().unwrap();
        drop(resp);
        let list = r.cassette().interactions();
        assert_eq!(list.len(), 1);
        assert_eq!(list[0].response.body.as_bytes(), &first[..]);
    }

    #[tokio::test]
    async fn empty_body_records_once() {
        let dir = tempfile::tempdir().unwrap();
        let name = dir.path().join("rec").display().to_string();
        struct Empty;
        #[async_trait]
        impl RoundTripper for Empty {
            async fn round_trip(&self, _r: ProxyRequest) -> Result<ProxyResponse, FakeError> {
                Ok(ProxyResponse {
                    status: StatusCode::OK,
                    headers: HeaderMap::new(),
                    body: full_body(Bytes::new()),
                })
            }
        }
        let r = StreamingRecorder::new(&name).with_transport(Arc::new(Empty));
        let resp = r
            .round_trip(ProxyRequest::new(Method::GET, "https://x/"))
            .await
            .unwrap();
        resp.collect().await.unwrap();
        assert_eq!(r.cassette().interactions().len(), 1);
    }
}
