//! Server-side helpers for the A2A endpoint.

use std::sync::Arc;
use std::time::Duration;

use axum::extract::{Request, State};
use axum::http::{HeaderName, HeaderValue, Method};
use axum::middleware::Next;
use axum::response::Response;
use axum::Router;
use tower_http::cors::{AllowOrigin, CorsLayer};

use crate::seam::httpsec;

/// Replaces wildcard listen addresses (like "0.0.0.0" or "::") with
/// "localhost" so the agent card URL is actually usable by clients.
// Wired by the a2asrv handler slice; unused until then.
#[allow(dead_code)]
pub(crate) fn routable_addr(addr: &str) -> String {
    match split_host_port(addr) {
        Some((host, port)) if host.is_empty() || host == "0.0.0.0" || host == "::" => {
            format!("localhost:{port}")
        }
        _ => addr.to_string(),
    }
}

/// Mirrors Go's `net.SplitHostPort`:
/// - `"[ipv6]:port"` — colons inside the brackets belong to the host
/// - `"host:port"` / `":port"` — exactly one colon; empty host allowed
///
/// Returns `None` when the port is missing or extra colons appear
/// without brackets; callers then treat the address as opaque.
// Wired by the a2asrv handler slice; unused until then.
#[allow(dead_code)]
fn split_host_port(addr: &str) -> Option<(&str, &str)> {
    if let Some(rest) = addr.strip_prefix('[') {
        let close = rest.find(']')?;
        let host = &rest[..close];
        let port = rest[close + 1..].strip_prefix(':')?;
        if host.is_empty() {
            return None;
        }
        return Some((host, port));
    }
    let mut parts = addr.splitn(2, ':');
    let host = parts.next().unwrap_or_default();
    let port = parts.next()?;
    if port.contains(':') {
        return None;
    }
    Some((host, port))
}

/// Port of Go's `corsMiddlewareConfig`: builds the CORS policy from a
/// comma-separated spec of literal origins and `~`-prefixed regex patterns
/// (validated by `httpsec::parse_origins`). Echo's `middleware.CORSConfig`
/// becomes a tower-http `CorsLayer` with the same methods, headers and
/// 86400s max age.
// Wired by the a2asrv handler slice (`newServer`); unused until then.
#[allow(dead_code)]
pub(crate) fn cors_middleware_config(spec: &str) -> Result<CorsLayer, String> {
    let origins = httpsec::parse_origins(spec)?;
    let layer = CorsLayer::new()
        .allow_methods([Method::POST, Method::OPTIONS])
        .allow_headers([
            // Go configures "Authorization", "Content-Type", "Accept" and
            // a2a.SvcParamExtensions ("A2A-Extensions"); the http crate stores
            // HeaderName lower-cased, so the Allow-Headers response value is
            // lower-cased too (deviation, docs/port/a2a.md — header-name
            // matching is case-insensitive per Fetch, so behaviour is equal).
            HeaderName::from_static("authorization"),
            HeaderName::from_static("content-type"),
            HeaderName::from_static("accept"),
            HeaderName::from_static("a2a-extensions"),
        ])
        .max_age(Duration::from_secs(86_400));
    let layer = if origins.has_patterns() {
        // tower-http, like Echo, ignores the literal origin list once a
        // predicate is set, so the predicate must also cover the literal
        // origins and the "*" wildcard (Go regression #5086).
        let matcher = Arc::new(origins);
        layer.allow_origin(AllowOrigin::predicate(move |origin, _| {
            origin.to_str().is_ok_and(|value| matcher.matches(value))
        }))
    } else if origins.literals().iter().any(|literal| literal == "*") {
        layer.allow_origin(AllowOrigin::any())
    } else {
        let mut literals = Vec::with_capacity(origins.literals().len());
        for literal in origins.literals() {
            literals.push(
                HeaderValue::from_str(literal)
                    .map_err(|err| format!("invalid CORS origin {literal:?}: {err}"))?,
            );
        }
        layer.allow_origin(AllowOrigin::list(literals))
    };
    Ok(layer)
}

/// Port of Go's `bearerAuthMiddleware(token)` (applied by `newServer` when
/// `options.AuthToken != ""`): wraps the router so every non-OPTIONS request
/// must carry the static bearer token.
// Wired by the a2asrv handler slice (`newServer`); unused until then.
#[allow(dead_code)]
pub(crate) fn bearer_auth_middleware<S>(router: Router<S>, token: &str) -> Router<S>
where
    S: Clone + Send + Sync + 'static,
{
    router.layer(axum::middleware::from_fn_with_state(
        token.to_owned(),
        bearer_auth_guard,
    ))
}

/// The middleware body behind [`bearer_auth_middleware`]: CORS preflight
/// (OPTIONS) passes through unauthenticated (Go's early return); everything
/// else is checked with `httpsec::request_authorized` (constant-time token
/// compare) and rejected with Go's `401` + `WWW-Authenticate: Bearer` shape.
// Wired by the a2asrv handler slice (`newServer`); unused until then.
#[allow(dead_code)]
async fn bearer_auth_guard(
    State(token): State<String>,
    req: Request,
    next: Next,
) -> Response {
    if req.method() == Method::OPTIONS {
        return next.run(req).await;
    }
    if !httpsec::request_authorized(req.headers(), &token) {
        return httpsec::unauthorized_response();
    }
    next.run(req).await
}

#[cfg(test)]
mod tests {
    use super::{bearer_auth_middleware, cors_middleware_config, routable_addr};
    use axum::http::StatusCode;
    use axum::routing::{get, post};
    use axum::Router;

    #[test]
    fn routable_addr_ipv6_wildcard() {
        assert_eq!(routable_addr("[::]:8080"), "localhost:8080");
    }

    #[test]
    fn routable_addr_ipv4_wildcard() {
        assert_eq!(routable_addr("0.0.0.0:8080"), "localhost:8080");
    }

    #[test]
    fn routable_addr_empty_host() {
        assert_eq!(routable_addr(":8080"), "localhost:8080");
    }

    #[test]
    fn routable_addr_localhost_unchanged() {
        assert_eq!(routable_addr("localhost:8080"), "localhost:8080");
    }

    #[test]
    fn routable_addr_loopback_unchanged() {
        assert_eq!(routable_addr("127.0.0.1:8080"), "127.0.0.1:8080");
    }

    #[test]
    fn routable_addr_private_ip_unchanged() {
        assert_eq!(routable_addr("192.168.1.1:9090"), "192.168.1.1:9090");
    }

    #[test]
    fn routable_addr_hostname_unchanged() {
        assert_eq!(routable_addr("my-host:8080"), "my-host:8080");
    }

    #[test]
    fn routable_addr_no_port_unchanged() {
        assert_eq!(routable_addr("not-a-host-port"), "not-a-host-port");
    }

    #[test]
    fn routable_addr_empty_string() {
        assert_eq!(routable_addr(""), "");
    }

    #[test]
    fn routable_addr_ipv6_loopback_unchanged() {
        assert_eq!(routable_addr("[::1]:80"), "[::1]:80");
    }

    // -----------------------------------------------------------------------
    // Go `corsMiddlewareConfig` / `bearerAuthMiddleware` (server_test.go).
    // The full `newServer` harness lands with the a2asrv handler slice; these
    // tests drive a minimal stub server (agent-card + /invoke endpoints)
    // behind the same layer stack: CORS outermost, bearer auth inside —
    // Echo's `e.Use(cors)` then `e.Use(bearer)` order.
    // -----------------------------------------------------------------------

    /// Go `TestCorsMiddlewareConfigRejectsInvalidOrigin`.
    #[test]
    fn cors_middleware_config_rejects_invalid_origin() {
        assert!(cors_middleware_config("not an origin").is_err());
    }

    /// Minimal `newServer` stand-in: stub agent-card (GET) and /invoke (POST)
    /// routes — Go's `a2asrv.WellKnownAgentCardPath` and `agentPath`.
    fn test_app(token: &str, cors_spec: &str) -> Router {
        let app = bearer_auth_middleware(
            Router::new()
                .route("/.well-known/agent-card.json", get(|| async { "card" }))
                .route("/invoke", post(|| async { StatusCode::OK })),
            token,
        );
        if cors_spec.is_empty() {
            return app;
        }
        app.layer(cors_middleware_config(cors_spec).expect("valid CORS spec"))
    }

    /// httptest.NewServer equivalent: axum on an ephemeral loopback port
    /// (same pattern as `pushsender::tests::spawn_server`).
    async fn spawn_server(app: Router) -> String {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            axum::serve(listener, app).await.expect("a2a test server");
        });
        format!("http://{addr}")
    }

    fn test_client() -> reqwest::Client {
        reqwest::Client::builder()
            .no_proxy()
            .build()
            .expect("test client")
    }

    /// Go `TestCorsMiddlewareConfigMixedLiteralAndPattern` — a spec mixing a
    /// literal origin and a wildcard pattern must allow both. tower-http (like
    /// Echo) ignores the literal list once the origin predicate is set, so the
    /// literal origin is dropped unless the predicate also matches literals
    /// (regression for docker-agent #5086).
    #[tokio::test]
    async fn cors_middleware_config_mixed_literal_and_pattern() {
        let url = spawn_server(test_app(
            "secret",
            "https://app.example.com,~^https://[a-z]+\\.preview\\.example\\.com$",
        ))
        .await;
        let client = test_client();
        for origin in ["https://app.example.com", "https://staging.preview.example.com"] {
            // Go asserts 204 for the preflight; tower-http's CORS layer
            // answers preflight with 200 (deviation, docs/port/a2a.md).
            let preflight = client
                .request(reqwest::Method::OPTIONS, format!("{url}/invoke"))
                .header("Origin", origin)
                .header("Access-Control-Request-Method", "POST")
                .send()
                .await
                .unwrap();
            assert_eq!(
                preflight.status(),
                StatusCode::OK,
                "preflight for {origin}"
            );
            assert_eq!(
                preflight
                    .headers()
                    .get("access-control-allow-origin")
                    .unwrap(),
                origin,
                "preflight for {origin}"
            );

            let actual = client
                .post(format!("{url}/invoke"))
                .header("Origin", origin)
                .header("Authorization", "Bearer secret")
                .send()
                .await
                .unwrap();
            assert_eq!(
                actual.headers().get("access-control-allow-origin").unwrap(),
                origin,
                "actual response for {origin}"
            );
        }
    }

    /// Go `TestServerSecurity` — middleware assertions only (the live
    /// a2asrv endpoints stay deferred to the handler slice): unauthenticated
    /// GETs on both endpoints get 401 + `WWW-Authenticate: Bearer`, the right
    /// token gets through, and the CORS preflight bypasses auth entirely.
    #[tokio::test]
    async fn server_security_unauthenticated_and_preflight() {
        let url = spawn_server(test_app("secret", "https://app.example.com")).await;
        let client = test_client();

        for path in ["/.well-known/agent-card.json", "/invoke"] {
            let response = client.get(format!("{url}{path}")).send().await.unwrap();
            assert_eq!(response.status(), StatusCode::UNAUTHORIZED, "GET {path}");
            assert_eq!(
                response.headers().get("www-authenticate").unwrap(),
                "Bearer",
                "GET {path}"
            );
        }

        let response = client
            .get(format!("{url}/.well-known/agent-card.json"))
            .header("Authorization", "Bearer secret")
            .send()
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK);

        let response = client
            .request(
                reqwest::Method::OPTIONS,
                format!("{url}/invoke"),
            )
            .header("Origin", "https://app.example.com")
            .header("Access-Control-Request-Method", "POST")
            .header(
                "Access-Control-Request-Headers",
                "authorization,content-type,a2a-extensions",
            )
            .send()
            .await
            .unwrap();
        // Go asserts 204; tower-http preflight answers 200 (deviation).
        assert_eq!(response.status(), StatusCode::OK);
        assert_eq!(
            response
                .headers()
                .get("access-control-allow-origin")
                .unwrap(),
            "https://app.example.com"
        );
        let allow_headers = response
            .headers()
            .get("access-control-allow-headers")
            .unwrap()
            .to_str()
            .unwrap()
            .to_lowercase();
        // Go asserts Contains("Authorization") / Contains("A2A-Extensions");
        // the http crate lower-cases HeaderName, so compare lower-cased
        // (deviation, docs/port/a2a.md).
        assert!(allow_headers.contains("authorization"), "{allow_headers}");
        assert!(allow_headers.contains("a2a-extensions"), "{allow_headers}");
    }

    /// Go `bearerAuthMiddleware`'s OPTIONS passthrough without CORS configured
    /// (Go: `options.CORSOrigin == ""` → no CORS layer, OPTIONS still skips
    /// auth and reaches routing).
    #[tokio::test]
    async fn options_skips_auth_without_cors_layer() {
        let app = bearer_auth_middleware(
            Router::new().route("/invoke", post(|| async { StatusCode::OK })),
            "secret",
        );
        let url = spawn_server(app).await;
        let response = test_client()
            .request(reqwest::Method::OPTIONS, format!("{url}/invoke"))
            .send()
            .await
            .unwrap();
        // No CORS layer: the preflight is not short-circuited and reaches
        // routing, which has no OPTIONS route → 405, not 401.
        assert_eq!(response.status(), StatusCode::METHOD_NOT_ALLOWED);
    }
}
