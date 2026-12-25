//! Port of Go's `pkg/httpsec` — HTTP security primitives for serving commands.
//!
//! Go file → Rust module map:
//! - `httpsec.go` (`ParseOrigins`/`OriginMatcher`/`validateOrigin`) → [`origin`]
//! - `httpsec.go` (`BearerAuth`) → [`auth`]
//! - `host.go` (`LoopbackHost`/`isLoopbackHost`/`ValidateListenerAuth`) → [`host`]
//!
//! Go's `TestPackageDoesNotDependOnEcho` (asserts the package pulls in no web
//! framework) has no direct Rust analog to port: the non-test dependencies of
//! this module are `http`, `tower-layer`, `tower-service`, `subtle`, and the
//! crate's existing `regex` — no web framework. `axum` appears only as a
//! dev-dependency for the single composition test below.

mod auth;
mod host;
mod origin;

pub use auth::{
    bearer_auth, bearer_authorized, request_authorized, unauthorized_response, BearerAuthLayer,
    BearerAuthService,
};
pub use host::{
    host_header_allowed, is_loopback_host, loopback_host, validate_listener_auth, ListenerAddr,
    LoopbackHostLayer, LoopbackHostService,
};
pub use origin::{parse_origins, OriginMatcher};

#[cfg(test)]
mod composition_tests {
    //! The one axum composition test: both middleware layers work under
    //! `Router::layer` (response `IntoResponse`, error `Into<Infallible>`,
    //! future `Send + 'static`). Layer order matches a Go-style stack:
    //! `LoopbackHost(BearerAuth(handler))` — the last `.layer()` is outermost.

    use super::*;
    use axum::body::Body;
    use axum::http::header::{AUTHORIZATION, HOST};
    use axum::http::{Request, StatusCode};
    use axum::routing::get;
    use axum::Router;
    use http_body_util::BodyExt;
    use tower_service::Service as _;

    fn app() -> Router {
        Router::new()
            .route("/", get(|| async { StatusCode::NO_CONTENT }))
            .layer(bearer_auth("secret"))
            .layer(loopback_host())
    }

    async fn send(host: Option<&str>, authorization: Option<&str>) -> (StatusCode, Vec<u8>) {
        let mut builder = Request::builder().uri("/");
        if let Some(host) = host {
            builder = builder.header(HOST, host);
        }
        if let Some(authorization) = authorization {
            builder = builder.header(AUTHORIZATION, authorization);
        }
        let res = app().call(builder.body(Body::empty()).unwrap()).await.unwrap();
        let status = res.status();
        let body = res.into_body().collect().await.unwrap().to_bytes().to_vec();
        (status, body)
    }

    #[tokio::test]
    async fn authorized_loopback_request_reaches_handler() {
        let (status, body) = send(Some("localhost"), Some("Bearer secret")).await;
        assert_eq!(status, StatusCode::NO_CONTENT);
        assert!(body.is_empty());
    }

    #[tokio::test]
    async fn rebinding_host_is_rejected_before_auth() {
        // Outer layer: a bad Host gets 403 even with a valid token, and the
        // Go text body survives the axum Body conversion.
        let (status, body) = send(Some("attacker.example"), Some("Bearer secret")).await;
        assert_eq!(status, StatusCode::FORBIDDEN);
        assert_eq!(&body[..], b"invalid Host header\n");
    }

    #[tokio::test]
    async fn missing_token_is_rejected_after_host_check() {
        let (status, body) = send(Some("localhost"), None).await;
        assert_eq!(status, StatusCode::UNAUTHORIZED);
        assert!(body.is_empty());
    }

    #[tokio::test]
    async fn missing_host_header_is_rejected() {
        // HTTP/1.1 without a Host header: Go's r.Host is "" → 403. (HTTP/2
        // :authority reaches Request::host through the URI fallback instead.)
        let (status, body) = send(None, Some("Bearer secret")).await;
        assert_eq!(status, StatusCode::FORBIDDEN);
        assert_eq!(&body[..], b"invalid Host header\n");
    }
}