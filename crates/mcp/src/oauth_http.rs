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
//!
//! The host-scoped header layer of `pkg/tools/mcp/oauth_helpers.go`
//! (`oauthHTTPClientWithHeaders` / `hostScopedHeaderTransport`) lives here
//! too: reqwest 0.13 has no client middleware, so the OAuth channel's
//! "send a prepared request" seam is the [`OauthHttp`] trait instead of
//! Go's `http.RoundTripper` (deviation, docs/port/mcp.md).

// Staged port: the transport is wired into the remote client path and the
// standalone login (`oauth_login.rs`) reuses the plain-client helpers, but
// `client_with_headers` has no production caller until the wave-4 upstream
// header-resolver wiring lands — the allowance covers that one item (house
// pattern: oauth.rs staged items).
#![allow(dead_code)]

use std::collections::{BTreeMap, HashSet};
use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;

use futures::future::BoxFuture;
use reqwest::header::{HeaderName, HeaderValue};
use ruagent_platform::httpclient::ssrf;
use ruagent_platform::upstream;
use url::Url;

/// Go `httpclient` dial timeout (platform `DIAL_TIMEOUT`).
const DIAL_TIMEOUT: Duration = Duration::from_secs(30);

/// Go `oauthLoginHTTPClient` (oauth_login.go:27): the standalone CLI login
/// passes 5s to `httpclient.NewSafeClient` — a tighter wall-clock bound
/// than the runtime OAuth channel's 30s.
const LOGIN_TIMEOUT: Duration = Duration::from_secs(5);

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

/// Scheme + host + effective port, normalized for comparison (Go
/// `upstream.origin` semantics: lowercase, default ports folded away). The
/// session-remote redirect policy pins every hop to the endpoint's origin.
fn effective_origin(url: &Url) -> (String, String, u16) {
    let port = url
        .port_or_known_default()
        .unwrap_or(if url.scheme() == "https" { 443 } else { 80 });
    (
        url.scheme().to_ascii_lowercase(),
        url.host_str().unwrap_or("").to_ascii_lowercase(),
        port,
    )
}

/// Go's session-remote RoundTripper re-checks the origin on every hop (it
/// re-enters `RoundTrip`); reqwest follows redirects inside `execute()`, so
/// the policy is the counterpart: bounded hops, origin pinning, and the IP
/// -literal SSRF guard on each hop.
fn session_remote_redirect_policy(endpoint: &Url) -> reqwest::redirect::Policy {
    let origin = effective_origin(endpoint);
    let proxies = Arc::new(ssrf::proxy_dial_allowlist());
    reqwest::redirect::Policy::custom(move |attempt| {
        let hops = attempt.previous().len();
        let res = ssrf::check_bounded(hops, MAX_REDIRECTS).and_then(|()| {
            if effective_origin(attempt.url()) != origin {
                return Err("redirect leaves the configured origin".to_string());
            }
            guard_hop(attempt.url(), &proxies)
        });
        match res {
            Ok(()) => attempt.follow(),
            Err(e) => attempt.error(e),
        }
    })
}

/// SSRF-guarded builder: 30s wall-clock + connect + keepalive timeouts and
/// the public-IP DNS resolver. Shared by the guarded branch of
/// [`client_for_allow_private_ips`] and the session-remote client.
fn guarded_builder() -> reqwest::ClientBuilder {
    reqwest::Client::builder()
        .timeout(DIAL_TIMEOUT)
        .connect_timeout(DIAL_TIMEOUT)
        .tcp_keepalive(DIAL_TIMEOUT)
        .dns_resolver(Arc::new(SsrfResolver::new()))
}

/// Go `httpclient.ClientForAllowPrivateIPs` (30s wall-clock timeout, as the
/// OAuth flows pass): 10-hop bounded redirects; when `allow_private_ips` is
/// false the client is SSRF-safe as described in the module docs.
pub(crate) fn client_for_allow_private_ips(allow_private_ips: bool) -> reqwest::Client {
    let b = if allow_private_ips {
        reqwest::Client::builder()
            .timeout(DIAL_TIMEOUT)
            .redirect(redirect_policy(false))
    } else {
        guarded_builder().redirect(redirect_policy(true))
    };
    b.build().expect("static reqwest client config")
}

/// Go `sessionRemoteClient`'s per-connection base client, built once per
/// `initialize` (session_remote.go:65). Go dials through a bare SSRF-safe
/// transport (`httpclient.TransportForAllowPrivateIPs(false)`): a dial timeout
/// and keepalive but **no** wall-clock total timeout, so long-lived SSE
/// streams survive (reqwest's `Client::timeout` is wall-clock and would kill
/// them, so it is deliberately not set). reqwest's cookie store is per-client,
/// so a fresh client per connection reproduces Go's per-connection cookie jar.
/// Redirects are pinned to the endpoint origin (Go's RoundTripper re-checks
/// origin per hop). `guarded` adds the SSRF DNS resolver; the session-remote
/// test seam passes `false` to reach a local (private) server.
pub(crate) fn session_remote_client(endpoint: &Url, guarded: bool) -> reqwest::Client {
    let mut b = reqwest::Client::builder()
        .connect_timeout(DIAL_TIMEOUT)
        .tcp_keepalive(DIAL_TIMEOUT)
        .cookie_store(true)
        .redirect(session_remote_redirect_policy(endpoint));
    if guarded {
        b = b.dns_resolver(Arc::new(SsrfResolver::new()));
    }
    b.build().expect("static reqwest client config")
}

/// Go `httpclient.NewSafeClient(5*time.Second, false)` behind
/// `oauthLoginHTTPClient` (oauth_login.go:27-30): the standalone CLI
/// login's SSRF-safe client with a 5s wall-clock bound — tighter than the
/// runtime OAuth channel's 30s. Tests replace it through the
/// `set_oauth_login_http_client_for_testing` seam in `oauth_login.rs`
/// (Go's `setOAuthLoginHTTPClientForTesting`).
pub(crate) fn oauth_login_base_client() -> reqwest::Client {
    reqwest::Client::builder()
        .timeout(LOGIN_TIMEOUT)
        .connect_timeout(LOGIN_TIMEOUT)
        .tcp_keepalive(LOGIN_TIMEOUT)
        .dns_resolver(Arc::new(SsrfResolver::new()))
        .redirect(redirect_policy(true))
        .build()
        .expect("static reqwest client config")
}

// ---- oauth_helpers.go:77-164 (host-scoped header client) ----

/// The OAuth channel's "send a prepared request" seam. Go's OAuth helpers
/// take a `*http.Client` and layer headers through its `http.RoundTripper`
/// (`hostScopedHeaderTransport`); reqwest 0.13 has no client middleware, so
/// the flows call this trait instead. Implemented by the plain client and
/// by the host-scoped wrapper ([`HostScopedHeaderClient`]).
///
/// Deviation (docs/port/mcp.md): Go resolves the configured header values
/// per request through `upstream.HeaderResolver(ctx, headers)` — the request's
/// context carries the inbound `${headers.X}` values. The Rust resolver
/// closure has no request context to hand it (reqwest requests carry none),
/// so it runs against a background context — the same deviation
/// `remote::PerRequestEnvClient` documents; the wave-4 upstream wiring can
/// widen this seam when real per-request contexts arrive.
pub(crate) trait OauthHttp: Send + Sync {
    /// The underlying client, for building requests (`RequestBuilder`).
    fn raw(&self) -> &reqwest::Client;
    /// Go `RoundTrip`.
    fn execute(
        &self,
        req: reqwest::Request,
    ) -> BoxFuture<'_, std::result::Result<reqwest::Response, reqwest::Error>>;
}

impl OauthHttp for reqwest::Client {
    fn raw(&self) -> &reqwest::Client {
        self
    }

    fn execute(
        &self,
        req: reqwest::Request,
    ) -> BoxFuture<'_, std::result::Result<reqwest::Response, reqwest::Error>> {
        Box::pin(reqwest::Client::execute(self, req))
    }
}

/// Go `remoteMCPClient.expandHeaders` (remote.go:353) as the OAuth channel's
/// resolver: re-resolves the configured header templates (env-backed
/// `${env.X}` values stay as fresh as on the main channel) once per request.
pub(crate) type OAuthHeaderResolver =
    Arc<dyn Fn() -> BoxFuture<'static, BTreeMap<String, String>> + Send + Sync>;

/// Go `hostScopedHeaderTransport` (oauth_helpers.go:135): applies the
/// configured custom headers only to requests that target the MCP server's
/// own host AND origin; every other request (an OAuth call to a
/// third-party authorization server advertised in server metadata) goes
/// through `base` unchanged so configured credentials are never forwarded
/// off-host.
///
/// Go stacks two checks — the outer host compare plus the inner
/// `headerTransport` origin compare (pinned to rawURL); both are kept, and
/// the origin check subsumes the host one in practice. Deviation: Go's
/// inner transport also refuses HTTPS-downgrade redirects, unreachable
/// here because reqwest follows redirects inside `base.execute` (the base
/// client's bounded-redirect policy guards every hop instead).
pub(crate) struct HostScopedHeaderClient {
    /// Normalized configured host (Go `t.host`).
    pub(crate) host: String,
    /// rawURL the inner transport pins its origin to (Go `t.withHeaders`).
    origin: String,
    /// Configured header templates, resolved per request.
    headers: BTreeMap<String, String>,
    resolve: OAuthHeaderResolver,
    base: reqwest::Client,
}

impl HostScopedHeaderClient {
    fn host_matches(&self, url: &Url) -> bool {
        self.host
            .eq_ignore_ascii_case(&host_without_default_port(url))
    }
}

impl OauthHttp for HostScopedHeaderClient {
    fn raw(&self) -> &reqwest::Client {
        &self.base
    }

    fn execute(
        &self,
        req: reqwest::Request,
    ) -> BoxFuture<'_, std::result::Result<reqwest::Response, reqwest::Error>> {
        if !self.host_matches(req.url()) || !upstream::same_origin(&self.origin, req.url()) {
            return Box::pin(self.base.execute(req));
        }
        Box::pin(async move {
            let headers = (self.resolve)().await;
            let mut req = req;
            for (name, value) in headers {
                // Go's `Header.Set` accepts any string; an invalid
                // reqwest name/value is skipped (the
                // session_remote.rs precedent).
                let (Ok(name), Ok(value)) = (
                    HeaderName::from_bytes(name.as_bytes()),
                    HeaderValue::from_str(&value),
                ) else {
                    continue;
                };
                req.headers_mut().insert(name, value);
            }
            self.base.execute(req).await
        })
    }
}

/// Go `oauthHTTPClientWithHeaders` (oauth_helpers.go:102): the client used
/// by the OAuth flow (protected-resource / authorization-server metadata
/// discovery, DCR, token exchange and refresh), with the configured custom
/// headers layered on top of the SSRF-safe (or allow_private_ips) client —
/// but ONLY for requests that target the MCP server's own host. An
/// unparsable URL or one without a host yields the plain client, as does an
/// empty header set.
pub(crate) fn client_with_headers(
    raw_url: &str,
    headers: &BTreeMap<String, String>,
    allow_private_ips: bool,
    resolve: OAuthHeaderResolver,
) -> OAuthHttpClient {
    let base = client_for_allow_private_ips(allow_private_ips);
    if headers.is_empty() {
        return OAuthHttpClient::Plain(base);
    }
    let Ok(parsed) = Url::parse(raw_url) else {
        return OAuthHttpClient::Plain(base);
    };
    let Some(host) = parsed.host_str() else {
        return OAuthHttpClient::Plain(base);
    };
    if host.is_empty() {
        return OAuthHttpClient::Plain(base);
    }
    OAuthHttpClient::HostScoped(Arc::new(HostScopedHeaderClient {
        host: host_without_default_port(&parsed),
        origin: raw_url.to_string(),
        headers: headers.clone(),
        resolve,
        base,
    }))
}

/// The OAuth channel's client: the plain SSRF-safe client, or the
/// host-scoped header wrapper (Go: one `*http.Client` either way).
#[derive(Clone)]
pub(crate) enum OAuthHttpClient {
    Plain(reqwest::Client),
    HostScoped(Arc<HostScopedHeaderClient>),
}

impl From<reqwest::Client> for OAuthHttpClient {
    fn from(client: reqwest::Client) -> Self {
        OAuthHttpClient::Plain(client)
    }
}

impl OauthHttp for OAuthHttpClient {
    fn raw(&self) -> &reqwest::Client {
        match self {
            OAuthHttpClient::Plain(c) => c,
            OAuthHttpClient::HostScoped(c) => c.raw(),
        }
    }

    fn execute(
        &self,
        req: reqwest::Request,
    ) -> BoxFuture<'_, std::result::Result<reqwest::Response, reqwest::Error>> {
        match self {
            OAuthHttpClient::Plain(c) => Box::pin(c.execute(req)),
            OAuthHttpClient::HostScoped(c) => c.execute(req),
        }
    }
}

/// Go `hostWithoutDefaultPort` (oauth_helpers.go:155): strips the scheme's
/// default port from the host so "mcp.example.com:443" and
/// "mcp.example.com" compare equal under https (likewise :80 under http). A
/// non-default or absent port is left untouched.
///
/// Both sides of the host-scoping comparison are normalised through this.
/// Deviation: takes a parsed `url::Url` — the url crate already drops a
/// spelled-out default port when parsing, so the request side is normalised
/// before this runs; the comparison stays case-insensitive like Go's
/// `strings.EqualFold`.
pub(crate) fn host_without_default_port(url: &Url) -> String {
    let host = url.host_str().unwrap_or_default();
    match url.port() {
        Some(port) => format!("{host}:{port}"),
        None => host.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn empty_headers() -> impl Fn() -> BoxFuture<'static, BTreeMap<String, String>> {
        || Box::pin(async { BTreeMap::new() })
    }

    /// Go `TestHostWithoutDefaultPort`-style rows (oauth_helpers_test.go):
    /// both sides normalise to the same host under either spelling.
    #[test]
    fn host_without_default_port_normalizes() {
        let with_port = Url::parse("https://mcp.example.com:443/mcp").unwrap();
        let without = Url::parse("https://mcp.example.com/.well-known/x").unwrap();
        assert_eq!(host_without_default_port(&with_port), "mcp.example.com");
        assert_eq!(
            host_without_default_port(&with_port),
            host_without_default_port(&without)
        );
        let custom = Url::parse("https://mcp.example.com:8443/mcp").unwrap();
        assert_eq!(host_without_default_port(&custom), "mcp.example.com:8443");
        let http = Url::parse("http://mcp.example.com:80/mcp").unwrap();
        assert_eq!(host_without_default_port(&http), "mcp.example.com");
    }

    /// Go `TestOAuthHTTPClientWithHeaders_StripsDefaultPort` (oauth_test.go:1088).
    #[test]
    fn client_with_headers_strips_default_port() {
        let headers = BTreeMap::from([(
            "X-Grafana-Url".to_string(),
            "https://instance.grafana.net/".to_string(),
        )]);
        let OAuthHttpClient::HostScoped(client) = client_with_headers(
            "https://mcp.example.com:443/mcp",
            &headers,
            false,
            Arc::new(empty_headers()),
        ) else {
            panic!("expected a host-scoped client when headers are configured");
        };
        assert_eq!(
            client.host, "mcp.example.com",
            "a configured standard :443 port must be stripped so it matches port-less discovery URLs"
        );
    }

    /// Go `TestOAuthHTTPClientWithHeaders_NoHeadersReturnsPlainClient` and
    /// the invalid-URL rows: no headers, unparsable URL, and host-less URL
    /// all yield the plain client.
    #[test]
    fn client_with_headers_without_headers_is_plain() {
        let resolver: OAuthHeaderResolver = Arc::new(empty_headers());
        assert!(matches!(
            client_with_headers(
                "https://mcp.example.com/mcp",
                &BTreeMap::new(),
                false,
                resolver.clone()
            ),
            OAuthHttpClient::Plain(_)
        ));
        let headers = BTreeMap::from([("X".to_string(), "1".to_string())]);
        assert!(matches!(
            client_with_headers("not a url", &headers, false, resolver.clone()),
            OAuthHttpClient::Plain(_)
        ));
        assert!(matches!(
            client_with_headers("mailto:a@b.c", &headers, false, resolver),
            OAuthHttpClient::Plain(_)
        ));
    }

    /// Go `TestHostScopedHeaderTransport_NormalizesRequestPort`
    /// (oauth_test.go:1103) in reqwest form: the header-bearing branch is
    /// chosen only for the configured origin, and both sides normalise
    /// default ports away. Deviation: Go observes the branch choice with
    /// two `roundTripFunc` markers around an injectable transport;
    /// reqwest 0.13 has no transport seam (the base is a concrete
    /// `reqwest::Client`), so the two-server form observes each branch at
    /// a real loopback server: the configured origin (A) must receive the
    /// header, a different origin (B) must not.
    #[tokio::test]
    async fn host_scoped_headers_attach_only_on_matching_origin() {
        /// Binds an ephemeral loopback listener, reads one request, records
        /// the X-Test header line it saw on the wire (lowercased; None if
        /// absent), and answers 200.
        async fn header_recording_server() -> (
            String,
            Arc<std::sync::Mutex<Option<Option<String>>>>,
            tokio::task::JoinHandle<()>,
        ) {
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let port = listener.local_addr().unwrap().port();
            let seen: Arc<std::sync::Mutex<Option<Option<String>>>> =
                Arc::new(std::sync::Mutex::new(None));
            let srv_seen = seen.clone();
            let server = tokio::spawn(async move {
                let Ok((stream, _)) = listener.accept().await else {
                    return;
                };
                use tokio::io::{AsyncReadExt, AsyncWriteExt};
                let (mut rd, mut wr) = stream.into_split();
                let mut buf = vec![0u8; 8192];
                let n = rd.read(&mut buf).await.unwrap_or(0);
                let head = String::from_utf8_lossy(&buf[..n]).to_string();
                let header = head
                    .lines()
                    .find(|l| l.to_ascii_lowercase().starts_with("x-test:"))
                    .map(str::to_ascii_lowercase);
                *srv_seen.lock().unwrap() = Some(header);
                let _ = wr
                    .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 0\r\n\r\n")
                    .await;
            });
            (format!("http://127.0.0.1:{port}/mcp"), seen, server)
        }

        let (origin_a, seen_a, srv_a) = header_recording_server().await;
        let (origin_b, seen_b, srv_b) = header_recording_server().await;

        let headers = BTreeMap::from([("X-Test".to_string(), "attached".to_string())]);
        let resolver_headers = headers.clone();
        let client = client_with_headers(
            &origin_a,
            &headers,
            true,
            Arc::new(move || {
                let resolver_headers = resolver_headers.clone();
                Box::pin(async move { resolver_headers })
            }),
        );
        let OAuthHttpClient::HostScoped(inner) = &client else {
            panic!("expected host-scoped");
        };

        // Same origin → headers attach.
        let req = inner.raw().get(&origin_a).build().unwrap();
        inner.execute(req).await.unwrap();
        // Different origin → the header-less branch. The base client is
        // shared, so the request still reaches B — minus the header.
        let req = inner.raw().get(&origin_b).build().unwrap();
        inner.execute(req).await.unwrap();

        assert_eq!(
            *seen_a.lock().unwrap(),
            Some(Some("x-test: attached".to_string())),
            "same-origin request must carry the configured header"
        );
        assert_eq!(
            *seen_b.lock().unwrap(),
            Some(None),
            "off-origin request must not carry it"
        );
        srv_a.abort();
        srv_b.abort();

        // Go :1103's normalisation point, observed directly (no socket):
        // a request that spells out :443 must match a configured host that
        // omits it, so it routes through the header-bearing branch.
        let norm = client_with_headers(
            "https://mcp.example.com/mcp",
            &BTreeMap::from([("X-Test".to_string(), "attached".to_string())]),
            false,
            Arc::new(empty_headers()),
        );
        let OAuthHttpClient::HostScoped(norm) = &norm else {
            panic!("expected host-scoped");
        };
        assert!(
            norm.host_matches(
                &Url::parse("https://mcp.example.com:443/.well-known/oauth-protected-resource")
                    .unwrap()
            ),
            "a request that spells out :443 must route through the header-bearing transport when the configured host omits it"
        );
    }
}
