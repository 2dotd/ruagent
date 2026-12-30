//! Port of docker-agent `pkg/httpclient/ssrf.go` and `safeclient.go`:
//! the SSRF-safe client and the redirect policies.
//!
//! Go enforces the guard in `net.Dialer.Control`, after DNS and before the
//! TCP handshake. reqwest has no dial hook, so the same check runs in two
//! places that together cover every dial:
//! - [`SsrfResolver`] filters DNS answers (defeats DNS rebinding: the
//!   checked addresses are the ones dialled);
//! - IP-literal hosts never reach the resolver, so they are checked on the
//!   request ([`guard_url`], [`SsrfGuard`] middleware) and on each redirect
//!   hop.
//!
//! Configured proxies (HTTP(S)_PROXY / ALL_PROXY) stay dialable even on
//! private addresses, as in Go. Docker Desktop's PAC proxy routing lives in
//! [`super::desktop_transport`].

use std::collections::HashSet;
use std::net::{IpAddr, Ipv6Addr, SocketAddr};
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use reqwest::dns::{Addrs, Name, Resolve, Resolving};
use reqwest::redirect::Policy;
use ruagent_core::Context;
use url::{Host, Url};

use super::{HttpError, HttpResult, Middleware, Next};

/// Go `DefaultToolHTTPTimeout`.
pub const DEFAULT_TOOL_HTTP_TIMEOUT: Duration = Duration::from_secs(30);
const DIAL_TIMEOUT: Duration = Duration::from_secs(30);

fn in_v6_prefix(ip: Ipv6Addr, prefix: [u16; 8], bits: u32) -> bool {
    let a = u128::from(ip);
    let p = u128::from(Ipv6Addr::from(prefix));
    let mask = if bits == 0 {
        0
    } else {
        u128::MAX << (128 - bits)
    };
    a & mask == p & mask
}

/// Go `IsPublicIP`: rejects loopback, RFC1918, link-local (incl. cloud
/// metadata), multicast, unspecified, CGNAT, 6to4, NAT64 and site-local.
/// IPv4-mapped IPv6 inherits the IPv4 classification.
pub fn is_public_ip(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => {
            let o = v4.octets();
            !(v4.is_loopback()
                || v4.is_private()
                || v4.is_link_local()
                || v4.is_multicast()
                || v4.is_unspecified()
                // RFC 6598 CGNAT 100.64.0.0/10.
                || (o[0] == 100 && (o[1] & 0xc0) == 64))
        }
        IpAddr::V6(v6) => {
            if let Some(v4) = v6.to_ipv4_mapped() {
                return is_public_ip(IpAddr::V4(v4));
            }
            !(v6.is_loopback()
                || v6.is_unspecified()
                || v6.is_multicast()
                // Go IsPrivate: fc00::/7; IsLinkLocalUnicast: fe80::/10.
                || in_v6_prefix(v6, [0xfc00, 0, 0, 0, 0, 0, 0, 0], 7)
                || in_v6_prefix(v6, [0xfe80, 0, 0, 0, 0, 0, 0, 0], 10)
                || in_v6_prefix(v6, [0x2002, 0, 0, 0, 0, 0, 0, 0], 16)
                || in_v6_prefix(v6, [0x64, 0xff9b, 0, 0, 0, 0, 0, 0], 96)
                || in_v6_prefix(v6, [0x64, 0xff9b, 1, 0, 0, 0, 0, 0], 48)
                || in_v6_prefix(v6, [0xfec0, 0, 0, 0, 0, 0, 0, 0], 10))
        }
    }
}

fn split_host_port(address: &str) -> Option<(&str, &str)> {
    if let Some(rest) = address.strip_prefix('[') {
        let (h, p) = rest.split_once("]:")?;
        return Some((h, p));
    }
    let (h, p) = address.rsplit_once(':')?;
    (!h.contains(':')).then_some((h, p))
}

/// Go `SSRFDialControl`: validates a resolved `host:port` dial address.
pub fn ssrf_dial_control(address: &str) -> Result<(), String> {
    let (host, _) = split_host_port(address)
        .ok_or_else(|| format!("parsing dial address {address:?}: missing port in address"))?;
    let ip: IpAddr = host
        .parse()
        .map_err(|_| format!("refusing to dial {host:?}: not a valid IP"))?;
    if !is_public_ip(ip) {
        return Err(format!("refusing to dial non-public address {ip}"));
    }
    Ok(())
}

/// Go `canonicalHostPort`: folds IPv4-mapped IPv6 to dotted quad.
pub fn canonical_host_port(address: &str) -> String {
    let Some((host, port)) = split_host_port(address) else {
        return address.into();
    };
    match host.parse::<IpAddr>() {
        Ok(IpAddr::V6(v6)) => match v6.to_ipv4_mapped() {
            Some(v4) => format!("{v4}:{port}"),
            None => format!("[{v6}]:{port}"),
        },
        Ok(IpAddr::V4(v4)) => format!("{v4}:{port}"),
        Err(_) => address.into(),
    }
}

/// Go `proxyHostPort`: canonical `host:port` of a proxy spec, never resolved.
pub fn proxy_host_port(spec: &str) -> String {
    if spec.is_empty() {
        return String::new();
    }
    let u = match Url::parse(spec) {
        Ok(u) if u.host_str().is_some_and(|h| !h.is_empty()) => u,
        _ => match Url::parse(&format!("http://{spec}")) {
            Ok(u) if u.host_str().is_some_and(|h| !h.is_empty()) => u,
            _ => return String::new(),
        },
    };
    let port = u.port().unwrap_or(match u.scheme() {
        "https" => 443,
        "socks5" | "socks5h" => 1080,
        _ => 80,
    });
    let host = match u.host() {
        Some(Host::Ipv6(v6)) => format!("[{v6}]"),
        Some(h) => h.to_string(),
        None => return String::new(),
    };
    canonical_host_port(&format!("{host}:{port}"))
}

/// Go `proxyDialAllowlist`: snapshot of the configured proxies.
pub fn proxy_dial_allowlist() -> HashSet<String> {
    [
        "HTTP_PROXY",
        "http_proxy",
        "HTTPS_PROXY",
        "https_proxy",
        "ALL_PROXY",
        "all_proxy",
    ]
    .iter()
    .filter_map(|k| std::env::var(k).ok())
    .map(|v| proxy_host_port(&v))
    .filter(|a| !a.is_empty())
    .collect()
}

/// IP-literal URLs must be public (a configured proxy is exempt). Hostnames
/// are checked by [`SsrfResolver`] instead.
pub fn guard_url(u: &Url) -> Result<(), String> {
    guard_url_with(u, &HashSet::new())
}

fn guard_url_with(u: &Url, proxies: &HashSet<String>) -> Result<(), String> {
    let ip = match u.host() {
        Some(Host::Ipv4(ip)) => IpAddr::V4(ip),
        Some(Host::Ipv6(ip)) => IpAddr::V6(ip),
        Some(Host::Domain(_)) => return Ok(()),
        None => return Err(format!("refusing to dial {:?}: not a valid IP", u.as_str())),
    };
    let port = u.port_or_known_default().unwrap_or(80);
    let addr = SocketAddr::new(ip, port).to_string();
    if proxies.contains(&canonical_host_port(&addr)) {
        return Ok(());
    }
    ssrf_dial_control(&addr)
}

/// DNS resolver that only returns public addresses (or a configured
/// proxy's), so the dialled IP is the checked one.
pub struct SsrfResolver {
    proxies: HashSet<String>,
}

impl SsrfResolver {
    /// The proxy allowlist is frozen at construction, as in Go.
    pub fn new() -> Self {
        Self {
            proxies: proxy_dial_allowlist(),
        }
    }
}

impl Default for SsrfResolver {
    fn default() -> Self {
        Self::new()
    }
}

impl Resolve for SsrfResolver {
    fn resolve(&self, name: Name) -> Resolving {
        let host = name.as_str().to_string();
        let trusted = self
            .proxies
            .iter()
            .any(|p| split_host_port(p).is_some_and(|(h, _)| h.eq_ignore_ascii_case(&host)));
        Box::pin(async move {
            let addrs: Vec<SocketAddr> =
                tokio::net::lookup_host((host.as_str(), 0)).await?.collect();
            if trusted {
                return Ok(Box::new(addrs.into_iter()) as Addrs);
            }
            let mut first_err = None;
            let public: Vec<SocketAddr> = addrs
                .into_iter()
                .filter(|a| match ssrf_dial_control(&a.to_string()) {
                    Ok(()) => true,
                    Err(e) => {
                        first_err.get_or_insert(e);
                        false
                    }
                })
                .collect();
            if public.is_empty() {
                let msg = first_err.unwrap_or_else(|| format!("no addresses for {host}"));
                return Err(msg.into());
            }
            Ok(Box::new(public.into_iter()) as Addrs)
        })
    }
}

/// Go `BoundedRedirects` check: `hops` is the number of prior requests.
pub fn check_bounded(hops: usize, max: usize) -> Result<(), String> {
    if hops >= max {
        return Err(format!("stopped after {max} redirects"));
    }
    Ok(())
}

/// Go `HTTPSOnlyRedirects` check.
pub fn check_https_only(u: &Url, hops: usize, max: usize) -> Result<(), String> {
    check_bounded(hops, max)?;
    if u.scheme() != "https" {
        return Err(format!(
            "refusing redirect to non-https URL {:?}",
            redacted(u)
        ));
    }
    Ok(())
}

/// Go `LocalhostOnlyRedirects` check.
pub fn check_localhost_only(u: &Url, hops: usize, max: usize) -> Result<(), String> {
    check_bounded(hops, max)?;
    if u.scheme() != "http" || u.host_str() != Some("localhost") {
        return Err(format!(
            "refusing redirect to non-localhost URL {:?}",
            redacted(u)
        ));
    }
    Ok(())
}

/// Go `url.URL.Redacted`: hides the password.
fn redacted(u: &Url) -> String {
    let mut u = u.clone();
    if u.password().is_some() {
        let _ = u.set_password(Some("xxxxx"));
    }
    u.to_string()
}

/// Redirect policy kinds (Go `CheckRedirect` constructors).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Redirects {
    Bounded(usize),
    HttpsOnly(usize),
    LocalhostOnly(usize),
}

/// Builds the reqwest policy; `ssrf` re-checks IP-literal hops.
pub fn redirect_policy(kind: Redirects, ssrf: bool) -> Policy {
    let proxies = Arc::new(proxy_dial_allowlist());
    Policy::custom(move |attempt| {
        let hops = attempt.previous().len();
        let res = match kind {
            Redirects::Bounded(n) => check_bounded(hops, n),
            Redirects::HttpsOnly(n) => check_https_only(attempt.url(), hops, n),
            Redirects::LocalhostOnly(n) => check_localhost_only(attempt.url(), hops, n),
        }
        .and_then(|()| {
            if ssrf {
                guard_url_with(attempt.url(), &proxies)
            } else {
                Ok(())
            }
        });
        match res {
            Ok(()) => attempt.follow(),
            Err(e) => attempt.error(e),
        }
    })
}

/// Go `NewSSRFSafeTransport` + client: hostnames go through
/// [`SsrfResolver`]; IP literals must be checked with [`guard_url`] (or the
/// [`SsrfGuard`] middleware) before sending.
pub fn ssrf_safe_client_builder(redirects: Redirects) -> reqwest::ClientBuilder {
    reqwest::Client::builder()
        .connect_timeout(DIAL_TIMEOUT)
        .tcp_keepalive(DIAL_TIMEOUT)
        .dns_resolver(Arc::new(SsrfResolver::new()))
        .redirect(redirect_policy(redirects, true))
}

/// Go `ClientForAllowPrivateIPs`: 10-hop bounded redirects.
pub fn client_for_allow_private_ips(timeout: Duration, allow_private_ips: bool) -> reqwest::Client {
    let b = if allow_private_ips {
        reqwest::Client::builder().redirect(redirect_policy(Redirects::Bounded(10), false))
    } else {
        ssrf_safe_client_builder(Redirects::Bounded(10))
    };
    b.timeout(timeout)
        .build()
        .expect("static reqwest client config")
}

/// Go `NewSafeClient`; `unsafe_for_tests` skips every guard.
pub fn new_safe_client(timeout: Duration, unsafe_for_tests: bool) -> reqwest::Client {
    if unsafe_for_tests {
        return reqwest::Client::builder()
            .timeout(timeout)
            .build()
            .expect("static reqwest client config");
    }
    client_for_allow_private_ips(timeout, false)
}

/// Middleware that refuses IP-literal requests to non-public addresses, for
/// [`super::HttpClient`] chains built over an SSRF-safe client.
pub struct SsrfGuard {
    proxies: HashSet<String>,
}

impl SsrfGuard {
    pub fn new() -> Self {
        Self {
            proxies: proxy_dial_allowlist(),
        }
    }
}

impl Default for SsrfGuard {
    fn default() -> Self {
        Self::new()
    }
}

#[async_trait]
impl Middleware for SsrfGuard {
    async fn handle(&self, ctx: &Context, req: reqwest::Request, next: Next<'_>) -> HttpResult {
        guard_url_with(req.url(), &self.proxies).map_err(HttpError::Other)?;
        next.run(ctx, req).await
    }
}

#[cfg(test)]
mod tests;
