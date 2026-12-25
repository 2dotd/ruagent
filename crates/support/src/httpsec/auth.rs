//! Port of Go's `pkg/httpsec` `BearerAuth` (httpsec.go): static bearer-token
//! authentication for serving commands.
//!
//! Go ships it as an `http.Handler` wrapper; this port exposes the credential
//! check as plain predicates ([`bearer_authorized`] / [`request_authorized`],
//! matching the shapes `crates/serve/src/mcp/httpsec.rs` used as a temporary
//! stand-in), the 401 response Go's middleware writes ([`unauthorized_response`]),
//! and the middleware itself as a tower `Layer`/`Service` pair ([`bearer_auth`]).
//!
//! The token comparison is constant time (`subtle`), mirroring Go's
//! `crypto/subtle.ConstantTimeCompare` — including Go's length short-circuit
//! (the length itself is not secret).

use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;
use std::task::{Context, Poll};

use http::header::{AUTHORIZATION, WWW_AUTHENTICATE};
use http::{HeaderValue, HeaderMap, Request, Response, StatusCode};
use subtle::ConstantTimeEq;
use tower_layer::Layer;
use tower_service::Service;

/// Go's `strings.CutPrefix(header, "Bearer ")` — the prefix is case-sensitive.
const BEARER_PREFIX: &str = "Bearer ";

// ---------------------------------------------------------------------------
// Predicates (Team-F-compatible shapes)
// ---------------------------------------------------------------------------

/// Go `httpsec.BearerAuth` credential check: the `Authorization` header must
/// carry the static token behind a `Bearer ` prefix, compared in constant
/// time. Go: `strings.CutPrefix` + `subtle.ConstantTimeCompare`; a missing
/// prefix or a mismatch both yield `false`.
pub fn bearer_authorized(authorization: Option<&str>, token: &str) -> bool {
    authorized(authorization, token.as_bytes())
}

/// Reads the request `Authorization` header and applies [`bearer_authorized`].
pub fn request_authorized(headers: &HeaderMap, token: &str) -> bool {
    authorized(
        headers
            .get(AUTHORIZATION)
            .and_then(|value| value.to_str().ok()),
        token.as_bytes(),
    )
}

/// Go `BearerAuth`'s rejection response: `401` with `WWW-Authenticate: Bearer`
/// and an empty body (Go writes no body — `w.WriteHeader(401)` only).
///
/// Generic over the response body (`Default` = empty) so any service stack can
/// use it; in axum return position the body infers (`axum::body::Body`), or
/// spell it out: `unauthorized_response::<axum::body::Body>()`.
pub fn unauthorized_response<ResBody: Default>() -> Response<ResBody> {
    let mut res = Response::new(ResBody::default());
    *res.status_mut() = StatusCode::UNAUTHORIZED;
    res.headers_mut()
        .insert(WWW_AUTHENTICATE, HeaderValue::from_static("Bearer"));
    res
}

fn authorized(authorization: Option<&str>, expected: &[u8]) -> bool {
    let Some(header) = authorization else {
        return false;
    };
    let Some(got) = header.strip_prefix(BEARER_PREFIX) else {
        return false;
    };
    got.as_bytes().ct_eq(expected).into()
}

// ---------------------------------------------------------------------------
// BearerAuth middleware (tower Layer + Service)
// ---------------------------------------------------------------------------

/// Go's `httpsec.BearerAuth(token)` as a tower layer: compose with
/// `router.layer(bearer_auth("secret"))`.
#[derive(Clone, Debug)]
pub struct BearerAuthLayer {
    expected: Arc<[u8]>,
}

/// Layer constructor mirroring Go's `httpsec.BearerAuth(token)`.
pub fn bearer_auth(token: &str) -> BearerAuthLayer {
    BearerAuthLayer {
        expected: Arc::from(token.as_bytes()),
    }
}

impl<S> Layer<S> for BearerAuthLayer {
    type Service = BearerAuthService<S>;

    fn layer(&self, inner: S) -> Self::Service {
        BearerAuthService {
            inner,
            expected: self.expected.clone(),
        }
    }
}

/// Middleware authenticating requests with a static bearer token.
#[derive(Clone)]
pub struct BearerAuthService<S> {
    inner: S,
    expected: Arc<[u8]>,
}

impl<ReqBody, ResBody, S> Service<Request<ReqBody>> for BearerAuthService<S>
where
    S: Service<Request<ReqBody>, Response = Response<ResBody>>,
    S::Future: Send + 'static,
    S::Error: Send + 'static,
    // Go's 401 writes no body, so the empty `Default` is faithful. Send keeps
    // the boxed future Send and 'static keeps it boxed (axum's `Router::layer`
    // bounds).
    ResBody: Default + Send + 'static,
{
    type Response = Response<ResBody>;
    type Error = S::Error;
    type Future =
        Pin<Box<dyn Future<Output = Result<Response<ResBody>, S::Error>> + Send + 'static>>;

    fn poll_ready(&mut self, cx: &mut Context<'_>) -> Poll<Result<(), Self::Error>> {
        self.inner.poll_ready(cx)
    }

    fn call(&mut self, req: Request<ReqBody>) -> Self::Future {
        let authorization = req
            .headers()
            .get(AUTHORIZATION)
            .and_then(|value| value.to_str().ok());
        if !authorized(authorization, &self.expected) {
            return Box::pin(std::future::ready(Ok(unauthorized_response::<ResBody>())));
        }
        Box::pin(self.inner.call(req))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use bytes::Bytes;
    use http::Method;
    use http_body_util::{BodyExt, Full};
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

    /// Drives the BearerAuth middleware with `secret` configured and the given
    /// Authorization header. Returns (status, inner-called, WWW-Authenticate).
    async fn bearer_case(authorization: Option<&str>) -> (u16, bool, Option<String>) {
        let called = Arc::new(AtomicBool::new(false));
        let mut svc = bearer_auth("secret").layer(Echo {
            called: called.clone(),
        });
        let mut builder = Request::builder().method(Method::GET).uri("/");
        if let Some(value) = authorization {
            builder = builder.header(AUTHORIZATION, value);
        }
        let req = builder.body(Full::new(Bytes::new())).expect("request");
        let res = svc.call(req).await.expect("infallible");
        (
            res.status().as_u16(),
            called.load(Ordering::SeqCst),
            res.headers()
                .get(WWW_AUTHENTICATE)
                .map(|value| value.to_str().expect("ascii").to_string()),
        )
    }

    /// One macro-generated test per Go TestBearerAuth subcase.
    macro_rules! go_bearer_case {
        ($name:ident, $authorization:expr, $want_status:expr, $want_called:expr) => {
            #[tokio::test]
            async fn $name() {
                let (status, called, www) = bearer_case($authorization).await;
                assert_eq!(status, $want_status, "authorization {:?}", $authorization);
                assert_eq!(called, $want_called, "authorization {:?}", $authorization);
                if !$want_called {
                    assert_eq!(www.as_deref(), Some("Bearer"));
                }
            }
        };
    }

    // -----------------------------------------------------------------------
    // Go TestBearerAuth (pkg/httpsec/httpsec_test.go) — all 5 cases, 1:1.
    // -----------------------------------------------------------------------

    go_bearer_case!(go_missing, None::<&str>, 401, false);
    go_bearer_case!(go_wrong_scheme, Some("Basic secret"), 401, false);
    go_bearer_case!(go_wrong_token, Some("Bearer wrong"), 401, false);
    go_bearer_case!(go_empty_token, Some("Bearer "), 401, false);
    go_bearer_case!(go_matching_token, Some("Bearer secret"), 204, true);

    // -----------------------------------------------------------------------
    // Predicate edges — Go CutPrefix / ConstantTimeCompare semantics.
    // -----------------------------------------------------------------------

    #[test]
    fn bearer_authorized_table() {
        for (authorization, want) in [
            (None, false),
            (Some(""), false),
            (Some("secret"), false),          // no scheme prefix
            (Some("bearer secret"), false),   // prefix is case-sensitive
            (Some("Bearer\tsecret"), false),  // tab is not the single space
            (Some("Bearer  secret"), false),  // double space → got " secret"
            (Some("Bearer secret "), false),  // trailing space → got "secret "
            (Some("Bearer secret extra"), false),
            (Some("Bearer secret"), true),
            (Some("Bearer secret2"), false),
        ] {
            assert_eq!(bearer_authorized(authorization, "secret"), want, "{authorization:?}");
        }
    }

    #[test]
    fn empty_configured_token_authenticates_bare_prefix() {
        // Edge beyond the Go table (documented): Go's
        // ConstantTimeCompare("", "") == 1, so "Bearer " against an empty
        // configured token authenticates. Kept for fidelity.
        assert!(bearer_authorized(Some("Bearer "), ""));
        assert!(!bearer_authorized(Some("Bearer x"), ""));
        assert!(!bearer_authorized(None, ""));
    }

    #[test]
    fn request_authorized_reads_header() {
        // Team-F-compatible shape: same signature, same semantics.
        let mut headers = HeaderMap::new();
        assert!(!request_authorized(&headers, "secret"));
        headers.insert(AUTHORIZATION, "Bearer secret".parse().unwrap());
        assert!(request_authorized(&headers, "secret"));
        headers.insert(AUTHORIZATION, "Bearer wrong".parse().unwrap());
        assert!(!request_authorized(&headers, "secret"));
    }

    #[test]
    fn unauthorized_response_shape() {
        let res = unauthorized_response::<Full<Bytes>>();
        assert_eq!(res.status(), StatusCode::UNAUTHORIZED);
        assert_eq!(res.headers().get(WWW_AUTHENTICATE).unwrap(), "Bearer");
    }

    #[tokio::test]
    async fn unauthorized_response_body_is_empty() {
        // Go's 401 writes no body (WriteHeader only) — ResBody::default().
        let res = unauthorized_response::<Full<Bytes>>();
        let body = res.into_body().collect().await.unwrap().to_bytes();
        assert!(body.is_empty());
    }
}