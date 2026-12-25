//! Port of `builtins/http_post.go`: POST `args[1]` to `args[0]`.

use std::sync::Arc;
use std::time::Duration;

use anyhow::anyhow;
use async_trait::async_trait;
use ruagent_core::context::Context;
use ruagent_platform::httpclient::ssrf;
use url::Url;

use crate::handler::{builtin_fn, BuiltinFunc};

pub const HTTP_POST: &str = "http_post";

/// Go `httpDoer`, narrowed to the one request http_post makes. Returns the
/// response status.
#[async_trait]
pub trait HttpDoer: Send + Sync {
    async fn post_json(&self, url: &Url, body: String) -> anyhow::Result<u16>;
}

/// A reqwest-backed doer; `post_json` drains at most 64 KiB of the body.
pub struct ReqwestDoer(pub reqwest::Client);

#[async_trait]
impl HttpDoer for ReqwestDoer {
    async fn post_json(&self, url: &Url, body: String) -> anyhow::Result<u16> {
        let mut resp = self
            .0
            .post(url.clone())
            .header("Content-Type", "application/json")
            .body(body)
            .send()
            .await?;
        let status = resp.status().as_u16();
        let mut drained = 0usize;
        while drained < 64 << 10 {
            match resp.chunk().await {
                Ok(Some(c)) => drained += c.len(),
                _ => break,
            }
        }
        Ok(status)
    }
}

/// SSRF-safe doer: hostnames resolve through the public-only resolver and
/// IP literals are checked before sending.
struct SafeDoer(reqwest::Client);

#[async_trait]
impl HttpDoer for SafeDoer {
    async fn post_json(&self, url: &Url, body: String) -> anyhow::Result<u16> {
        ssrf::guard_url(url).map_err(|e| anyhow!(e))?;
        ReqwestDoer(self.0.clone()).post_json(url, body).await
    }
}

/// Go `defaultHTTPPostClient`: `httpclient.NewSafeClient(30s, false)`.
pub(crate) fn default_http_post_client() -> Arc<dyn HttpDoer> {
    Arc::new(SafeDoer(ssrf::new_safe_client(Duration::from_secs(30), false)))
}
/// Go `url.URL.Redacted`.
fn redacted(u: &Url) -> String {
    let mut u = u.clone();
    if u.password().is_some() {
        let _ = u.set_password(Some("xxxxx"));
    }
    u.to_string()
}

/// Go `newHTTPPost`. Bad URLs are errors (so on_error flags them); network
/// failures and non-2xx responses are logged and swallowed.
pub(crate) fn new_http_post(client: Arc<dyn HttpDoer>) -> BuiltinFunc {
    builtin_fn(move |ctx: Context, _input, args: Vec<String>| {
        let client = client.clone();
        async move {
            let Some(raw) = args.first().filter(|a| !a.is_empty()) else {
                return Ok(None);
            };
            let target = Url::parse(raw)
                .ok()
                .filter(|u| matches!(u.scheme(), "http" | "https") && u.host_str().is_some_and(|h| !h.is_empty()))
                .ok_or_else(|| anyhow!("http_post: only http(s) URLs are supported"))?;
            let body = args.get(1).cloned().unwrap_or_default();
            let shown = redacted(&target);
            let res = tokio::select! {
                r = client.post_json(&target, body) => r,
                _ = ctx.cancelled() => Err(anyhow!("context canceled")),
            };
            match res {
                Err(e) => tracing::warn!(url = %shown, error = %e, "http_post: request failed"),
                Ok(status) if status >= 400 => {
                    tracing::warn!(url = %shown, status, "http_post: non-success response")
                }
                Ok(_) => {}
            }
            Ok(None)
        }
    })
}
