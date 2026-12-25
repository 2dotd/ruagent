//! Middleware-level ports of docker-agent `pkg/server/security_test.go`:
//! TestServerBrowserMutations, TestServerCrossOriginRoutes,
//! TestServerJSONContentType, TestServerBearerAuthentication.
//!
//! The Go tests drive the full server (session manager, routing); these
//! drive the same middleware decisions through minimal stub routers, so
//! only the security layer is under test. The full-server variants with
//! session-policy assertions come with the routes module.
//!
//! httptest.NewRequest → http::Request with an explicit Host header
//! (Go's test requests carry Host "localhost:8080" via the URL).

use axum::{
    body::Body,
    http::{HeaderMap, Method, Request, StatusCode},
    middleware,
    response::IntoResponse,
    routing::post,
    Router,
};
use std::sync::Arc;
use tower::ServiceExt;

use crate::security::csrf::CrossOriginProtection;
use crate::security::{bearer_token, require_json, same_origin};

const HOST: &str = "localhost:8080";

async fn stub_ok() -> &'static str {
    "ok"
}

/// Stub that reports the Content-Type its router received (for the
/// requireJSON normalization assertions).
async fn stub_echo_content_type(headers: HeaderMap) -> impl IntoResponse {
    let ct = headers
        .get(axum::http::header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("")
        .to_string();
    ([("x-received-content-type", ct)], "ok")
}

fn request(
    method: &str,
    host: &str,
    path: &str,
    headers: &[(&str, &str)],
    body: Body,
) -> Request<Body> {
    let mut builder = Request::builder()
        .method(method)
        .uri(format!("http://{host}{path}"))
        .header(axum::http::header::HOST, host);
    for (k, v) in headers {
        builder = builder.header(*k, *v);
    }
    builder.body(body).unwrap()
}

async fn send(
    app: Router,
    req: Request<Body>,
) -> (StatusCode, String, HeaderMap) {
    let res = app.oneshot(req).await.unwrap();
    let status = res.status();
    let headers = res.headers().clone();
    let bytes = axum::body::to_bytes(res.into_body(), 4 * 1024 * 1024)
        .await
        .unwrap();
    (status, String::from_utf8_lossy(&bytes).into_owned(), headers)
}

fn message_of(body: &str) -> serde_json::Value {
    serde_json::from_str(body).unwrap_or_else(|e| panic!("body {body:?}: {e}"))
}

fn csrf_app(protection: Arc<CrossOriginProtection>) -> Router {
    Router::new()
        .route("/api/sessions/{id}/tools/toggle", post(stub_ok))
        .fallback(stub_ok)
        .layer(middleware::from_fn_with_state(protection, same_origin))
}

/// TestServerBrowserMutations, case for case (POST through the
/// sameOrigin middleware; the Go test asserts session-policy side
/// effects, which the stub cannot observe — the status is the security
/// decision).
#[tokio::test]
async fn browser_mutation_matrix() {
    let cases: Vec<(&str, &str, &str, u16)> = vec![
        ("native client", "", "", 200),
        ("same origin", "http://localhost:8080", "same-origin", 200),
        ("origin fallback", "http://localhost:8080", "", 200),
        ("cross site form", "http://attacker.example", "cross-site", 403),
        ("same site is not same origin", "", "same-site", 403),
        ("fetch metadata only", "", "cross-site", 403),
        ("legacy browser", "http://attacker.example", "", 403),
        ("different port", "http://localhost:3000", "", 403),
        ("opaque origin", "null", "", 403),
        ("malformed origin", "://invalid", "", 403),
    ];
    for (name, origin, fetch_site, want) in cases {
        let app = csrf_app(Arc::new(CrossOriginProtection::new()));
        let mut headers = vec![];
        if !origin.is_empty() {
            headers.push(("origin", origin));
        }
        if !fetch_site.is_empty() {
            headers.push(("sec-fetch-site", fetch_site));
            headers.push(("sec-fetch-mode", "navigate"));
        }
        let (status, body, _) = send(
            app,
            request(
                "POST",
                HOST,
                "/api/sessions/known-session/tools/toggle",
                &headers,
                Body::empty(),
            ),
        )
        .await;
        assert_eq!(status.as_u16(), want, "{name}");
        if want == 403 {
            // Go: echo.NewHTTPError(403, err.Error()) → {"message": err}
            let parsed = message_of(&body);
            let msg = parsed["message"].as_str().unwrap_or("").to_string();
            assert!(
                msg.starts_with("cross-origin request detected"),
                "{name}: {msg:?}"
            );
        }
    }
}

/// TestServerCrossOriginRoutes, case for case. The bearer token is
/// valid, so a 403 (not 401) proves CSRF runs BEFORE bearer auth —
/// Go's middleware order — and that the forced-POST check catches
/// GET/HEAD/OPTIONS too.
#[tokio::test]
async fn cross_origin_routes_force_post_check() {
    let protection = Arc::new(CrossOriginProtection::new());
    let app = Router::new()
        .fallback(stub_ok)
        // Go order: sameOrigin outermost, BearerToken inner. In axum the
        // LAST .layer() call is the outermost service.
        .layer(middleware::from_fn_with_state("secret".to_string(), bearer_token))
        .layer(middleware::from_fn_with_state(Arc::clone(&protection), same_origin));

    let routes: Vec<(&str, &str)> = vec![
        ("POST", "/api/sessions/known/tools/toggle"),
        ("POST", "/api/sessions/known/agent/known-agent"),
        ("POST", "/api/sessions/known/agent/known-agent/root"),
        ("PATCH", "/api/sessions/known/safety-policy"),
        ("DELETE", "/api/sessions/known"),
        ("POST", "/api/mcp-oauth/callback?state=known&code=attacker"),
        ("POST", "/unknown-route"),
        ("GET", "/api/agents/known-agent/root/tools/count"),
        ("HEAD", "/api/agents/known-agent/root/tools/count"),
        ("OPTIONS", "/api/agents/known-agent/root/tools/count"),
        ("GET", "/api/sessions"),
    ];
    for (method, path) in routes {
        let (status, body, _) = send(
            app.clone(),
            request(
                method,
                HOST,
                path,
                &[
                    ("origin", "http://attacker.example"),
                    ("content-type", "text/plain"),
                    ("authorization", "Bearer secret"),
                ],
                Body::from(r#"{"messages":[]}"#),
            ),
        )
        .await;
        assert_eq!(
            status.as_u16(),
            403,
            "{method} {path} must be rejected by CSRF, not bearer"
        );
        if method != "HEAD" {
            let parsed = message_of(&body);
            let msg = parsed["message"].as_str().unwrap_or("").to_string();
            assert!(msg.starts_with("cross-origin request detected"), "{msg:?}");
        } else {
            // echo Issue #608: HEAD rejections carry no body.
            assert!(body.is_empty(), "HEAD body must be empty");
        }
    }
}

/// TestServerJSONContentType's rejection matrix, case for case. The Go
/// test sets ContentLength = -1 ("unknown lengths must not bypass the
/// media-type check"); requireJSON never reads the body, so the body
/// here is decorative.
#[tokio::test]
async fn json_content_type_rejections() {
    let app = Router::new()
        .route(
            "/api/sessions/{id}/messages",
            post(stub_echo_content_type),
        )
        .layer(middleware::from_fn(require_json));

    for content_type in [
        "",
        "text/plain",
        "text/plain;charset=UTF-8",
        "application/x-www-form-urlencoded",
        "multipart/form-data; boundary=abc",
        "application/jsonp",
        "application/json; invalid",
    ] {
        let mut headers = vec![];
        if !content_type.is_empty() {
            headers.push(("content-type", content_type));
        }
        let (status, body, _) = send(
            app.clone(),
            request(
                "POST",
                HOST,
                "/api/sessions/known/messages",
                &headers,
                Body::from(r#"{"messages":[]}"#),
            ),
        )
        .await;
        assert_eq!(status.as_u16(), 415, "{content_type:?}");
        assert_eq!(
            message_of(&body)["message"],
            serde_json::json!("Content-Type must be application/json"),
            "{content_type:?}"
        );
    }
}

/// TestServerJSONContentType's acceptance matrix: the request reaches
/// the handler and the Content-Type is normalized (Go: Echo's binder
/// matches media types case-sensitively, so requireJSON rewrites the
/// header via FormatMediaType).
#[tokio::test]
async fn json_content_type_acceptances() {
    let app = Router::new()
        .route(
            "/api/sessions/{id}/messages",
            post(stub_echo_content_type),
        )
        .layer(middleware::from_fn(require_json));

    let cases = [
        ("application/json", "application/json"),
        ("application/json; charset=utf-8", "application/json; charset=utf-8"),
        ("Application/JSON", "application/json"),
    ];
    for (sent, expected) in cases {
        let (status, body, headers) = send(
            app.clone(),
            request(
                "POST",
                HOST,
                "/api/sessions/known/messages",
                &[("content-type", sent)],
                Body::from("{}"),
            ),
        )
        .await;
        assert_eq!(status.as_u16(), 200, "{sent:?}");
        assert_eq!(body, "ok", "{sent:?}");
        let received = headers
            .get("x-received-content-type")
            .and_then(|v| v.to_str().ok())
            .unwrap_or("");
        assert_eq!(received, expected, "{sent:?}");
    }
}

/// TestServerBearerAuthentication, case for case (the Go test asserts
/// the tool-approval side effect; the stub asserts the status + the
/// Go message texts), plus the /health and /ready skips.
#[tokio::test]
async fn bearer_auth_matrix() {
    let app = Router::new()
        .route("/health", axum::routing::get(stub_ok))
        .route("/ready", axum::routing::get(stub_ok))
        .route("/api/sessions/{id}/tools/toggle", post(stub_ok))
        .layer(middleware::from_fn_with_state("secret".to_string(), bearer_token));

    let cases: Vec<(&str, &str, &str, u16, &str)> = vec![
        // (authorization, path, expected message, status, note)
        ("", "/api/sessions/known/tools/toggle", "missing Authorization header", 401, ""),
        ("Bearer wrong", "/api/sessions/known/tools/toggle", "invalid token", 401, ""),
        ("Basic secret", "/api/sessions/known/tools/toggle", "invalid Authorization header format", 401, ""),
        ("Bearer secret", "/api/sessions/known/tools/toggle", "", 200, "handler reached"),
        ("Bearer", "/api/sessions/known/tools/toggle", "invalid Authorization header format", 401, "short"),
        ("bearer secret", "/api/sessions/known/tools/toggle", "invalid Authorization header format", 401, "case-sensitive"),
        ("", "/health", "", 200, "probe skipped"),
        ("", "/ready", "", 200, "probe skipped"),
    ];
    for (authorization, path, message, want, note) in cases {
        let mut headers = vec![];
        if !authorization.is_empty() {
            headers.push(("authorization", authorization));
        }
        let method = if path.starts_with("/api/") { "POST" } else { "GET" };
        let (status, body, _) = send(
            app.clone(),
            request(method, HOST, path, &headers, Body::empty()),
        )
        .await;
        assert_eq!(status.as_u16(), want, "{authorization:?} {path} {note}");
        if want == 401 {
            assert_eq!(
                message_of(&body)["message"],
                serde_json::json!(message),
                "{authorization:?} {path}"
            );
        } else {
            assert_eq!(body, "ok", "{authorization:?} {path} {note}");
        }
    }
}

/// A trusted origin passes the middleware even with cross-site fetch
/// metadata (Go's isRequestExempt path).
#[tokio::test]
async fn trusted_origin_passes_middleware() {
    let protection = Arc::new(CrossOriginProtection::new());
    protection.add_trusted_origin("http://trusted.example").unwrap();
    let app = csrf_app(protection);
    let (status, _, _) = send(
        app,
        request(
            "POST",
            HOST,
            "/api/sessions/known/tools/toggle",
            &[
                ("origin", "http://trusted.example"),
                ("sec-fetch-site", "cross-site"),
            ],
            Body::empty(),
        ),
    )
    .await;
    assert_eq!(status.as_u16(), 200);
}

/// echo_http_error's HEAD contract in isolation (Issue #608).
#[tokio::test]
async fn head_error_has_no_body() {
    let app = csrf_app(Arc::new(CrossOriginProtection::new()));
    let (status, body, _) = send(
        app,
        request(
            "HEAD",
            HOST,
            "/api/sessions/known/tools/toggle",
            &[("origin", "http://attacker.example")],
            Body::empty(),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    assert!(body.is_empty());
    // The same request as GET-with-cross-site... no: GET is a safe
    // method for Check, but sameOrigin forces POST — so a plain GET
    // with a cross origin IS rejected too (that is the whole point of
    // the forced POST).
    let _ = Method::GET;
}