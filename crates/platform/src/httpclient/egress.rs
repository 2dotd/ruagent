//! Port of `pkg/httpclient/egress.go` (+ `egress_js.go`/`egress_other.go`):
//! the trusted HTTPS egress proxy browser builds route SSRF-guarded
//! requests through, and the OTel transport wrapper of `client.go`.
//!
//! Native transports keep dial-time SSRF enforcement and ignore the proxy;
//! [`wrap_browser_egress`] only wraps on `wasm32`. Deviation: the proxied
//! `reqwest::Response` keeps the proxy URL (Go rewrites `resp.Request`).

use std::sync::{Arc, RwLock};

use async_trait::async_trait;
use reqwest::header::LOCATION;
use reqwest::StatusCode;
use ruagent_core::Context;
use url::Url;

use super::desktop_transport::RoundTripper;
use super::{HttpError, HttpResult};

/// Go `EgressProxyURLParam`.
pub const EGRESS_PROXY_URL_PARAM: &str = "url";
/// Go `EgressProxyLocationHeader`.
pub const EGRESS_PROXY_LOCATION_HEADER: &str = "X-Docker-Agent-Location";
/// Go `ErrBrowserEgressUnsupported`.
pub const ERR_BROWSER_EGRESS_UNSUPPORTED: &str =
    "httpclient: SSRF-guarded HTTP is not supported in the browser: \
configure a trusted HTTPS egress proxy (toolProxy) or opt in with allow_private_ips: true";

#[derive(Debug, Clone)]
struct EgressProxy(Url);

/// Go `WithEgressProxy`.
pub fn with_egress_proxy(ctx: &Context, proxy_url: &str) -> Result<Context, String> {
    let u = parse_egress_proxy_url(proxy_url)?;
    Ok(ctx.with_value(EgressProxy(u)))
}

/// Go `EgressProxyFromContext`.
pub fn egress_proxy_from_context(ctx: &Context) -> Option<Url> {
    ctx.value::<EgressProxy>().map(|p| p.0.clone())
}

fn redacted(u: &Url) -> String {
    let mut u = u.clone();
    if u.password().is_some() {
        let _ = u.set_password(Some("xxxxx"));
    }
    u.to_string()
}

/// Go `parseEgressProxyURL`.
fn parse_egress_proxy_url(raw: &str) -> Result<Url, String> {
    let u = Url::parse(raw).map_err(|e| format!("invalid egress proxy URL: {e}"))?;
    let shown = redacted(&u);
    if u.scheme() != "https" {
        return Err(format!("egress proxy URL {shown:?} must use https"));
    }
    if u.host_str().is_none_or(str::is_empty) {
        return Err(format!("egress proxy URL {shown:?} must have a host"));
    }
    if !u.username().is_empty() || u.password().is_some() {
        return Err(format!(
            "egress proxy URL {shown:?} must not contain userinfo"
        ));
    }
    if u.fragment().is_some() {
        return Err(format!(
            "egress proxy URL {shown:?} must not contain a fragment"
        ));
    }
    if u.query_pairs().any(|(k, _)| k == EGRESS_PROXY_URL_PARAM) {
        return Err(format!(
            "egress proxy URL {shown:?} must not set the {EGRESS_PROXY_URL_PARAM:?} query parameter"
        ));
    }
    Ok(u)
}

/// Go `egressProxyTransport`: rewrites each request onto the context's
/// proxy, failing closed without one.
pub struct EgressProxyTransport {
    base: Arc<dyn RoundTripper>,
}

impl EgressProxyTransport {
    pub fn new(base: Arc<dyn RoundTripper>) -> Self {
        Self { base }
    }
}

#[async_trait]
impl RoundTripper for EgressProxyTransport {
    async fn round_trip(&self, ctx: &Context, mut req: reqwest::Request) -> HttpResult {
        let Some(mut proxy) = egress_proxy_from_context(ctx) else {
            return Err(HttpError::Other(ERR_BROWSER_EGRESS_UNSUPPORTED.into()));
        };
        let target = req.url();
        if !matches!(target.scheme(), "http" | "https") || target.host_str().is_none() {
            return Err(HttpError::Other(format!(
                "egress proxy requires an absolute http(s) target URL, got {:?}",
                redacted(target)
            )));
        }
        // Like a direct request, the fragment never goes on the wire.
        let mut target = target.clone();
        target.set_fragment(None);
        proxy
            .query_pairs_mut()
            .append_pair(EGRESS_PROXY_URL_PARAM, target.as_str());
        *req.url_mut() = proxy;
        // The Host header must name the proxy, not the target.
        req.headers_mut().remove(reqwest::header::HOST);
        let mut resp = self.base.round_trip(ctx, req).await?;
        restore_egress_location(&mut resp).map_err(HttpError::Other)?;
        Ok(resp)
    }

    fn disable_compression(&self) -> bool {
        self.base.disable_compression()
    }
}

/// Go `restoreEgressLocation`: the relayed location becomes `Location` on
/// redirects only; a real `Location` from the proxy is rejected.
fn restore_egress_location(resp: &mut reqwest::Response) -> Result<(), String> {
    let headers = resp.headers_mut();
    let loc = headers.remove(EGRESS_PROXY_LOCATION_HEADER);
    let status = resp.status();
    if !is_redirect_status(status) {
        return Ok(());
    }
    let headers = resp.headers_mut();
    if let Some(location) = headers.get(LOCATION).filter(|v| !v.is_empty()) {
        return Err(format!(
            "egress proxy returned {} with a Location header {:?}; it must relay redirects in {EGRESS_PROXY_LOCATION_HEADER}",
            status.as_u16(),
            location.to_str().unwrap_or_default()
        ));
    }
    if let Some(loc) = loc.filter(|v| !v.is_empty()) {
        headers.insert(LOCATION, loc);
    }
    Ok(())
}

/// Go `isRedirectStatus`.
fn is_redirect_status(code: StatusCode) -> bool {
    matches!(code.as_u16(), 301 | 302 | 303 | 307 | 308)
}

/// Go `wrapBrowserEgress`: identity on native builds.
pub fn wrap_browser_egress(
    rt: Arc<dyn RoundTripper>,
    allow_private_ips: bool,
) -> Arc<dyn RoundTripper> {
    if cfg!(target_arch = "wasm32") && !allow_private_ips {
        return Arc::new(EgressProxyTransport::new(rt));
    }
    rt
}

pub type TransportWrapper =
    Arc<dyn Fn(Arc<dyn RoundTripper>) -> Arc<dyn RoundTripper> + Send + Sync>;

static OTEL_WRAPPER: RwLock<Option<TransportWrapper>> = RwLock::new(None);

/// Go `SetOTelTransportWrapper`: `None` disables tracing for new transports.
pub fn set_otel_transport_wrapper(wrap: Option<TransportWrapper>) {
    *OTEL_WRAPPER.write().unwrap_or_else(|e| e.into_inner()) = wrap;
}

/// Go `WrapWithOTel`.
pub fn wrap_with_otel(rt: Arc<dyn RoundTripper>) -> Arc<dyn RoundTripper> {
    let wrap = OTEL_WRAPPER
        .read()
        .unwrap_or_else(|e| e.into_inner())
        .clone();
    match wrap {
        Some(wrap) => wrap(rt),
        None => rt,
    }
}

/// Go `TracedDefaultClient`: the default (environment-proxied) transport
/// behind the host's tracing wrapper.
pub fn traced_default_transport() -> Arc<dyn RoundTripper> {
    wrap_with_otel(Arc::new(
        super::desktop_transport::ReqwestTransport::with_environment_proxy(),
    ))
}

/// Option for [`traced_client`] (Go `func(*http.Client)`): the transport is
/// the client here, so an option wraps or replaces it.
pub type TracedClientOpt = Box<dyn FnOnce(Arc<dyn RoundTripper>) -> Arc<dyn RoundTripper>>;

/// Go `TracedClient`: [`traced_default_transport`] with the options applied
/// in order after construction.
pub fn traced_client(opts: impl IntoIterator<Item = TracedClientOpt>) -> Arc<dyn RoundTripper> {
    opts.into_iter()
        .fold(traced_default_transport(), |rt, opt| opt(rt))
}
