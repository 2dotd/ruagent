//! Port of docker-agent `pkg/httpclient` (client construction, SSE) plus the
//! request-middleware and retry behaviour the Go SDKs provide (`option.Middleware`,
//! default `MaxRetries(2)`).

pub mod desktop_transport;
pub mod egress;
pub mod session;
pub mod sse;
pub mod ssrf;

use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use futures::future::BoxFuture;
use ruagent_core::Context;

pub use session::{context_with_session_id, session_id_from_context};
pub use sse::{Decoder, Event, EventStream};

pub type HttpResult = Result<reqwest::Response, HttpError>;

#[derive(Debug, thiserror::Error)]
pub enum HttpError {
    #[error(transparent)]
    Transport(#[from] reqwest::Error),
    #[error("cancelled")]
    Cancelled,
    #[error("{0}")]
    Other(String),
}

impl From<HttpError> for ruagent_core::Error {
    fn from(e: HttpError) -> Self {
        match e {
            HttpError::Cancelled => ruagent_core::Error::Cancelled,
            HttpError::Transport(e) => ruagent_core::Error::Provider(e.to_string()),
            HttpError::Other(m) => ruagent_core::Error::Provider(m),
        }
    }
}

/// Port of SDK `option.Middleware`: wraps one attempt of one request.
/// The `Context` carries per-request values (session id, …); never bake those
/// into client construction.
#[async_trait]
pub trait Middleware: Send + Sync {
    async fn handle(&self, ctx: &Context, req: reqwest::Request, next: Next<'_>) -> HttpResult;
}

#[derive(Clone, Copy)]
pub struct Next<'a> {
    client: &'a reqwest::Client,
    rest: &'a [Arc<dyn Middleware>],
}

impl<'a> Next<'a> {
    pub fn run(self, ctx: &'a Context, req: reqwest::Request) -> BoxFuture<'a, HttpResult> {
        Box::pin(async move {
            match self.rest.split_first() {
                Some((mw, rest)) => {
                    mw.handle(
                        ctx,
                        req,
                        Next {
                            client: self.client,
                            rest,
                        },
                    )
                    .await
                }
                None => Ok(self.client.execute(req).await?),
            }
        })
    }
}

/// SDK retry policy (openai-go / anthropic-sdk-go defaults).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct RetryPolicy {
    pub max_retries: u32,
    pub initial_delay: Duration,
    pub max_delay: Duration,
}

impl Default for RetryPolicy {
    fn default() -> Self {
        Self {
            max_retries: 2,
            initial_delay: Duration::from_millis(500),
            max_delay: Duration::from_secs(8),
        }
    }
}

impl RetryPolicy {
    /// `option.WithMaxRetries(0)`.
    pub fn none() -> Self {
        Self {
            max_retries: 0,
            ..Self::default()
        }
    }

    fn should_retry(resp: &reqwest::Response) -> bool {
        if let Some(v) = resp
            .headers()
            .get("x-should-retry")
            .and_then(|v| v.to_str().ok())
        {
            match v {
                "true" => return true,
                "false" => return false,
                _ => {}
            }
        }
        matches!(resp.status().as_u16(), 408 | 409 | 429) || resp.status().is_server_error()
    }

    fn delay(&self, attempt: u32, resp: Option<&reqwest::Response>) -> Duration {
        if let Some(d) = resp.and_then(retry_after) {
            if d > Duration::ZERO && d <= Duration::from_secs(60) {
                return d;
            }
        }
        let exp = self.initial_delay.saturating_mul(1u32 << attempt.min(16));
        let d = exp.min(self.max_delay);
        // SDKs apply up to 25% negative jitter.
        let jitter = 1.0 - 0.25 * pseudo_random();
        d.mul_f64(jitter)
    }
}

fn pseudo_random() -> f64 {
    let n = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.subsec_nanos())
        .unwrap_or(0);
    f64::from(n % 1000) / 1000.0
}

fn retry_after(resp: &reqwest::Response) -> Option<Duration> {
    let h = resp.headers();
    if let Some(ms) = h
        .get("retry-after-ms")
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.trim().parse::<f64>().ok())
    {
        return Some(Duration::from_secs_f64(ms.max(0.0) / 1000.0));
    }
    h.get("retry-after")
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.trim().parse::<f64>().ok())
        .map(|s| Duration::from_secs_f64(s.max(0.0)))
}

/// HTTP client with a middleware chain and SDK-style retries.
#[derive(Clone)]
pub struct HttpClient {
    client: reqwest::Client,
    middlewares: Vec<Arc<dyn Middleware>>,
    pub retry: RetryPolicy,
}

pub fn user_agent() -> String {
    format!(
        "Cagent/{} ({}; {})",
        env!("CARGO_PKG_VERSION"),
        std::env::consts::OS,
        std::env::consts::ARCH
    )
}

fn build_client(redirect: reqwest::redirect::Policy) -> reqwest::Client {
    reqwest::Client::builder()
        .user_agent(user_agent())
        .no_gzip()
        .no_brotli()
        .no_deflate()
        .redirect(redirect)
        .build()
        .expect("static reqwest config")
}

impl HttpClient {
    /// Port of `httpclient.NewHTTPClient`: fixed User-Agent, no transparent gzip
    /// (it breaks SSE streaming, docker-agent#1956).
    pub fn new() -> Self {
        Self {
            client: build_client(reqwest::redirect::Policy::default()),
            middlewares: vec![],
            retry: RetryPolicy::default(),
        }
    }

    /// Go `http.Client.CheckRedirect = http.ErrUseLastResponse`: never follow
    /// redirects; the last response is returned to the caller as-is. A
    /// reqwest policy cannot change after construction, so the underlying
    /// client is rebuilt with the same static config; middleware and retry
    /// policy carry over — mirroring Go's post-construction override.
    pub fn no_redirect(self) -> Self {
        Self {
            client: build_client(reqwest::redirect::Policy::none()),
            ..self
        }
    }

    pub fn with_middleware(mut self, mw: Arc<dyn Middleware>) -> Self {
        self.middlewares.push(mw);
        self
    }

    /// Prepends so `mw` runs before every middleware registered so far.
    pub fn with_outer_middleware(mut self, mw: Arc<dyn Middleware>) -> Self {
        self.middlewares.insert(0, mw);
        self
    }

    pub fn inner(&self) -> &reqwest::Client {
        &self.client
    }

    /// Sends `req` through the middleware chain, retrying per `policy`, and
    /// aborting when `ctx` is cancelled. The body must be cloneable (bytes).
    pub async fn send(
        &self,
        ctx: &Context,
        req: reqwest::Request,
        policy: RetryPolicy,
    ) -> HttpResult {
        let mut attempt = 0;
        loop {
            let this_req = req
                .try_clone()
                .ok_or_else(|| HttpError::Other("request body is not replayable".into()))?;
            let next = Next {
                client: &self.client,
                rest: &self.middlewares,
            };
            let result = tokio::select! {
                biased;
                _ = ctx.cancelled() => return Err(HttpError::Cancelled),
                r = next.run(ctx, this_req) => r,
            };
            let retryable = match &result {
                Ok(resp) => resp.status().as_u16() >= 400 && RetryPolicy::should_retry(resp),
                Err(HttpError::Transport(e)) => e.is_connect() || e.is_timeout() || e.is_request(),
                Err(_) => false,
            };
            if !retryable || attempt >= policy.max_retries {
                return result;
            }
            let delay = policy.delay(attempt, result.as_ref().ok());
            tracing::debug!(attempt, ?delay, "retrying model request");
            tokio::select! {
                _ = ctx.cancelled() => return Err(HttpError::Cancelled),
                _ = tokio::time::sleep(delay) => {}
            }
            attempt += 1;
        }
    }
}

impl Default for HttpClient {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use wiremock::matchers::{method, path};
    use wiremock::{Mock, MockServer, ResponseTemplate};

    fn fast() -> RetryPolicy {
        RetryPolicy {
            max_retries: 2,
            initial_delay: Duration::from_millis(1),
            max_delay: Duration::from_millis(5),
        }
    }

    fn get(c: &HttpClient, url: String) -> reqwest::Request {
        c.inner().get(url).build().unwrap()
    }

    #[tokio::test]
    async fn retries_429_then_succeeds() {
        let srv = MockServer::start().await;
        Mock::given(path("/x"))
            .respond_with(ResponseTemplate::new(429).insert_header("retry-after-ms", "1"))
            .up_to_n_times(2)
            .mount(&srv)
            .await;
        Mock::given(path("/x"))
            .respond_with(ResponseTemplate::new(200))
            .mount(&srv)
            .await;
        let c = HttpClient::new();
        let resp = c
            .send(
                &Context::background(),
                get(&c, format!("{}/x", srv.uri())),
                fast(),
            )
            .await
            .unwrap();
        assert_eq!(resp.status(), 200);
        assert_eq!(srv.received_requests().await.unwrap().len(), 3);
    }

    #[tokio::test]
    async fn retries_5xx_exhausted_returns_last_response() {
        let srv = MockServer::start().await;
        Mock::given(method("GET"))
            .respond_with(ResponseTemplate::new(503))
            .mount(&srv)
            .await;
        let c = HttpClient::new();
        let resp = c
            .send(&Context::background(), get(&c, srv.uri()), fast())
            .await
            .unwrap();
        assert_eq!(resp.status(), 503);
        assert_eq!(srv.received_requests().await.unwrap().len(), 3);
    }

    #[tokio::test]
    async fn non_retryable_and_x_should_retry() {
        let srv = MockServer::start().await;
        Mock::given(path("/bad"))
            .respond_with(ResponseTemplate::new(400))
            .mount(&srv)
            .await;
        Mock::given(path("/no"))
            .respond_with(ResponseTemplate::new(500).insert_header("x-should-retry", "false"))
            .mount(&srv)
            .await;
        Mock::given(path("/yes"))
            .respond_with(ResponseTemplate::new(400).insert_header("x-should-retry", "true"))
            .mount(&srv)
            .await;
        let c = HttpClient::new();
        let ctx = Context::background();
        for (p, want) in [("/bad", 1), ("/no", 2), ("/yes", 5)] {
            c.send(&ctx, get(&c, format!("{}{p}", srv.uri())), fast())
                .await
                .unwrap();
            assert_eq!(srv.received_requests().await.unwrap().len(), want, "{p}");
        }
    }

    #[tokio::test]
    async fn no_retry_policy_sends_once() {
        let srv = MockServer::start().await;
        Mock::given(method("GET"))
            .respond_with(ResponseTemplate::new(429))
            .mount(&srv)
            .await;
        let c = HttpClient::new();
        let resp = c
            .send(
                &Context::background(),
                get(&c, srv.uri()),
                RetryPolicy::none(),
            )
            .await
            .unwrap();
        assert_eq!(resp.status(), 429);
        assert_eq!(srv.received_requests().await.unwrap().len(), 1);
    }

    #[tokio::test]
    async fn cancelled_context_aborts_send() {
        let srv = MockServer::start().await;
        Mock::given(method("GET"))
            .respond_with(ResponseTemplate::new(200).set_delay(Duration::from_secs(10)))
            .mount(&srv)
            .await;
        let c = HttpClient::new();
        let ctx = Context::background();
        let cancel = ctx.cancel.clone();
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(20)).await;
            cancel.cancel();
        });
        let err = c.send(&ctx, get(&c, srv.uri()), fast()).await.unwrap_err();
        assert!(matches!(err, HttpError::Cancelled));
    }

    #[tokio::test]
    async fn middleware_order_and_ctx_values() {
        #[derive(Clone)]
        struct Session(&'static str);
        let srv = MockServer::start().await;
        Mock::given(method("GET"))
            .respond_with(ResponseTemplate::new(200))
            .mount(&srv)
            .await;
        struct Tag(&'static str);
        #[async_trait]
        impl Middleware for Tag {
            async fn handle(
                &self,
                ctx: &Context,
                mut req: reqwest::Request,
                next: Next<'_>,
            ) -> HttpResult {
                let sid = ctx.value::<Session>().map_or("none", |s| s.0);
                req.headers_mut()
                    .append("x-order", format!("{}:{sid}", self.0).parse().unwrap());
                next.run(ctx, req).await
            }
        }
        let tag = |v: &'static str| -> Arc<dyn Middleware> { Arc::new(Tag(v)) };
        let c = HttpClient::new()
            .with_middleware(tag("inner"))
            .with_outer_middleware(tag("outer"));
        let ctx = Context::background().with_value(Session("s1"));
        c.send(&ctx, get(&c, srv.uri()), fast()).await.unwrap();
        let reqs = srv.received_requests().await.unwrap();
        let order: Vec<_> = reqs[0]
            .headers
            .get_all("x-order")
            .iter()
            .map(|v| v.to_str().unwrap().to_string())
            .collect();
        assert_eq!(order, vec!["outer:s1", "inner:s1"]);
        assert!(reqs[0]
            .headers
            .get("user-agent")
            .unwrap()
            .to_str()
            .unwrap()
            .starts_with("Cagent/"));
    }
}
