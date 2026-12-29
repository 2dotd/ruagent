//! Port of `docker-agent/pkg/httpclient/desktop_transport.go`: transports
//! that route requests through Docker Desktop's PAC proxy when Desktop is
//! running, and otherwise go direct.
//!
//! Go composes `http.RoundTripper`s; reqwest has no transport seam, so the
//! same layering is expressed with [`RoundTripper`]. Deviations:
//! - Desktop detection and the Desktop proxy branch come from
//!   [`crate::desktop::transport`], whose probe and unix-socket proxy are not
//!   ported yet; until then the direct path serves every request.
//! - Go's `wrapBrowserEgress` only applies to js/wasm builds, which Rust does
//!   not target.

use std::fmt;
use std::net::IpAddr;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use futures::future::BoxFuture;
use reqwest::redirect::Policy;
use ruagent_core::Context;
use url::{Host, Url};

use super::ssrf::{guard_url, is_public_ip, ssrf_safe_client_builder, Redirects};
use super::{HttpError, HttpResult};
use crate::desktop::transport as desktoptransport;

pub const DISABLE_DESKTOP_PROXY_ENV: &str = "DOCKER_AGENT_DISABLE_DESKTOP_PROXY";

/// Go `defaultProxySafeLookupTimeout`: caps the SSRF pre-check DNS lookup on
/// the Desktop path so a stalled resolver cannot block a request that Desktop
/// could have served.
const DEFAULT_PROXY_SAFE_LOOKUP_TIMEOUT: Duration = Duration::from_secs(2);

static INVALID_DESKTOP_PROXY_SETTING: Mutex<String> = Mutex::new(String::new());

/// Go `http.RoundTripper`, carrying the request context explicitly.
#[async_trait]
pub trait RoundTripper: Send + Sync {
    async fn round_trip(&self, ctx: &Context, req: reqwest::Request) -> HttpResult;

    /// Go `disableCompression(transport)`: reports whether the transport
    /// honoured the request.
    fn disable_compression(&self) -> bool {
        false
    }
}

pub type IpResolver =
    Arc<dyn Fn(&str) -> BoxFuture<'static, Result<Vec<IpAddr>, String>> + Send + Sync>;
pub type DesktopTransportFactory =
    Arc<dyn Fn(&Context, Arc<dyn RoundTripper>) -> Arc<dyn RoundTripper> + Send + Sync>;

/// reqwest-backed direct transport (Go `*http.Transport`). Redirects are
/// returned to the caller, as with a bare `RoundTripper`.
pub struct ReqwestTransport {
    client: reqwest::Client,
    uncompressed: reqwest::Client,
    compression_disabled: AtomicBool,
    guard_literals: bool,
}

impl ReqwestTransport {
    /// Go `NewSSRFSafeTransport`: hostnames resolve through the SSRF resolver
    /// and IP literals are checked before dialling.
    pub fn ssrf_safe() -> Self {
        let build = |compressed: bool| {
            let builder = ssrf_safe_client_builder(Redirects::Bounded(10)).redirect(Policy::none());
            finish(builder, compressed)
        };
        Self {
            client: build(true),
            uncompressed: build(false),
            compression_disabled: AtomicBool::new(false),
            guard_literals: true,
        }
    }

    /// Go `cloneDefaultTransport(environmentProxyFunc())`: proxies chosen
    /// from HTTP(S)_PROXY / NO_PROXY, read once at construction.
    pub fn with_environment_proxy() -> Self {
        let proxy = proxy_func(ProxyConfig::from_environment());
        let build = |compressed: bool| {
            let proxy = Arc::clone(&proxy);
            let builder = reqwest::Client::builder()
                .no_proxy()
                .proxy(reqwest::Proxy::custom(move |url| proxy(url)))
                .redirect(Policy::none());
            finish(builder, compressed)
        };
        Self {
            client: build(true),
            uncompressed: build(false),
            compression_disabled: AtomicBool::new(false),
            guard_literals: false,
        }
    }
}

fn finish(builder: reqwest::ClientBuilder, compressed: bool) -> reqwest::Client {
    let builder = if compressed {
        builder
    } else {
        builder.no_gzip().no_brotli().no_deflate()
    };
    builder.build().expect("static reqwest client config")
}

#[async_trait]
impl RoundTripper for ReqwestTransport {
    async fn round_trip(&self, ctx: &Context, req: reqwest::Request) -> HttpResult {
        if self.guard_literals {
            guard_url(req.url()).map_err(HttpError::Other)?;
        }
        let client = if self.compression_disabled.load(Ordering::Acquire) {
            &self.uncompressed
        } else {
            &self.client
        };
        tokio::select! {
            biased;
            _ = ctx.cancelled() => Err(HttpError::Cancelled),
            resp = client.execute(req) => Ok(resp?),
        }
    }

    fn disable_compression(&self) -> bool {
        self.compression_disabled.store(true, Ordering::Release);
        true
    }
}

struct DesktopState {
    desktop_transport: Option<Arc<dyn RoundTripper>>,
    disable_compression: bool,
    warned_compression: bool,
}

/// Go `desktopAwareTransport`.
pub struct DesktopAwareTransport {
    direct: Arc<dyn RoundTripper>,
    guarded: bool,
    resolver: IpResolver,
    new_desktop_transport: DesktopTransportFactory,
    proxy_safe_lookup_timeout: Duration,
    state: Mutex<DesktopState>,
}

impl fmt::Debug for DesktopAwareTransport {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("DesktopAwareTransport")
            .field("guarded", &self.guarded)
            .finish_non_exhaustive()
    }
}

fn new_desktop_aware_transport(guarded: bool) -> DesktopAwareTransport {
    let direct: Arc<dyn RoundTripper> = if guarded {
        Arc::new(ReqwestTransport::ssrf_safe())
    } else {
        Arc::new(ReqwestTransport::with_environment_proxy())
    };
    DesktopAwareTransport {
        direct,
        guarded,
        resolver: Arc::new(|host: &str| {
            let host = host.to_owned();
            Box::pin(async move {
                tokio::net::lookup_host((host.as_str(), 0))
                    .await
                    .map(|addrs| addrs.map(|addr| addr.ip()).collect())
                    .map_err(|e| e.to_string())
            })
        }),
        new_desktop_transport: Arc::new(|_ctx, direct| {
            desktoptransport::new_desktop_transport(direct)
        }),
        proxy_safe_lookup_timeout: DEFAULT_PROXY_SAFE_LOOKUP_TIMEOUT,
        state: Mutex::new(DesktopState {
            desktop_transport: None,
            disable_compression: false,
            warned_compression: false,
        }),
    }
}

/// Go `NewDesktopAwareSSRFSafeTransport`: Docker-owned hosts (docker.com,
/// docker.io families) may route through Desktop's PAC proxy; every other
/// host uses the direct SSRF-guarded transport.
pub fn new_desktop_aware_ssrf_safe_transport() -> Arc<dyn RoundTripper> {
    Arc::new(new_desktop_aware_transport(true))
}

/// Go `newAllowPrivateIPsTransport`: any host may route through Desktop.
pub fn new_allow_private_ips_transport() -> Arc<dyn RoundTripper> {
    Arc::new(new_desktop_aware_transport(false))
}

impl DesktopAwareTransport {
    async fn selected_transport_for(&self, ctx: &Context) -> Option<Arc<dyn RoundTripper>> {
        if !matches!(desktoptransport::desktop_running(ctx).await, Ok(true)) {
            return None;
        }
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        if state.desktop_transport.is_none() {
            let transport = (self.new_desktop_transport)(ctx, Arc::clone(&self.direct));
            if state.disable_compression {
                transport.disable_compression();
            }
            state.desktop_transport = Some(transport);
        }
        state.desktop_transport.clone()
    }

    async fn proxy_safe(&self, ctx: &Context, host: &str) -> bool {
        if let Ok(ip) = host.parse::<IpAddr>() {
            return is_public_ip(ip);
        }
        let lookup = (self.resolver)(host);
        tokio::select! {
            biased;
            _ = ctx.cancelled() => false,
            result = tokio::time::timeout(self.proxy_safe_lookup_timeout, lookup) => match result {
                // Our lookup budget expired while the caller is still live:
                // the host is already opted in for Desktop routing, and
                // Desktop resolves and polices egress itself. Resolver errors
                // (NXDOMAIN included) still fail closed.
                Err(_) => !ctx.is_cancelled(),
                Ok(Err(_)) => false,
                Ok(Ok(ips)) => !ips.is_empty() && ips.into_iter().all(is_public_ip),
            },
        }
    }
}

fn same_transport(a: &Arc<dyn RoundTripper>, b: &Arc<dyn RoundTripper>) -> bool {
    std::ptr::eq(Arc::as_ptr(a) as *const (), Arc::as_ptr(b) as *const ())
}

#[async_trait]
impl RoundTripper for DesktopAwareTransport {
    async fn round_trip(&self, ctx: &Context, req: reqwest::Request) -> HttpResult {
        let host = hostname(req.url());
        if desktop_proxy_disabled() || is_loopback_host(&host) {
            return self.direct.round_trip(ctx, req).await;
        }
        // Guarded transports restrict Desktop routing to Docker-owned hosts.
        if self.guarded && !is_docker_host(&host) {
            return self.direct.round_trip(ctx, req).await;
        }
        match self.selected_transport_for(ctx).await {
            Some(transport)
                if !same_transport(&transport, &self.direct)
                    && (!self.guarded || self.proxy_safe(ctx, &host).await) =>
            {
                transport.round_trip(ctx, req).await
            }
            _ => self.direct.round_trip(ctx, req).await,
        }
    }

    fn disable_compression(&self) -> bool {
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        state.disable_compression = true;
        if !self.direct.disable_compression() && !state.warned_compression {
            state.warned_compression = true;
            tracing::warn!("cannot disable compression for custom direct transport");
        }
        if let Some(transport) = &state.desktop_transport {
            transport.disable_compression();
        }
        true
    }
}

/// Go `url.URL.Hostname`: IPv6 literals lose their brackets.
fn hostname(url: &Url) -> String {
    match url.host() {
        Some(Host::Domain(domain)) => domain.to_owned(),
        Some(Host::Ipv4(ip)) => ip.to_string(),
        Some(Host::Ipv6(ip)) => ip.to_string(),
        None => String::new(),
    }
}

/// Go `desktopProxyDisabled`: the kill switch. Unrecognised values warn once
/// per distinct value and leave Desktop routing enabled.
pub fn desktop_proxy_disabled() -> bool {
    let value = std::env::var(DISABLE_DESKTOP_PROXY_ENV)
        .unwrap_or_default()
        .trim()
        .to_lowercase();
    match value.as_str() {
        "" | "0" | "false" | "no" | "off" => {
            reset_invalid_desktop_proxy_setting();
            false
        }
        "1" | "true" | "yes" | "on" => {
            reset_invalid_desktop_proxy_setting();
            true
        }
        _ => {
            warn_invalid_desktop_proxy_setting(&value);
            false
        }
    }
}

fn reset_invalid_desktop_proxy_setting() {
    INVALID_DESKTOP_PROXY_SETTING
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clear();
}

fn warn_invalid_desktop_proxy_setting(value: &str) {
    let mut setting = INVALID_DESKTOP_PROXY_SETTING
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    if *setting == value {
        return;
    }
    *setting = value.to_owned();
    tracing::warn!(
        value,
        "unrecognized DOCKER_AGENT_DISABLE_DESKTOP_PROXY value; treating it as disabled"
    );
}

/// Go `dockerBaseDomains`: Docker infrastructure domains guarded transports
/// may route through Desktop.
const DOCKER_BASE_DOMAINS: [&str; 2] = ["docker.com", "docker.io"];

/// Go `isDockerHost`: docker.com or docker.io, including subdomains.
pub fn is_docker_host(hostname: &str) -> bool {
    let host = hostname
        .strip_suffix('.')
        .unwrap_or(hostname)
        .to_lowercase();
    DOCKER_BASE_DOMAINS
        .iter()
        .any(|base| host == *base || host.ends_with(&format!(".{base}")))
}

/// Go `isLoopbackHost`.
pub fn is_loopback_host(host: &str) -> bool {
    let host = host.strip_suffix('.').unwrap_or(host);
    let lower = host.to_lowercase();
    if lower == "localhost" || lower.ends_with(".localhost") {
        return true;
    }
    host.parse::<IpAddr>().is_ok_and(|ip| ip.is_loopback())
}

/// Subset of Go `httpproxy.Config` used for direct-path proxy selection.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ProxyConfig {
    pub http_proxy: String,
    pub https_proxy: String,
    pub no_proxy: String,
}

impl ProxyConfig {
    /// Go `httpproxy.FromEnvironment` (upper-case names win).
    pub fn from_environment() -> Self {
        let env_any = |names: [&str; 2]| {
            names
                .iter()
                .find_map(|name| std::env::var(name).ok().filter(|v| !v.is_empty()))
                .unwrap_or_default()
        };
        Self {
            http_proxy: env_any(["HTTP_PROXY", "http_proxy"]),
            https_proxy: env_any(["HTTPS_PROXY", "https_proxy"]),
            no_proxy: env_any(["NO_PROXY", "no_proxy"]),
        }
    }
}

pub type ProxyFunc = Arc<dyn Fn(&Url) -> Option<Url> + Send + Sync>;

/// Go `proxyFunc(config)`: the proxy for a request URL, `None` for direct.
/// Go also returns an error for an unparsable proxy setting; here such a
/// setting selects no proxy.
pub fn proxy_func(config: ProxyConfig) -> ProxyFunc {
    let http_proxy = parse_proxy(&config.http_proxy);
    let https_proxy = parse_proxy(&config.https_proxy);
    let no_proxy = NoProxy::parse(&config.no_proxy);
    Arc::new(move |url: &Url| {
        let proxy = match url.scheme() {
            "https" => https_proxy.as_ref(),
            "http" => http_proxy.as_ref(),
            _ => None,
        }?;
        no_proxy.use_proxy(url).then(|| proxy.clone())
    })
}

/// Go `httpproxy.parseProxy`: a scheme-less value is read as `http://`.
fn parse_proxy(value: &str) -> Option<Url> {
    if value.is_empty() {
        return None;
    }
    match Url::parse(value) {
        Ok(url) if url.host_str().is_some_and(|h| !h.is_empty()) => Some(url),
        _ => Url::parse(&format!("http://{value}")).ok(),
    }
}

enum NoProxyMatcher {
    All,
    Cidr(IpAddr, u32),
    Ip(IpAddr, String),
    Domain {
        host: String,
        port: String,
        match_host: bool,
    },
}

struct NoProxy(Vec<NoProxyMatcher>);

impl NoProxy {
    /// Go `httpproxy.config.init`.
    fn parse(value: &str) -> Self {
        let mut matchers = Vec::new();
        for entry in value.split(',') {
            let entry = entry.trim().to_lowercase();
            if entry.is_empty() {
                continue;
            }
            if entry == "*" {
                return Self(vec![NoProxyMatcher::All]);
            }
            if let Some(cidr) = parse_cidr(&entry) {
                matchers.push(cidr);
                continue;
            }
            let (host, port) = split_host_port(&entry).unwrap_or((entry.clone(), String::new()));
            if let Ok(ip) = host.parse::<IpAddr>() {
                matchers.push(NoProxyMatcher::Ip(ip, port));
                continue;
            }
            if host.is_empty() {
                continue;
            }
            let host = match host.strip_prefix("*.") {
                Some(rest) => format!(".{rest}"),
                None => host,
            };
            let (host, match_host) = if host.starts_with('.') {
                (host, false)
            } else {
                (format!(".{host}"), true)
            };
            matchers.push(NoProxyMatcher::Domain {
                host,
                port,
                match_host,
            });
        }
        Self(matchers)
    }

    /// Go `httpproxy.config.useProxy`.
    fn use_proxy(&self, url: &Url) -> bool {
        let host = hostname(url).to_lowercase();
        if host.is_empty() {
            return true;
        }
        let port = url
            .port_or_known_default()
            .map(|p| p.to_string())
            .unwrap_or_default();
        if host == "localhost" {
            return false;
        }
        let ip = host.parse::<IpAddr>().ok();
        if ip.is_some_and(|ip| ip.is_loopback()) {
            return false;
        }
        !self.0.iter().any(|matcher| match matcher {
            NoProxyMatcher::All => true,
            NoProxyMatcher::Cidr(net, bits) => ip.is_some_and(|ip| cidr_contains(*net, *bits, ip)),
            NoProxyMatcher::Ip(want, want_port) => {
                ip == Some(*want) && (want_port.is_empty() || *want_port == port)
            }
            NoProxyMatcher::Domain {
                host: suffix,
                port: want_port,
                match_host,
            } => {
                (host.ends_with(suffix.as_str()) || (*match_host && host == suffix[1..]))
                    && (want_port.is_empty() || *want_port == port)
            }
        })
    }
}

/// Go `net.SplitHostPort` for NO_PROXY entries (brackets stripped).
fn split_host_port(entry: &str) -> Option<(String, String)> {
    if let Some(rest) = entry.strip_prefix('[') {
        let (host, port) = rest.split_once("]:")?;
        return Some((host.to_owned(), port.to_owned()));
    }
    let (host, port) = entry.rsplit_once(':')?;
    if host.contains(':') {
        return None;
    }
    Some((host.to_owned(), port.to_owned()))
}

fn parse_cidr(entry: &str) -> Option<NoProxyMatcher> {
    let (addr, bits) = entry.split_once('/')?;
    let ip = addr.parse::<IpAddr>().ok()?;
    let bits = bits.parse::<u32>().ok()?;
    let max = if ip.is_ipv4() { 32 } else { 128 };
    (bits <= max).then_some(NoProxyMatcher::Cidr(ip, bits))
}

fn cidr_contains(net: IpAddr, bits: u32, ip: IpAddr) -> bool {
    let (net, ip, width) = match (net, ip) {
        (IpAddr::V4(n), IpAddr::V4(i)) => (u128::from(u32::from(n)), u128::from(u32::from(i)), 32),
        (IpAddr::V6(n), IpAddr::V6(i)) => (u128::from(n), u128::from(i), 128),
        _ => return false,
    };
    if bits == 0 {
        return true;
    }
    let shift = width - bits;
    (net >> shift) == (ip >> shift)
}

#[cfg(test)]
#[path = "desktop_transport_test.rs"]
mod tests;
