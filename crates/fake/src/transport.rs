//! `http.RoundTripper` equivalent used by the proxy, the VCR recorder and the
//! streaming recorder. Requests carry fully buffered bodies (Go buffers them
//! for matching anyway); responses stream.

use std::io;
use std::pin::Pin;
use std::sync::Arc;

use async_trait::async_trait;
use bytes::Bytes;
use futures::{Stream, StreamExt};
use http::{HeaderMap, Method, StatusCode};

use crate::FakeError;

pub type Body = Pin<Box<dyn Stream<Item = io::Result<Bytes>> + Send>>;

pub fn full_body(b: impl Into<Bytes>) -> Body {
    let b = b.into();
    if b.is_empty() {
        Box::pin(futures::stream::empty())
    } else {
        Box::pin(futures::stream::once(async move { Ok(b) }))
    }
}

#[derive(Debug, Clone)]
pub struct ProxyRequest {
    pub method: Method,
    /// Absolute URL the request targets.
    pub url: String,
    pub headers: HeaderMap,
    pub body: Bytes,
    /// `WithRecordURL`: URL to store in the cassette instead of `url`.
    pub record_url: Option<String>,
    /// `CheckRedirect = ErrUseLastResponse` (evaluator requests).
    pub no_redirect: bool,
}

impl ProxyRequest {
    pub fn new(method: Method, url: impl Into<String>) -> Self {
        Self {
            method,
            url: url.into(),
            headers: HeaderMap::new(),
            body: Bytes::new(),
            record_url: None,
            no_redirect: false,
        }
    }

    pub fn with_body(mut self, body: impl Into<Bytes>) -> Self {
        self.body = body.into();
        self
    }

    pub fn with_header(mut self, k: &'static str, v: &str) -> Self {
        self.headers.insert(k, v.parse().expect("header value"));
        self
    }

    pub fn header(&self, name: &str) -> &str {
        self.headers
            .get(name)
            .and_then(|v| v.to_str().ok())
            .unwrap_or("")
    }

    pub fn set_header(&mut self, name: &'static str, value: &str) {
        if let Ok(v) = value.parse() {
            self.headers.insert(name, v);
        }
    }

    /// URL path (escaped), without the query.
    pub fn path(&self) -> String {
        url::Url::parse(&self.url)
            .map(|u| u.path().to_owned())
            .unwrap_or_default()
    }
}

pub struct ProxyResponse {
    pub status: StatusCode,
    pub headers: HeaderMap,
    pub body: Body,
}

impl ProxyResponse {
    pub async fn collect(self) -> io::Result<Bytes> {
        let mut out = Vec::new();
        let mut body = self.body;
        while let Some(chunk) = body.next().await {
            out.extend_from_slice(&chunk?);
        }
        Ok(out.into())
    }
}

#[async_trait]
pub trait RoundTripper: Send + Sync {
    async fn round_trip(&self, req: ProxyRequest) -> Result<ProxyResponse, FakeError>;
}

/// `http.DefaultTransport` (reqwest, rustls). Redirects are never followed
/// automatically for `no_redirect` requests.
pub struct HttpTransport {
    follow: reqwest::Client,
    no_follow: reqwest::Client,
}

impl Default for HttpTransport {
    fn default() -> Self {
        Self {
            follow: reqwest::Client::builder().build().expect("reqwest client"),
            no_follow: reqwest::Client::builder()
                .redirect(reqwest::redirect::Policy::none())
                .build()
                .expect("reqwest client"),
        }
    }
}

const HOP_BY_HOP: [&str; 5] = [
    "host",
    "content-length",
    "connection",
    "transfer-encoding",
    "keep-alive",
];

#[async_trait]
impl RoundTripper for HttpTransport {
    async fn round_trip(&self, req: ProxyRequest) -> Result<ProxyResponse, FakeError> {
        let client = if req.no_redirect {
            &self.no_follow
        } else {
            &self.follow
        };
        let mut headers = req.headers.clone();
        for h in HOP_BY_HOP {
            headers.remove(h);
        }
        let resp = client
            .request(req.method.clone(), &req.url)
            .headers(headers)
            .body(req.body.clone())
            .send()
            .await
            .map_err(|e| {
                FakeError::Http(format!("{} \"{}\": {e}", req.method, redact(&req.url)))
            })?;
        let status = resp.status();
        let headers = resp.headers().clone();
        let body = resp.bytes_stream().map(|r| r.map_err(io::Error::other));
        Ok(ProxyResponse {
            status,
            headers,
            body: Box::pin(body),
        })
    }
}

/// Host + path only: gateway URLs may carry credentials in the query.
pub fn redact(raw: &str) -> String {
    match url::Url::parse(raw) {
        Ok(u) => format!(
            "{}://{}{}",
            u.scheme(),
            u.host_str().unwrap_or(""),
            u.path()
        ),
        Err(_) => "<invalid url>".into(),
    }
}

pub type SharedTransport = Arc<dyn RoundTripper>;
