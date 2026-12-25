//! Port of docker-agent `pkg/server/security.go` (`sameOrigin`,
//! `requireJSON`) and `server.go`'s `BearerTokenMiddleware`
//! (lines 1094-1121), as axum middleware.
//!
//! Go renders `echo.NewHTTPError(status, msg)` through echo's
//! DefaultHTTPErrorHandler as JSON `{"message": msg}` with that status
//! (HEAD requests get the status with no body — echo Issue #608). The
//! error bodies below reproduce that shape.
//!
//! Middleware order in the Go server (server.go): sameOrigin → request
//! logger → BodyLimit(32MiB) → upstream.Handler → BearerTokenMiddleware
//! (only when the token is non-empty) → routing. `requireJSON` is
//! route-level on body routes only (NOT on tools/toggle or
//! mcp-oauth/callback). The routes module owns the wiring; this module
//! provides the pieces.
//!
//! NOTE: `httpsec.LoopbackHost` / `httpsec.ValidateListenerAuth` used by
//! Go's `Serve` are NOT ported here — per coordinator decision they live
//! in `ruagent_support::httpsec` (qw-c3); the routes/listen modules wire
//! them through a seam when `Serve` lands.

pub mod csrf;
pub mod mime;
pub mod url;

use axum::{
    extract::Request,
    http::{header, HeaderMap, HeaderName, HeaderValue, Method, StatusCode},
    middleware::Next,
    response::{IntoResponse, Response},
};
use std::sync::Arc;

use crate::security::csrf::CrossOriginProtection;

/// Go `echo.NewHTTPError(status, message)` → DefaultHTTPErrorHandler's
/// JSON body. HEAD requests get the bare status (no body).
pub fn echo_http_error(method: &Method, status: StatusCode, message: &str) -> Response {
    if method == Method::HEAD {
        // Go echo Issue #608: HEAD responses carry no body.
        return status.into_response();
    }
    let body = serde_json::json!({ "message": message });
    (status, axum::Json(body)).into_response()
}

/// Go `sameOrigin()` (security.go): copies the request, forces
/// Method=POST, and runs `CrossOriginProtection.Check` — so even safe
/// methods are checked (GET can initialize tool processes). Rejections
/// are 403 with the Go CSRF error text as the message.
///
/// State: `Arc<CrossOriginProtection>` (one instance per server, like
/// Go's closure-captured zero value plus any trusted origins).
pub async fn same_origin(
    axum::extract::State(protection): axum::extract::State<Arc<CrossOriginProtection>>,
    req: Request,
    next: Next,
) -> Response {
    // Go: req := *c.Request(); req.Method = http.MethodPost. Go's
    // transport always populates req.Host for HTTP/1.1; absent reads as
    // "" (fail-closed below).
    let host = header_string(req.headers(), header::HOST).unwrap_or_default();
    let sec_fetch_site = header_string(req.headers(), HeaderName::from_static("sec-fetch-site"));
    let origin = header_string(req.headers(), HeaderName::from_static("origin"));
    // DEVIATION (fail-closed): a non-UTF-8 Host header reads as absent.
    // Go's transport layer rejects such Host headers earlier with 400
    // ("malformed Host header", httpguts.ValidHostHeader), so the
    // decision is unchanged for requests that reach a handler.
    if let Err(e) = protection.check("POST", &host, sec_fetch_site.as_deref(), origin.as_deref())
    {
        return echo_http_error(req.method(), StatusCode::FORBIDDEN, e.message());
    }
    next.run(req).await
}

/// Go `requireJSON` (security.go): 415 unless the Content-Type parses
/// to `application/json`; on success the header is rewritten to
/// FormatMediaType's canonical form (Echo's binder matches media types
/// case-sensitively).
pub async fn require_json(req: Request, next: Next) -> Response {
    let content_type = header_string(req.headers(), header::CONTENT_TYPE)
        .unwrap_or_default();
    match mime::parse_media_type(&content_type) {
        Ok(parsed) if parsed.mediatype == "application/json" => {
            let mut req = req;
            let formatted = mime::format_media_type("application/json", &parsed.params);
            // Go: Header.Set replaces the value. A formatted value that
            // is not a valid header value leaves the original in place
            // (unreachable for well-formed media types: the encoded and
            // quoted forms are header-safe by construction).
            if let Ok(v) = HeaderValue::from_str(&formatted) {
                req.headers_mut().insert(header::CONTENT_TYPE, v);
            }
            next.run(req).await
        }
        _ => echo_http_error(
            req.method(),
            StatusCode::UNSUPPORTED_MEDIA_TYPE,
            "Content-Type must be application/json",
        ),
    }
}

/// Go `BearerTokenMiddleware` (server.go lines 1094-1121): skips the
/// `/health` and `/ready` probes, then requires `Bearer <token>` with a
/// constant-time comparison. Registered only when the token is
/// non-empty (server.go line 91).
///
/// State: the expected token `String`.
pub async fn bearer_token(
    axum::extract::State(expected): axum::extract::State<String>,
    req: Request,
    next: Next,
) -> Response {
    // Go: c.Path() == "/health" || c.Path() == "/ready" — echo's route
    // path; for these static routes that equals the request path.
    let path = req.uri().path();
    if path == "/health" || path == "/ready" {
        return next.run(req).await;
    }

    let auth = header_string(req.headers(), HeaderName::from_static("authorization"));
    let Some(auth) = auth else {
        return echo_http_error(
            req.method(),
            StatusCode::UNAUTHORIZED,
            "missing Authorization header",
        );
    };

    // Go: const prefix = "Bearer "; len check then slice compare.
    const PREFIX: &str = "Bearer ";
    if auth.len() < PREFIX.len() || !auth.starts_with(PREFIX) {
        return echo_http_error(
            req.method(),
            StatusCode::UNAUTHORIZED,
            "invalid Authorization header format",
        );
    }

    let token = &auth[PREFIX.len()..];
    if !constant_time_eq(token.as_bytes(), expected.as_bytes()) {
        return echo_http_error(req.method(), StatusCode::UNAUTHORIZED, "invalid token");
    }

    next.run(req).await
}

/// First header value as a string, None when absent or non-UTF-8
/// (Go's `Header.Get` returns "" for absent; callers treat "" / None
/// fail-closed for Host/Origin/Authorization/Content-Type).
fn header_string(headers: &HeaderMap, name: HeaderName) -> Option<String> {
    headers
        .get(name)
        .and_then(|v| v.to_str().ok())
        .map(|s| s.to_string())
}

/// Constant-time byte comparison (Go `subtle.ConstantTimeCompare`).
fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let mut diff = 0u8;
    for (x, y) in a.iter().zip(b) {
        diff |= x ^ y;
    }
    diff == 0
}

#[cfg(test)]
mod tests;