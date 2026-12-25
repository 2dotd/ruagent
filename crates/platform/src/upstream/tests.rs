//! Port of docker-agent `pkg/upstream` tests (`headers_test.go`), 1:1 plus
//! edge/error paths. Go's `httptest` servers map to wiremock; Go's
//! `captureTransport` stub maps to wiremock's `received_requests` recorder
//! (reqwest responses cannot be synthesized offline).

use std::collections::HashMap;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;

use reqwest::header::{HeaderMap, HeaderValue};
use ruagent_core::Context;
use url::Url;
use wiremock::matchers::{method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

use super::*;

fn header_map(pairs: &[(&str, &str)]) -> HeaderMap {
    let mut h = HeaderMap::new();
    for (k, v) in pairs {
        // Owned HeaderName: the borrowed key must not escape the helper.
        let name = reqwest::header::HeaderName::from_bytes(k.as_bytes()).unwrap();
        let value = HeaderValue::from_str(v).unwrap();
        h.insert(name, value);
    }
    h
}

fn map(pairs: &[(&str, &str)]) -> HashMap<String, String> {
    pairs
        .iter()
        .map(|(k, v)| ((*k).to_string(), (*v).to_string()))
        .collect()
}

/// Base client for transport tests: redirects are NOT followed inside the
/// client, so each hop comes back through the transport like Go's
/// `http.Client` around a RoundTripper (see `drive_redirects`).
fn base_client() -> Arc<dyn Transport> {
    Arc::new(
        reqwest::Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .unwrap(),
    )
}

/// Go TestHeadersRoundTrip.
#[test]
fn headers_round_trip() {
    let h = header_map(&[("Authorization", "Bearer token123"), ("X-Custom", "value")]);

    let ctx = with_headers(&Context::background(), h);
    let got = headers_from_context(&ctx).expect("headers present");

    assert_eq!(got.get("Authorization").unwrap(), "Bearer token123");
    assert_eq!(got.get("X-Custom").unwrap(), "value");
}

/// Go TestHeadersFromContext_Empty.
#[test]
fn headers_from_context_empty() {
    assert!(headers_from_context(&Context::background()).is_none());
}

/// Go TestHandler_InjectsHeaders: the inner handler reads the headers back
/// from the request context. Go wraps an `http.Handler`; the Rust seam is
/// `with_request_headers` at the server entry point, so the "inner handler"
/// is a closure over the new context.
#[test]
fn handler_injects_headers() {
    let inner = |ctx: &Context| headers_from_context(ctx);

    let req_headers = header_map(&[("X-Test", "hello")]);
    let ctx = with_request_headers(&Context::background(), &req_headers);

    let captured = inner(&ctx).expect("headers injected");
    assert_eq!(captured.get("X-Test").unwrap(), "hello");
}

/// Go TestSameOrigin.
#[test]
fn same_origin() {
    let cases = [
        (
            "same",
            "https://example.com/path",
            "https://example.com/other",
            true,
        ),
        (
            "case insensitive",
            "HTTPS://EXAMPLE.COM/path",
            "https://example.com/other",
            true,
        ),
        (
            "default HTTPS port",
            "https://example.com",
            "https://example.com:443/other",
            true,
        ),
        (
            "different port",
            "https://example.com",
            "https://example.com:8443/other",
            false,
        ),
        (
            "different scheme",
            "https://example.com",
            "http://example.com/other",
            false,
        ),
        (
            "compressed IPv6",
            "https://[2001:db8::1]",
            "https://[2001:0db8:0:0:0:0:0:1]:443/other",
            true,
        ),
        (
            "IPv4 mapped",
            "https://[::ffff:192.0.2.1]",
            "https://192.0.2.1/other",
            true,
        ),
    ];
    for (name, origin, target, want) in cases {
        let target = Url::parse(target).unwrap();
        assert_eq!(super::same_origin(origin, &target), want, "{name}");
    }
}

/// Go TestResolveHeaders. Go distinguishes nil from empty maps; Rust maps
/// have no nil, so the "nil headers" case is the empty map (documented
/// deviation on `resolve_headers`).
#[test]
fn resolve_headers() {
    let upstream = header_map(&[
        ("Authorization", "Bearer secret"),
        ("X-Request-Id", "abc-123"),
    ]);
    let ctx = with_headers(&Context::background(), upstream);

    type Case = (&'static str, HashMap<String, String>, HashMap<String, String>);
    let cases: Vec<Case> = vec![
        (
            "no placeholders",
            map(&[("Content-Type", "application/json")]),
            map(&[("Content-Type", "application/json")]),
        ),
        (
            "single placeholder",
            map(&[("Authorization", "${headers.Authorization}")]),
            map(&[("Authorization", "Bearer secret")]),
        ),
        (
            "case insensitive header name",
            map(&[("Authorization", "${headers.authorization}")]),
            map(&[("Authorization", "Bearer secret")]),
        ),
        (
            "multiple headers with placeholders",
            map(&[
                ("Authorization", "${headers.Authorization}"),
                ("X-Req", "${headers.X-Request-Id}"),
            ]),
            map(&[
                ("Authorization", "Bearer secret"),
                ("X-Req", "abc-123"),
            ]),
        ),
        (
            "mixed static and placeholder",
            map(&[
                ("Authorization", "${headers.Authorization}"),
                ("Accept", "text/html"),
            ]),
            map(&[
                ("Authorization", "Bearer secret"),
                ("Accept", "text/html"),
            ]),
        ),
        (
            "placeholder with surrounding text",
            map(&[("X-Info", "id=${headers.X-Request-Id}&ok")]),
            map(&[("X-Info", "id=abc-123&ok")]),
        ),
        (
            "missing upstream header resolves to empty",
            map(&[("Authorization", "${headers.X-Missing}")]),
            map(&[("Authorization", "")]),
        ),
        ("nil headers", HashMap::new(), HashMap::new()),
        ("empty headers", HashMap::new(), HashMap::new()),
        (
            "trimmed spaces in name",
            map(&[("Auth", "${headers. Authorization }")]),
            map(&[("Auth", "Bearer secret")]),
        ),
    ];
    for (name, headers, expected) in cases {
        assert_eq!(super::resolve_headers(&ctx, &headers), expected, "{name}");
    }
}

/// Go TestResolveHeaders_NoUpstreamContext.
#[test]
fn resolve_headers_no_upstream_context() {
    let headers = map(&[
        ("Authorization", "${headers.Authorization}"),
        ("Accept", "text/html"),
    ]);

    // No upstream headers in context — placeholders are left as-is.
    assert_eq!(
        super::resolve_headers(&Context::background(), &headers),
        headers
    );
}

/// Go TestNewHeaderTransport_ResolvesFromContextPerRequest. Each request
/// resolves against its own context, not a cached value.
#[tokio::test]
async fn header_transport_resolves_from_context_per_request() {
    let srv = MockServer::start().await;
    Mock::given(method("GET"))
        .respond_with(ResponseTemplate::new(200))
        .mount(&srv)
        .await;

    let transport = HeaderTransport::new(
        base_client(),
        map(&[("Authorization", "${headers.Authorization}")]),
    );
    let ctx = Context::background();

    let up1 = header_map(&[("Authorization", "Bearer one")]);
    let req = reqwest::Client::new()
        .get(srv.uri())
        .build()
        .unwrap();
    transport
        .round_trip(&with_headers(&ctx, up1), req, None)
        .await
        .unwrap();

    let up2 = header_map(&[("Authorization", "Bearer two")]);
    let req = reqwest::Client::new()
        .get(srv.uri())
        .build()
        .unwrap();
    transport
        .round_trip(&with_headers(&ctx, up2), req, None)
        .await
        .unwrap();

    let seen = srv.received_requests().await.unwrap();
    assert_eq!(seen.len(), 2);
    assert_eq!(seen[0].headers.get("authorization").unwrap(), "Bearer one");
    assert_eq!(
        seen[1].headers.get("authorization").unwrap(),
        "Bearer two",
        "each request must resolve against its own context, not a cached value"
    );
}

/// Go TestNewHeaderTransportWithResolver_InvokedPerRequest.
#[tokio::test]
async fn header_transport_with_resolver_invoked_per_request() {
    let srv = MockServer::start().await;
    Mock::given(method("GET"))
        .respond_with(ResponseTemplate::new(200))
        .mount(&srv)
        .await;

    let calls = Arc::new(AtomicUsize::new(0));
    let resolve: HeaderResolver = {
        let calls = Arc::clone(&calls);
        Arc::new(move |_: &Context, headers: &HashMap<String, String>| {
            let n = calls.fetch_add(1, Ordering::SeqCst) + 1;
            let mut out = HashMap::new();
            out.insert(
                "X-Call".to_string(),
                format!(
                    "{}-{}",
                    headers.get("X-Call").cloned().unwrap_or_default(),
                    n
                ),
            );
            out
        })
    };

    let transport =
        HeaderTransport::with_resolver(base_client(), map(&[("X-Call", "req")]), resolve);
    let ctx = Context::background();
    for _ in 0..2 {
        let req = reqwest::Client::new()
            .get(srv.uri())
            .build()
            .unwrap();
        transport.round_trip(&ctx, req, None).await.unwrap();
    }

    let seen = srv.received_requests().await.unwrap();
    assert_eq!(seen.len(), 2);
    assert_eq!(seen[0].headers.get("x-call").unwrap(), "req-1");
    assert_eq!(
        seen[1].headers.get("x-call").unwrap(),
        "req-2",
        "the resolver must run on every request so dynamic values stay fresh"
    );
}

/// Go TestNewHeaderTransport_DoesNotForwardHeadersAcrossOrigins: the source
/// redirects to a different origin; the destination must not receive the
/// configured headers.
#[tokio::test]
async fn header_transport_does_not_forward_headers_across_origins() {
    let dest = MockServer::start().await;
    Mock::given(method("GET"))
        .respond_with(ResponseTemplate::new(204))
        .mount(&dest)
        .await;

    let source = MockServer::start().await;
    Mock::given(method("GET"))
        .respond_with(ResponseTemplate::new(302).insert_header("location", dest.uri()))
        .mount(&source)
        .await;

    let transport = HeaderTransport::for_origin(
        base_client(),
        &source.uri(),
        map(&[("Authorization", "Bearer secret")]),
    );

    let req = reqwest::Client::new()
        .get(source.uri())
        .build()
        .unwrap();
    let resp = drive_redirects(&transport, &Context::background(), req).await;
    assert_eq!(resp.status(), 204);

    let source_reqs = source.received_requests().await.unwrap();
    assert_eq!(source_reqs.len(), 1);
    assert_eq!(
        source_reqs[0].headers.get("authorization").unwrap(),
        "Bearer secret"
    );
    let dest_reqs = dest.received_requests().await.unwrap();
    assert_eq!(dest_reqs.len(), 1);
    assert!(
        dest_reqs[0].headers.get("authorization").is_none(),
        "cross-origin redirect must not receive the configured headers"
    );
}

/// Go TestNewHeaderTransport_ForwardsHeadersOnSameOriginRedirect: the
/// transport re-resolves on every same-origin hop.
#[tokio::test]
async fn header_transport_forwards_headers_on_same_origin_redirect() {
    let srv = MockServer::start().await;
    Mock::given(path("/start"))
        .respond_with(ResponseTemplate::new(302).insert_header("location", "/final"))
        .mount(&srv)
        .await;
    Mock::given(path("/final"))
        .respond_with(ResponseTemplate::new(204))
        .mount(&srv)
        .await;

    let transport = HeaderTransport::for_origin(
        base_client(),
        &srv.uri(),
        map(&[("Authorization", "Bearer secret")]),
    );

    let req = reqwest::Client::new()
        .get(format!("{}/start", srv.uri()))
        .build()
        .unwrap();
    let resp = drive_redirects(&transport, &Context::background(), req).await;
    assert_eq!(resp.status(), 204);

    let reqs = srv.received_requests().await.unwrap();
    assert_eq!(reqs.len(), 2);
    assert_eq!(
        reqs[1].headers.get("authorization").unwrap(),
        "Bearer secret",
        "same-origin redirect re-resolves through the transport"
    );
}

/// Go TestNewHeaderTransport_RejectsHTTPSDowngradeRedirect.
#[tokio::test]
async fn header_transport_rejects_https_downgrade_redirect() {
    // The base points at a live mock so "base was never called" is
    // observable (Go asserts `capture.seen` is empty).
    let srv = MockServer::start().await;
    Mock::given(method("GET"))
        .respond_with(ResponseTemplate::new(200))
        .mount(&srv)
        .await;

    let transport = HeaderTransport::for_origin(
        base_client(),
        "https://example.test",
        map(&[("Authorization", "Bearer secret")]),
    );
    let ctx = Context::background();
    let original = reqwest::Client::new()
        .get("https://example.test/start")
        .build()
        .unwrap();
    // http scheme → the downgrade guard must fire before the base runs.
    let redirected = reqwest::Client::new()
        .get(srv.uri())
        .build()
        .unwrap();

    let err = transport
        .round_trip(&ctx, redirected, Some(original.url()))
        .await
        .unwrap_err();
    assert!(
        format!("{err}").contains("refusing HTTPS downgrade redirect"),
        "{err}"
    );
    assert!(
        srv.received_requests().await.unwrap().is_empty(),
        "the base transport must not be called on a refused redirect"
    );
}

/// Follows redirects hop-by-hop through the transport, mirroring what Go's
/// `http.Client` does around a RoundTripper: net/http builds a new request
/// per hop and records the previous response on it (`Request.Response`),
/// which is what `redirect_from` carries here. The base client must be
/// built with `redirect(Policy::none())` so each hop comes back.
///
/// Deviation (unobserved by the Go tests): Go's client copies the original
/// request's headers onto each hop; this helper builds hops fresh, so
/// configured headers arrive only via the transport's per-hop origin check
/// — which is exactly what the Go tests exercise.
async fn drive_redirects(
    transport: &HeaderTransport,
    ctx: &Context,
    req: reqwest::Request,
) -> reqwest::Response {
    let builder = reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .unwrap();
    let mut req = req;
    let mut prev_url: Option<Url> = None;
    for _ in 0..10 {
        let method_now = req.method().clone();
        let resp = transport
            .round_trip(ctx, req, prev_url.as_ref())
            .await
            .unwrap();
        let status = resp.status();
        let Some(loc) = resp.headers().get("location").and_then(|v| v.to_str().ok()) else {
            return resp;
        };
        if !matches!(status.as_u16(), 301 | 302 | 303 | 307 | 308) {
            return resp;
        }
        // Go's redirectBehavior: 301/302/303 turn non-GET/HEAD into GET;
        // 307/308 keep the method.
        let method = if matches!(status.as_u16(), 301..=303)
            && method_now != reqwest::Method::GET
            && method_now != reqwest::Method::HEAD
        {
            reqwest::Method::GET
        } else {
            method_now
        };
        let next_url = resp.url().join(loc).unwrap();
        prev_url = Some(resp.url().clone());
        req = builder.request(method, next_url).build().unwrap();
    }
    panic!("too many redirects");
}

// ---------------------------------------------------------------------------
// Edge / error paths (no direct Go counterpart; they cover the inlined
// engine-less expander, origin normalization, and the Rust-only seams).
// ---------------------------------------------------------------------------

/// Edge: `expand_map_func` member-pattern boundaries — only whole-expression
/// member accesses resolve; anything else stays as-is.
#[test]
fn expand_map_func_edge_cases() {
    let values = map(&[
        ("resolved", "${headers.X}"),
        ("no-member", "${headers}"),
        ("wrong-object", "${other.X}"),
        ("unclosed", "${headers.X"),
        ("single-quotes", "${headers['X']}"),
        ("space-bracket", "${ headers[ \"X\" ] }"),
        ("nested-keep", "${headers[\"A\"]}${headers}"),
        ("embedded", "id=${headers.X}&ok"),
    ]);
    let got = expand_map_func(&values, "headers", &|name| format!("v:{name}"), None);

    assert_eq!(got["resolved"], "v:X");
    assert_eq!(got["no-member"], "${headers}");
    assert_eq!(got["wrong-object"], "${other.X}");
    assert_eq!(got["unclosed"], "${headers.X");
    assert_eq!(got["single-quotes"], "v:X");
    assert_eq!(got["space-bracket"], "v:X");
    assert_eq!(got["nested-keep"], "v:A${headers}");
    assert_eq!(got["embedded"], "id=v:X&ok");
}

/// Edge: `find_closing_brace` (braces.go) — nested braces, quoted braces,
/// escaped quotes, template literals, and the unclosed case.
#[test]
fn find_closing_brace_cases() {
    // "${a{b}c}d": the nested brace pushes depth, the last '}' closes.
    assert_eq!(find_closing_brace("${a{b}c}d", 2), Some(7));
    // "${"}"}": a quoted brace does not close.
    assert_eq!(find_closing_brace("${\"}\"}", 2), Some(5));
    // "${"\"}"}": the escaped quote is skipped, the real closer ends it.
    assert_eq!(find_closing_brace("${\"\\\"}\"}", 2), Some(7));
    // "${`}}`}": template literals quote like double quotes — the literal
    // is 7 bytes ($ { ` } } ` }), the closing brace is the last one.
    assert_eq!(find_closing_brace("${`}}`}", 2), Some(6));
    // Unclosed expression.
    assert_eq!(find_closing_brace("${abc", 2), None);
}

/// Edge: `rewrite_bracket_notation` — hyphenated names become bracket form,
/// names are trimmed, several placeholders per value; other objects stay.
#[test]
fn rewrite_bracket_notation_cases() {
    assert_eq!(
        rewrite_bracket_notation("${headers.X-Request-Id}"),
        "${headers[\"X-Request-Id\"]}"
    );
    assert_eq!(
        rewrite_bracket_notation("id=${headers.Authorization}&ok"),
        "id=${headers[\"Authorization\"]}&ok"
    );
    assert_eq!(
        rewrite_bracket_notation("${ headers.A } and ${headers.B}"),
        "${headers[\"A\"]} and ${headers[\"B\"]}"
    );
    assert_eq!(rewrite_bracket_notation("${env.X}"), "${env.X}");
}

/// Edge: origin normalization — unparseable/empty inputs, explicit default
/// ports collapse, non-default ports and IPv6 literals survive.
#[test]
fn origin_edge_cases() {
    assert_eq!(parse_origin(""), "");
    assert_eq!(parse_origin("not a url"), "");
    // Go drops the port when it equals the scheme default; the url crate
    // drops default ports at parse time — same result.
    assert_eq!(
        parse_origin("http://Example.COM:80/x"),
        "http://example.com"
    );
    assert_eq!(
        parse_origin("https://example.com:443"),
        "https://example.com"
    );
    assert_eq!(
        parse_origin("http://example.com:8080"),
        "http://example.com:8080"
    );
    assert_eq!(
        parse_origin("https://[2001:db8::1]:8443/x"),
        "https://[2001:db8::1]:8443"
    );
    // same_origin with an unparseable raw URL is never true.
    let target = Url::parse("https://example.com").unwrap();
    assert!(!super::same_origin("", &target));
    assert!(!super::same_origin("nonsense", &target));
}

/// Edge: the downgrade guard only fires from https — an http→http "redirect"
/// proceeds to the base transport (and fails there, not with the guard).
#[tokio::test]
async fn downgrade_guard_allows_http_to_http() {
    let transport = HeaderTransport::for_origin(base_client(), "https://example.test", HashMap::new());
    let original = reqwest::Client::new()
        .get("http://127.0.0.1:1/start")
        .build()
        .unwrap();
    let redirected = reqwest::Client::new()
        .get("http://127.0.0.1:1/final")
        .build()
        .unwrap();

    let err = transport
        .round_trip(&Context::background(), redirected, Some(original.url()))
        .await
        .unwrap_err();
    assert!(
        !format!("{err}").contains("refusing HTTPS downgrade"),
        "{err}"
    );
}

/// Edge: a configured header value reqwest rejects (embedded newline) is
/// skipped instead of poisoning the request; valid siblings still apply.
/// Go's `Header.Set` accepts both and fails on the wire (documented
/// deviation on `HeaderTransport::round_trip`).
#[tokio::test]
async fn header_transport_skips_invalid_values() {
    let srv = MockServer::start().await;
    Mock::given(method("GET"))
        .respond_with(ResponseTemplate::new(200))
        .mount(&srv)
        .await;

    let mut headers = HashMap::new();
    headers.insert("X-Bad".to_string(), "bad\nvalue".to_string());
    headers.insert("X-Good".to_string(), "fine".to_string());
    let transport = HeaderTransport::new(base_client(), headers);

    let req = reqwest::Client::new()
        .get(srv.uri())
        .build()
        .unwrap();
    transport
        .round_trip(&Context::background(), req, None)
        .await
        .unwrap();

    let seen = srv.received_requests().await.unwrap();
    assert_eq!(seen[0].headers.get("x-good").unwrap(), "fine");
    assert!(seen[0].headers.get("x-bad").is_none());
}

/// Edge (no Go counterpart): `HeaderTransport` doubles as an
/// `httpclient::Middleware` — the workspace's analog of Go's
/// `http.Client{Transport: NewHeaderTransport(...)}` wiring. Headers land on
/// the request through the HttpClient chain.
#[tokio::test]
async fn header_transport_as_httpclient_middleware() {
    let srv = MockServer::start().await;
    Mock::given(method("GET"))
        .respond_with(ResponseTemplate::new(200))
        .mount(&srv)
        .await;

    let transport = HeaderTransport::for_origin(
        base_client(),
        &srv.uri(),
        map(&[("X-Upstream", "propagated")]),
    );
    let client = crate::httpclient::HttpClient::new().with_middleware(Arc::new(transport));

    let req = client.inner().get(srv.uri()).build().unwrap();
    let resp = crate::httpclient::HttpClient::send(
        &client,
        &Context::background(),
        req,
        crate::httpclient::RetryPolicy::none(),
    )
    .await
    .unwrap();
    assert_eq!(resp.status(), 200);

    let seen = srv.received_requests().await.unwrap();
    assert_eq!(seen[0].headers.get("x-upstream").unwrap(), "propagated");
}