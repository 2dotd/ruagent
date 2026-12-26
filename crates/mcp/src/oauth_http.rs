//! SSRF-safe reqwest client for the OAuth flows (Go `httpclient.NewSafeClient`
//! / `httpclient.ClientForAllowPrivateIPs`, as used by
//! `pkg/tools/mcp/oauthflow.DefaultHTTPClient`).
//!
//! Deviation (docs/port/mcp.md): platform's wrapper is built on reqwest 0.12
//! while this crate must stay on reqwest 0.13 (rmcp's transport client pins
//! the same major), so the client types can't be shared across crates. This
//! module is a local re-build on reqwest 0.13 that reuses platform's *pure*
//! guard functions (`ssrf::is_public_ip` et al. — no client types involved),
//! keeping one implementation of the policy itself.
//!
//! Behaviour mirrors `ssrf::client_for_allow_private_ips`:
//! - allow_private_ips=false: DNS resolution filters out non-public
//!   addresses (defeats SSRF and DNS rebinding), IP-literal redirect hops
//!   are guarded, 10-hop bounded redirects, 30s connect/keepalive/overall
//!   timeouts.
//! - allow_private_ips=true: plain client, 10-hop bounded redirects.

// Staged port: wired into the OAuth transport in wave-1b-3; items are
// reachable only through oauthflow's staged helpers until the drivers
// (1b-4) land (house pattern: oauth.rs).
#![allow(dead_code)]

use std::collections::HashSet;
use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;

use ruagent_platform::httpclient::ssrf;
use url::Url;

/// Go `httpclient` dial timeout (platform `DIAL_TIMEOUT`).
const DIAL_TIMEOUT: Duration = Duration::from_secs(30);

/// Go `httpclient.BoundedRedirects(10)` cap.
const MAX_REDIRECTS: usize = 10;

/// Port of platform's `SsrfResolver` on reqwest 0.13: resolves hostnames to
/// public addresses only (or a configured proxy's), so the dialled IP is the
/// checked one.
struct SsrfResolver {
    /// Proxy allowlist hosts, lowercased, frozen at construction (Go).
    trusted_hosts: HashSet<String>,
}

impl SsrfResolver {
    fn new() -> Self {
        let trusted_hosts = ssrf::proxy_dial_allowlist()
            .iter()
            .filter_map(|p| {
                let (host, _) = p.rsplit_once(':')?;
                Some(host.to_ascii_lowercase())
            })
            .collect();
        Self { trusted_hosts }
    }
}

impl reqwest::dns::Resolve for SsrfResolver {
    fn resolve(&self, name: reqwest::dns::Name) -> reqwest::dns::Resolving {
        let host = name.as_str().to_string();
        let trusted = self.trusted_hosts.contains(&host.to_ascii_lowercase());
        Box::pin(async move {
            let addrs: Vec<SocketAddr> =
                tokio::net::lookup_host((host.as_str(), 0)).await?.collect();
            if trusted {
                return Ok(Box::new(addrs.into_iter()) as reqwest::dns::Addrs);
            }
            let mut first_err = None;
            let public: Vec<SocketAddr> = addrs
                .into_iter()
                .filter(|a| match ssrf::ssrf_dial_control(&a.to_string()) {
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
            Ok(Box::new(public.into_iter()) as reqwest::dns::Addrs)
        })
    }
}

/// IP-literal redirect hops must be public (a configured proxy is exempt);
/// domain hosts are checked by the resolver instead. Mirrors platform's
/// `guard_url_with` (the public `guard_url` takes an empty proxy set).
fn guard_hop(url: &Url, proxies: &HashSet<String>) -> Result<(), String> {
    let ip = match url.host() {
        Some(url::Host::Ipv4(ip)) => std::net::IpAddr::V4(ip),
        Some(url::Host::Ipv6(ip)) => std::net::IpAddr::V6(ip),
        _ => return Ok(()),
    };
    let addr = SocketAddr::new(ip, url.port_or_known_default().unwrap_or(80)).to_string();
    if proxies.contains(&ssrf::canonical_host_port(&addr)) {
        return Ok(());
    }
    ssrf::ssrf_dial_control(&addr)
}

/// Go `httpclient.BoundedRedirects` hop check, optionally with the SSRF
/// guard on each hop (platform `redirect_policy`'s `ssrf` flag).
fn redirect_policy(ssrf: bool) -> reqwest::redirect::Policy {
    let proxies = Arc::new(ssrf::proxy_dial_allowlist());
    reqwest::redirect::Policy::custom(move |attempt| {
        let hops = attempt.previous().len();
        let res = ssrf::check_bounded(hops, MAX_REDIRECTS).and_then(|()| {
            if ssrf {
                guard_hop(attempt.url(), &proxies)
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

/// Go `httpclient.ClientForAllowPrivateIPs` (30s wall-clock timeout, as the
/// OAuth flows pass): 10-hop bounded redirects; when `allow_private_ips` is
/// false the client is SSRF-safe as described in the module docs.
pub(crate) fn client_for_allow_private_ips(allow_private_ips: bool) -> reqwest::Client {
    let b = reqwest::Client::builder().timeout(DIAL_TIMEOUT);
    let b = if allow_private_ips {
        b.redirect(redirect_policy(false))
    } else {
        b.connect_timeout(DIAL_TIMEOUT)
            .tcp_keepalive(DIAL_TIMEOUT)
            .dns_resolver(Arc::new(SsrfResolver::new()))
            .redirect(redirect_policy(true))
    };
    b.build().expect("static reqwest client config")
}
