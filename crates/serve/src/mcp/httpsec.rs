//! Port of the `BearerAuth` primitive from docker-agent `pkg/httpsec/httpsec.go`.
//!
//! Go ships it as an `http.Handler` middleware; the Rust HTTP surface in this
//! module is an axum fallback handler (no tower layer), so the check is exposed
//! as a plain predicate plus the 401 response Go's middleware writes. The
//! `OriginMatcher` half of `pkg/httpsec` (CORS) is out of `pkg/mcp`'s scope and
//! is not ported here.

use axum::http::{HeaderMap, StatusCode, header::WWW_AUTHENTICATE};
use axum::response::Response;

/// Go `httpsec.BearerAuth` credential check: the `Authorization` header must
/// carry the static token behind a `Bearer ` prefix, compared in constant time.
///
/// Go uses `strings.CutPrefix(header, "Bearer ")` + `subtle.ConstantTimeCompare`;
/// a missing prefix or a mismatch both yield `false`.
pub fn bearer_authorized(authorization: Option<&str>, token: &str) -> bool {
    let Some(header) = authorization else {
        return false;
    };
    let Some(got) = header.strip_prefix("Bearer ") else {
        return false;
    };
    constant_time_eq(got.as_bytes(), token.as_bytes())
}

/// Go `subtle.ConstantTimeCompare`: equal length and equal contents. Like Go,
/// unequal lengths short-circuit (the length itself is not secret).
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

/// Go `BearerAuth`'s rejection response: `401` with `WWW-Authenticate: Bearer`
/// and an empty body.
pub fn unauthorized_response() -> Response {
    Response::builder()
        .status(StatusCode::UNAUTHORIZED)
        .header(WWW_AUTHENTICATE, "Bearer")
        .body(axum::body::Body::empty())
        .expect("valid 401 response")
}

/// Reads the request `Authorization` header and applies [`bearer_authorized`].
pub fn request_authorized(headers: &HeaderMap, token: &str) -> bool {
    bearer_authorized(
        headers
            .get(axum::http::header::AUTHORIZATION)
            .and_then(|v| v.to_str().ok()),
        token,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    // Go TestBearerAuth (pkg/httpsec) — the three cases pkg/mcp's
    // TestHTTPBearerAuth drives through the middleware.
    #[test]
    fn bearer_auth_cases() {
        for (name, header, want) in [
            ("missing", None, false),
            ("wrong", Some("Bearer wrong"), false),
            ("correct", Some("Bearer secret"), true),
        ] {
            assert_eq!(bearer_authorized(header, "secret"), want, "{name}");
        }
        // Go CutPrefix semantics: a bare token without the scheme prefix fails.
        assert!(!bearer_authorized(Some("secret"), "secret"));
        assert!(!bearer_authorized(Some("bearer secret"), "secret"));
    }

    #[test]
    fn unauthorized_response_shape() {
        let resp = unauthorized_response();
        assert_eq!(resp.status(), StatusCode::UNAUTHORIZED);
        assert_eq!(
            resp.headers().get(WWW_AUTHENTICATE).unwrap(),
            "Bearer"
        );
    }
}