//! Port of `pkg/tools/a2a/carderror_test.go`.

use std::time::Duration;

use ruagent_core::Error;
use ruagent_support::modelerrors::{retryable_http_status, StatusError};
use wiremock::{Mock, MockServer, ResponseTemplate};

use super::testserver::{allow_private, ctx};
use super::A2aToolset;
use crate::errors::find;

async fn status_server(template: ResponseTemplate) -> MockServer {
    let srv = MockServer::start().await;
    Mock::given(wiremock::matchers::any())
        .respond_with(template)
        .mount(&srv)
        .await;
    srv
}

async fn start_err(url: &str, opts: super::Options) -> Error {
    A2aToolset::new("test", url, None, opts)
        .start_toolset(&ctx())
        .await
        .expect_err("Start() must fail")
}

fn status_error(err: &Error) -> Option<&StatusError> {
    find::<StatusError>(err)
}

#[tokio::test]
async fn enrich_card_error_retryable_status_arms_gate() {
    for status in [429, 408, 500, 502, 503, 504, 529] {
        let srv = status_server(ResponseTemplate::new(status)).await;
        let err = start_err(&srv.uri(), allow_private()).await;
        let se = status_error(&err)
            .unwrap_or_else(|| panic!("a {status} response must surface as StatusError"));
        assert_eq!(se.status_code, status);
        assert!(
            retryable_http_status(se),
            "status {status} must be classified retryable by the backoff gate"
        );
    }
}

#[tokio::test]
async fn enrich_card_error_non_retryable_status_does_not_arm() {
    for status in [400, 401, 403, 404, 501] {
        let srv = status_server(ResponseTemplate::new(status)).await;
        let err = start_err(&srv.uri(), allow_private()).await;
        let se = status_error(&err).unwrap_or_else(|| {
            panic!("{status} must still surface as StatusError (wrapped for structured access)")
        });
        assert_eq!(se.status_code, status);
        assert!(
            !retryable_http_status(se),
            "status {status} must NOT be classified retryable"
        );
    }
}

#[tokio::test]
async fn enrich_card_error_no_status_no_status_error_connection_refused() {
    let ln = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = ln.local_addr().unwrap();
    drop(ln);
    let err = start_err(&format!("http://{addr}"), allow_private()).await;
    assert!(
        status_error(&err).is_none(),
        "a connection-refused failure must not carry a StatusError"
    );
}

#[tokio::test]
async fn enrich_card_error_no_status_no_status_error_ssrf_blocked() {
    // allow_private_ips is left at its default: the loopback server must
    // never be reached, so its 503 is irrelevant.
    let srv = status_server(ResponseTemplate::new(503)).await;
    let err = start_err(&srv.uri(), Default::default()).await;
    assert!(
        status_error(&err).is_none(),
        "an SSRF-blocked dial must not carry a StatusError"
    );
    assert!(srv.received_requests().await.unwrap_or_default().is_empty());
}

#[tokio::test]
async fn enrich_card_error_no_status_no_status_error_malformed_card() {
    let srv = status_server(ResponseTemplate::new(200).set_body_string("not valid json")).await;
    let err = start_err(&srv.uri(), allow_private()).await;
    assert!(
        status_error(&err).is_none(),
        "a malformed 200 response must not carry a StatusError"
    );
}

#[tokio::test]
async fn enrich_card_error_retry_after_honoured() {
    for status in [503, 429] {
        let srv =
            status_server(ResponseTemplate::new(status).insert_header("Retry-After", "120")).await;
        let err = start_err(&srv.uri(), allow_private()).await;
        let se = status_error(&err).expect("StatusError");
        assert_eq!(se.status_code, status);
        assert_eq!(
            se.retry_after,
            Duration::from_secs(120),
            "the server's Retry-After header must be parsed onto the StatusError"
        );
    }
}

#[tokio::test]
async fn enrich_card_error_no_retry_after_header_leaves_zero() {
    let srv = status_server(ResponseTemplate::new(429)).await;
    let err = start_err(&srv.uri(), allow_private()).await;
    let se = status_error(&err).expect("StatusError");
    assert_eq!(
        se.retry_after,
        Duration::ZERO,
        "no Retry-After header means the gate computes its own delay"
    );
}
