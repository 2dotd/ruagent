//! Port of Go's `pkg/httpsec/host.go`: the DNS-rebinding host guard
//! (`LoopbackHost`/`isLoopbackHost`) and the listener auth check
//! (`ValidateListenerAuth`).
//!
//! Go ships `LoopbackHost` as an `http.Handler` wrapper; this port exposes the
//! check as a plain predicate ([`host_header_allowed`]) plus a tower
//! `Layer`/`Service` pair ([`loopback_host`]) that composes with any service
//! stack (axum's `Router::layer` included — see the composition test in
//! `mod.rs`). Rejection mirrors Go's `http.Error(w, "invalid Host header",
//! 403)` exactly: status, `Content-Type`, `X-Content-Type-Options`, and the
//! `"invalid Host header\n"` body.

use std::future::Future;
use std::net::{IpAddr, SocketAddr};
use std::path::PathBuf;
use std::pin::Pin;
use std::task::{Context, Poll};

use http::header::{CONTENT_TYPE, X_CONTENT_TYPE_OPTIONS};
use http::{HeaderValue, Request, Response, StatusCode};
use tower_layer::Layer;
use tower_service::Service;

use super::origin::{hostname_of, parse_host};

/// Body Go's `http.Error` writes for the rejection.
const INVALID_HOST_BODY: &str = "invalid Host header\n";

// ---------------------------------------------------------------------------
// Predicates
// ---------------------------------------------------------------------------

/// Go's `isLoopbackHost`: the literal name `localhost` (case-insensitive) or
/// a loopback IP address.
///
/// Deviation: Go compares with `strings.EqualFold` (Unicode simple case
/// folding); this port folds ASCII only. Clients never send non-ASCII Host
/// headers (IDNA hosts are punycode on the wire), so the port is stricter and
/// fails closed.
pub fn is_loopback_host(host: &str) -> bool {
    host.eq_ignore_ascii_case("localhost")
        || go_parse_ip(host).is_some_and(|ip| ip_is_loopback(&ip))
}

/// The Host value Go's server exposes as `r.Host`: the `Host` header, falling
/// back to the URI authority (HTTP/2 delivers `:authority` there). A present
/// but non-UTF-8 header yields `None` → rejected (fail closed; Go would parse
/// the raw bytes, which never name a loopback host through a valid header).
fn request_host<ReqBody>(req: &Request<ReqBody>) -> Option<&str> {
    match req.headers().get(http::header::HOST) {
        Some(value) => value.to_str().ok(),
        None => req.uri().authority().map(|authority| authority.as_str()),
    }
}

/// The `LoopbackHost` handler check on `r.Host` (Go: `url.Parse("//" + r.Host)`
/// then `err != nil || u.Host != r.Host || u.User != nil ||
/// !isLoopbackHost(u.Hostname())`).
///
/// Returns `true` only when the host parses as a userinfo-free authority,
/// cleans to itself byte-for-byte (catching tails like `/path` and any
/// percent-escaping), and names a loopback host.
pub fn host_header_allowed(host: &str) -> bool {
    // The authority ends at the first '/', '?', or '#'; anything past it makes
    // Go's u.Host != r.Host (rejected).
    let authority = match host.find(['/', '?', '#']) {
        Some(i) => &host[..i],
        None => host,
    };
    // An '@' in the authority means either userinfo (u.User != nil → 403) or
    // an invalid authority (parse error → 403); Go rejects both, so reject.
    if authority.contains('@') {
        return false;
    }
    // Go parses "//" + r.Host, i.e. with an empty scheme.
    let Ok(cleaned) = parse_host("", authority) else {
        return false;
    };
    // Go's u.Host != r.Host: u.Host is the cleaned authority; any tail or
    // percent-cleaning makes the two differ (unescape only shrinks or keeps
    // length, so equality implies the authority is host and escape-free).
    if cleaned != host.as_bytes() {
        return false;
    }
    is_loopback_host(hostname_of(authority))
}

/// Go's `net.ParseIP` (Go 1.17+ delegates to `netip.ParseAddr`, then rejects
/// zone addresses via `ip.Zone() != ""`). Rust std parsers match netip's
/// acceptance rules for everything httpsec can reach (verified empirically —
/// docs/port/httpsec.md): leading-zero octets, five-octet v4, and short forms
/// like `127.1` are rejected by both; std's `Ipv6Addr` rejects `%` zones that
/// netip accepts but Go's ParseIP then drops — same result.
///
/// No string parses as both families (v4 requires a dotless-colon dotted
/// quad, v6 requires colons), so try-v4-then-v6 mirrors netip's dispatch.
fn go_parse_ip(s: &str) -> Option<IpAddr> {
    if let Ok(v4) = s.parse::<std::net::Ipv4Addr>() {
        return Some(IpAddr::V4(v4));
    }
    s.parse::<std::net::Ipv6Addr>().ok().map(IpAddr::V6)
}

/// Go's `net.IP.IsLoopback`: `To4() != nil` — IPv4-mapped v6 only, never
/// 4-in-6 (`::127.0.0.1`) — checks `ip4[0] == 127`; otherwise checks
/// `Equal(::1)`. `to_ipv4_mapped` returns None for 4-in-6 and std's
/// `is_loopback` is `== ::1`, so the mirror is exact.
fn ip_is_loopback(ip: &IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => v4.is_loopback(), // 127.0.0.0/8 == octets()[0] == 127
        IpAddr::V6(v6) => {
            v6.to_ipv4_mapped().is_some_and(|v4| v4.is_loopback()) || v6.is_loopback()
        }
    }
}

// ---------------------------------------------------------------------------
// LoopbackHost middleware (tower Layer + Service)
// ---------------------------------------------------------------------------

/// Go's `httpsec.LoopbackHost` as a tower layer: compose with
/// `router.layer(loopback_host())`.
#[derive(Clone, Copy, Debug)]
pub struct LoopbackHostLayer;

/// Layer constructor mirroring Go's `httpsec.LoopbackHost`.
pub fn loopback_host() -> LoopbackHostLayer {
    LoopbackHostLayer
}

impl<S> Layer<S> for LoopbackHostLayer {
    type Service = LoopbackHostService<S>;

    fn layer(&self, inner: S) -> Self::Service {
        LoopbackHostService { inner }
    }
}

/// Middleware rejecting DNS-rebinding hosts on unauthenticated TCP listeners.
/// Local sockets should not use it: their clients may use synthetic hostnames
/// (Go doc comment).
#[derive(Clone)]
pub struct LoopbackHostService<S> {
    inner: S,
}

impl<ReqBody, ResBody, S> Service<Request<ReqBody>> for LoopbackHostService<S>
where
    S: Service<Request<ReqBody>, Response = Response<ResBody>>,
    S::Future: Send + 'static,
    S::Error: Send + 'static,
    // The rejection body is Go's fixed text; axum's `Body` and
    // `Full<Bytes>` both satisfy `From<&'static str>`. Send keeps the boxed
    // future Send and 'static keeps it boxed (axum's `Router::layer` bounds).
    ResBody: From<&'static str> + Send + 'static,
{
    type Response = Response<ResBody>;
    type Error = S::Error;
    type Future =
        Pin<Box<dyn Future<Output = Result<Response<ResBody>, S::Error>> + Send + 'static>>;

    fn poll_ready(&mut self, cx: &mut Context<'_>) -> Poll<Result<(), Self::Error>> {
        self.inner.poll_ready(cx)
    }

    fn call(&mut self, req: Request<ReqBody>) -> Self::Future {
        // Go reads r.Host; a missing Host maps to Go's "" → reject.
        if request_host(&req).is_none_or(|host| !host_header_allowed(host)) {
            return Box::pin(std::future::ready(Ok(forbidden_host_response::<ResBody>())));
        }
        Box::pin(self.inner.call(req))
    }
}

/// Go's `http.Error(w, "invalid Host header", http.StatusForbidden)`:
/// 403 + text/plain + nosniff + the message body with a trailing newline.
fn forbidden_host_response<ResBody: From<&'static str>>() -> Response<ResBody> {
    let mut res = Response::new(ResBody::from(INVALID_HOST_BODY));
    *res.status_mut() = StatusCode::FORBIDDEN;
    let headers = res.headers_mut();
    headers.insert(CONTENT_TYPE, HeaderValue::from_static("text/plain; charset=utf-8"));
    headers.insert(
        X_CONTENT_TYPE_OPTIONS,
        HeaderValue::from_static("nosniff"),
    );
    res
}

// ---------------------------------------------------------------------------
// ValidateListenerAuth
// ---------------------------------------------------------------------------

/// A listener address in the shape Go's `ValidateListenerAuth` accepts: a TCP
/// address or a Unix socket path (Go's `net.Addr` type switch → this enum).
///
/// Deviation: Go's `*net.TCPAddr` can carry a nil IP (the "unspecified" test
/// case); `SocketAddr` always has a concrete IP. A nil-IP listener behaves
/// identically to an unspecified one in Go (non-loopback → error), so the
/// wildcard cases (`0.0.0.0` / `::`) cover the semantics.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ListenerAddr {
    Tcp(SocketAddr),
    Unix(PathBuf),
}

/// Go's `httpsec.ValidateListenerAuth`: TCP listeners bound to a non-loopback
/// address require an auth token. Checking the bound address also covers
/// inherited file-descriptor listeners.
pub fn validate_listener_auth(addr: &ListenerAddr, token: &str) -> Result<(), String> {
    match addr {
        ListenerAddr::Tcp(socket) if token.is_empty() && !ip_is_loopback(&socket.ip()) => {
            Err(LISTENER_AUTH_ERROR.to_string())
        }
        ListenerAddr::Tcp(_) | ListenerAddr::Unix(_) => Ok(()),
    }
}

const LISTENER_AUTH_ERROR: &str = "non-loopback TCP listeners require --auth-token; use a loopback address or local socket for unauthenticated access";

#[cfg(test)]
mod tests {
    use super::*;
    use bytes::Bytes;
    use http::{header, Method};
    use http_body_util::Full;
    use std::convert::Infallible;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::Arc;

    // -----------------------------------------------------------------------
    // Framework-free Service driving: an echo inner service records whether
    // it ran, mirroring Go's `called` flag.
    // -----------------------------------------------------------------------

    #[derive(Clone)]
    struct Echo {
        called: Arc<AtomicBool>,
    }

    impl Service<Request<Full<Bytes>>> for Echo {
        type Response = Response<Full<Bytes>>;
        type Error = Infallible;
        type Future = std::future::Ready<Result<Response<Full<Bytes>>, Infallible>>;

        fn poll_ready(&mut self, _: &mut Context<'_>) -> Poll<Result<(), Self::Error>> {
            Poll::Ready(Ok(()))
        }

        fn call(&mut self, _req: Request<Full<Bytes>>) -> Self::Future {
            self.called.store(true, Ordering::SeqCst);
            // Go's test handler writes 204 (http.StatusNoContent).
            std::future::ready(Ok(Response::builder()
                .status(StatusCode::NO_CONTENT)
                .body(Full::new(Bytes::from("inner")))
                .expect("inner response")))
        }
    }

    /// Drives the LoopbackHost middleware with `host` as the Host header plus
    /// Go's decoy headers (Origin, Sec-Fetch-Site, X-Forwarded-Host,
    /// Forwarded — the Go test sets them to prove only r.Host is read).
    /// Returns (status, inner-called).
    async fn loopback_host_case(host: &str) -> (u16, bool) {
        let called = Arc::new(AtomicBool::new(false));
        let mut svc = loopback_host().layer(Echo {
            called: called.clone(),
        });
        let req = Request::builder()
            .method(Method::GET)
            .uri("/")
            .header(header::HOST, host)
            .header("origin", format!("http://{host}"))
            .header("sec-fetch-site", "same-origin")
            .header("x-forwarded-host", "localhost")
            .header("forwarded", "host=localhost")
            .body(Full::new(Bytes::new()))
            .expect("request");
        let res = svc.call(req).await.expect("infallible");
        (res.status().as_u16(), called.load(Ordering::SeqCst))
    }

    /// One macro-generated test per Go TestLoopbackHost subcase: status must
    /// match (204 vs 403) and the inner service must run iff allowed.
    macro_rules! go_loopback_case {
        ($name:ident, $host:expr, $want:expr) => {
            #[tokio::test]
            async fn $name() {
                let (status, called) = loopback_host_case($host).await;
                assert_eq!(status, $want, "host {:?}", $host);
                assert_eq!(called, $want == 204, "host {:?}", $host);
            }
        };
    }

    // -----------------------------------------------------------------------
    // Go TestLoopbackHost (pkg/httpsec/host_test.go) — all 21 cases, 1:1.
    // -----------------------------------------------------------------------

    go_loopback_case!(go_localhost, "localhost", 204);
    go_loopback_case!(go_local_host_upper_port, "LOCALHOST:8080", 204);
    go_loopback_case!(go_ipv4_loopback_port, "127.0.0.1:8080", 204);
    go_loopback_case!(go_ipv4_127_0_0_2, "127.0.0.2", 204);
    go_loopback_case!(go_bracketed_v6_port, "[::1]:8080", 204);
    go_loopback_case!(go_bracketed_v6, "[::1]", 204);
    go_loopback_case!(go_bracketed_v4_mapped, "[::ffff:127.0.0.1]:8080", 204);
    go_loopback_case!(go_attacker_port, "attacker.example:8080", 403);
    go_loopback_case!(go_subdomain_attacker, "localhost.attacker.example", 403);
    go_loopback_case!(go_private_port, "192.168.1.1:8080", 403);
    go_loopback_case!(go_wildcard_v4_port, "0.0.0.0:8080", 403);
    go_loopback_case!(go_wildcard_v6_port, "[::]:8080", 403);
    go_loopback_case!(go_underscore, "_", 403);
    go_loopback_case!(go_agent, "agent", 403);
    go_loopback_case!(go_empty_host, "", 403);
    go_loopback_case!(go_userinfo_attacker, "localhost@attacker.example", 403);
    go_loopback_case!(go_userinfo_host, "attacker.example@localhost", 403);
    go_loopback_case!(go_path, "localhost/path", 403);
    go_loopback_case!(go_query, "localhost?query", 403);
    go_loopback_case!(go_fragment, "localhost#fragment", 403);
    go_loopback_case!(go_bad_port, "localhost:bad-port", 403);

    // -----------------------------------------------------------------------
    // Rejection shape — Go's http.Error details (the Go test only asserts the
    // status; the body/headers are pinned here for fidelity).
    // -----------------------------------------------------------------------

    #[tokio::test]
    async fn rejection_response_shape() {
        let res: Response<Full<Bytes>> = forbidden_host_response();
        assert_eq!(res.status(), StatusCode::FORBIDDEN);
        assert_eq!(
            res.headers().get(CONTENT_TYPE).unwrap(),
            "text/plain; charset=utf-8"
        );
        assert_eq!(res.headers().get(X_CONTENT_TYPE_OPTIONS).unwrap(), "nosniff");
        use http_body_util::BodyExt;
        let body = res.into_body().collect().await.unwrap().to_bytes();
        assert_eq!(&body[..], b"invalid Host header\n");
    }

    // -----------------------------------------------------------------------
    // Predicate edges — hosts a real server cannot deliver through a valid
    // Host header (control bytes, non-UTF-8) are covered at the predicate
    // level; http::Request rejects them at parse time, exactly like Go's
    // real server (only httptest bypasses that).
    // -----------------------------------------------------------------------

    #[test]
    fn localhost_with_empty_port() {
        // Go: validOptionalPort(":") passes → u.Host == r.Host → hostname
        // "localhost" → 204.
        assert!(host_header_allowed("localhost:"));
    }

    #[test]
    fn port_only_hostnames() {
        // hostname_of(":99999") == "" → not loopback → 403 in both.
        assert!(!host_header_allowed(":99999"));
        assert!(!host_header_allowed(":0"));
        // No port range check in Go's validOptionalPort, so :99999 parses;
        // 127.0.0.1 is loopback regardless of port.
        assert!(host_header_allowed("127.0.0.1:99999"));
    }

    #[test]
    fn trailing_dot_host() {
        // "localhost." is neither EqualFold("localhost") nor a valid IP.
        assert!(!host_header_allowed("localhost."));
    }

    #[test]
    fn percent_escaped_host_rejected() {
        // Cleaned host != raw host (Go: u.Host != r.Host) → 403.
        assert!(!host_header_allowed("loc%25host"));
        assert!(!host_header_allowed("loc%41lhost"));
    }

    #[test]
    fn control_character_host() {
        // Unreachable through a parsed request; the predicate still rejects
        // (Go: url.Parse's CTL pre-check → 403).
        assert!(!host_header_allowed("local\nhost"));
        assert!(!host_header_allowed("local\x00host"));
    }

    #[test]
    fn bare_ipv6_needs_brackets() {
        // Go: parseHost("::1") → first-colon port check fails → 403.
        assert!(!host_header_allowed("::1"));
        assert!(!host_header_allowed("::ffff:127.0.0.2"));
        // The predicate itself knows the address is loopback.
        assert!(is_loopback_host("::1"));
        assert!(is_loopback_host("::ffff:127.0.0.2"));
    }

    #[test]
    fn unclosed_bracket_host() {
        assert!(!host_header_allowed("[::1"));
    }

    #[test]
    fn leading_zero_ipv4() {
        // Go ParseIP("127.00.0.1") == nil (netip rejects leading zeros).
        assert!(!host_header_allowed("127.00.0.1"));
        assert!(!is_loopback_host("127.00.0.1"));
    }

    #[test]
    fn bracketed_zone_id_rejected() {
        // DEVIATION (docs/port/httpsec.md): Go accepts "[fe80::1%25en0]" but
        // then rejects it in LoopbackHost anyway (u.Host "[fe80::1%en0]" !=
        // r.Host), so the middleware outcome is identical (403).
        assert!(!host_header_allowed("[fe80::1%25en0]"));
        assert!(!host_header_allowed("[::1%25en0]"));
    }

    #[test]
    fn unicode_localhost_is_stricter() {
        // DEVIATION (docs/port/httpsec.md): Go's strings.EqualFold folds
        // Unicode (fullwidth ＬＯＣＡＬＨＯＳΤ → true → 204); the ASCII-only
        // port rejects → 403. Fail-closed; browsers never send this.
        assert!(!host_header_allowed("\u{ff2c}\u{ff2f}\u{ff24}\u{ff21}\u{ff25}\u{ff2a}\u{ff28}\u{ff27}\u{ff3f}"));
    }

    #[test]
    fn userinfo_with_at_in_tail_only() {
        // The '@' check mirrors Go's parseUser scope (authority only); a tail
        // '@' is caught by the cleaned != raw comparison.
        assert!(!host_header_allowed("localhost/@evil"));
        assert!(!host_header_allowed("localhost?u@x"));
    }

    #[test]
    fn is_loopback_host_table() {
        // Each row verified against Go's net.ParseIP + IsLoopback (Go 1.26).
        for (host, want) in [
            ("localhost", true),
            ("LOCALHOST", true),
            ("127.0.0.1", true),
            ("127.255.255.255", true),
            ("128.0.0.1", false),
            ("0.0.0.0", false),
            ("::1", true),
            ("::2", false),
            ("::", false),
            ("::ffff:127.0.0.1", true),
            ("::ffff:192.168.0.1", false),
            ("::127.0.0.1", false), // 4-in-6: Go To4() == nil, not ::1
            ("fe80::1%en0", false), // ParseIP rejects zones
            ("127.00.0.1", false),
            ("127.1", false),
            ("1.2.3.4.5", false),
            ("localhost.", false),
            ("", false),
            ("_", false),
            ("agent", false),
        ] {
            assert_eq!(is_loopback_host(host), want, "host {host:?}");
        }
    }

    // -----------------------------------------------------------------------
    // Go TestValidateListenerAuth (pkg/httpsec/host_test.go) — all 8 cases,
    // each run with token "" and "secret" like the Go table.
    // -----------------------------------------------------------------------

    fn tcp(ip: &str) -> ListenerAddr {
        ListenerAddr::Tcp(ip.parse().expect("test socket addr"))
    }

    #[test]
    fn go_ipv4_loopback() {
        let addr = tcp("127.0.0.1:0");
        assert!(validate_listener_auth(&addr, "").is_ok());
        assert!(validate_listener_auth(&addr, "secret").is_ok());
    }

    #[test]
    fn go_ipv6_loopback() {
        let addr = tcp("[::1]:0");
        assert!(validate_listener_auth(&addr, "").is_ok());
        assert!(validate_listener_auth(&addr, "secret").is_ok());
    }

    #[test]
    fn go_ipv4_wildcard() {
        let addr = tcp("0.0.0.0:0");
        let err = validate_listener_auth(&addr, "").unwrap_err();
        assert!(err.contains("require --auth-token"), "{err}");
        assert!(validate_listener_auth(&addr, "secret").is_ok());
    }

    #[test]
    fn go_ipv6_wildcard() {
        let addr = tcp("[::]:0");
        assert!(validate_listener_auth(&addr, "").is_err());
        assert!(validate_listener_auth(&addr, "secret").is_ok());
    }

    #[test]
    fn go_unspecified() {
        // Go's net.TCPAddr{} (nil IP) is unrepresentable as a SocketAddr;
        // nil-IP behaves identically to unspecified in Go (non-loopback →
        // error), so the wildcard cases above cover the semantics.
        for addr in [tcp("0.0.0.0:0"), tcp("[::]:0")] {
            assert!(validate_listener_auth(&addr, "").is_err());
            assert!(validate_listener_auth(&addr, "secret").is_ok());
        }
    }

    #[test]
    fn go_private() {
        let addr = tcp("192.168.1.1:0");
        assert!(validate_listener_auth(&addr, "").is_err());
        assert!(validate_listener_auth(&addr, "secret").is_ok());
    }

    #[test]
    fn go_public() {
        let addr = tcp("203.0.113.1:0");
        assert!(validate_listener_auth(&addr, "").is_err());
        assert!(validate_listener_auth(&addr, "secret").is_ok());
    }

    #[test]
    fn go_unix() {
        let addr = ListenerAddr::Unix(PathBuf::from("/tmp/agent.sock"));
        assert!(validate_listener_auth(&addr, "").is_ok());
        assert!(validate_listener_auth(&addr, "secret").is_ok());
    }

    #[test]
    fn listener_error_message_exact() {
        let err = validate_listener_auth(&tcp("10.0.0.1:0"), "").unwrap_err();
        assert_eq!(
            err,
            "non-loopback TCP listeners require --auth-token; use a loopback address or local socket for unauthenticated access"
        );
    }

    #[test]
    fn mapped_loopback_listener() {
        // Edge beyond the Go table: ::ffff:127.0.0.1 is loopback in Go
        // (To4 → 127.0.0.1) → no token required.
        let addr = tcp("[::ffff:127.0.0.1]:0");
        assert!(validate_listener_auth(&addr, "").is_ok());
    }
}