//! Port of `builtins/http_post.go`: POST `args[1]` to `args[0]`.

use std::net::{IpAddr, SocketAddr};
use std::sync::Arc;
use std::time::Duration;

use anyhow::anyhow;
use async_trait::async_trait;
use reqwest::dns::{Addrs, Name, Resolve, Resolving};
use ruagent_core::context::Context;
use url::{Host, Url};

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

/// Interim copy of the `httpclient.NewSafeClient` dial-time guard (not in
/// `platform::httpclient` yet): only public addresses may be dialled.
fn is_public_ip(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => {
            let o = v4.octets();
            !(v4.is_loopback()
                || v4.is_private()
                || v4.is_link_local()
                || v4.is_unspecified()
                || v4.is_multicast()
                || v4.is_broadcast()
                || o[0] == 0
                || (o[0] == 100 && (o[1] & 0xc0) == 64))
        }
        IpAddr::V6(v6) => {
            if let Some(v4) = v6.to_ipv4_mapped() {
                return is_public_ip(IpAddr::V4(v4));
            }
            let seg = v6.segments()[0];
            !(v6.is_loopback()
                || v6.is_unspecified()
                || v6.is_multicast()
                || (seg & 0xfe00) == 0xfc00
                || (seg & 0xffc0) == 0xfe80)
        }
    }
}

struct PublicOnlyResolver;

impl Resolve for PublicOnlyResolver {
    fn resolve(&self, name: Name) -> Resolving {
        Box::pin(async move {
            let host = name.as_str().to_string();
            let addrs: Vec<SocketAddr> = tokio::net::lookup_host((host.as_str(), 0)).await?.collect();
            let public: Vec<SocketAddr> = addrs.iter().copied().filter(|a| is_public_ip(a.ip())).collect();
            if public.is_empty() {
                return Err(format!("dial blocked: {host} resolves to no public address").into());
            }
            Ok(Box::new(public.into_iter()) as Addrs)
        })
    }
}

struct SafeDoer(reqwest::Client);

#[async_trait]
impl HttpDoer for SafeDoer {
    async fn post_json(&self, url: &Url, body: String) -> anyhow::Result<u16> {
        // reqwest skips the resolver for IP literals.
        let literal = match url.host() {
            Some(Host::Ipv4(ip)) => Some(IpAddr::V4(ip)),
            Some(Host::Ipv6(ip)) => Some(IpAddr::V6(ip)),
            _ => None,
        };
        if let Some(ip) = literal.filter(|ip| !is_public_ip(*ip)) {
            return Err(anyhow!("dial blocked: {ip} is a non-public address"));
        }
        ReqwestDoer(self.0.clone()).post_json(url, body).await
    }
}

/// Go `defaultHTTPPostClient`: SSRF-safe, 30s timeout, 10 redirects.
pub(crate) fn default_http_post_client() -> Arc<dyn HttpDoer> {
    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(30))
        .dns_resolver(Arc::new(PublicOnlyResolver))
        .redirect(reqwest::redirect::Policy::limited(10))
        .build()
        .expect("static reqwest client config");
    Arc::new(SafeDoer(client))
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
