//! Port of `http_post_test.go` (httptest -> wiremock). `lookup` injects a
//! loopback-capable client, as Go's `WithHTTPPostClient` does.

use std::time::{Duration, Instant};

use wiremock::matchers::method;
use wiremock::{Mock, MockServer, ResponseTemplate};

use super::support::*;
use crate::builtins::HTTP_POST;

async fn server(status: u16) -> MockServer {
    let srv = MockServer::start().await;
    Mock::given(method("POST"))
        .respond_with(ResponseTemplate::new(status))
        .mount(&srv)
        .await;
    srv
}

#[tokio::test]
async fn http_post_sends_body_to_url() {
    const PAYLOAD: &str = r#"{"event":"turn_start"}"#;
    let srv = server(204).await;
    let out = call(&lookup(HTTP_POST), session(""), &[&srv.uri(), PAYLOAD]).await.unwrap();
    assert!(out.is_none());

    let reqs = srv.received_requests().await.unwrap();
    assert_eq!(reqs.len(), 1);
    let req = &reqs[0];
    assert_eq!(req.method.as_str(), "POST");
    assert_eq!(req.headers.get("content-type").unwrap(), "application/json");
    let got: serde_json::Value = serde_json::from_slice(&req.body).unwrap();
    assert_eq!(got, serde_json::from_str::<serde_json::Value>(PAYLOAD).unwrap());
}

#[tokio::test]
async fn http_post_empty_body_is_allowed() {
    let srv = server(200).await;
    let out = call(&lookup(HTTP_POST), session(""), &[&srv.uri()]).await.unwrap();
    assert!(out.is_none());
    let reqs = srv.received_requests().await.unwrap();
    assert_eq!(reqs.len(), 1);
    assert!(reqs[0].body.is_empty());
}

#[tokio::test]
async fn http_post_no_op_without_url() {
    let f = lookup(HTTP_POST);
    // Go's nil and empty slices are the same empty slice here.
    let cases: [&[&str]; 3] = [&[], &[""], &["", "body"]];
    for args in cases {
        let out = call(&f, session(""), args)
            .await
            .unwrap_or_else(|e| panic!("args={args:?}: must not error: {e}"));
        assert!(out.is_none(), "args={args:?}: must be a no-op");
    }
}

#[tokio::test]
async fn http_post_swallows_errors() {
    let server_error = server(500).await;
    // Bind, capture the address, then close: the port is now unreachable.
    let unreachable = {
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        format!("http://{}", l.local_addr().unwrap())
    };
    let f = lookup(HTTP_POST);
    for (name, url) in [("non-2xx response", server_error.uri()), ("unreachable receiver", unreachable)] {
        let out = call(&f, session(""), &[&url, "{}"])
            .await
            .unwrap_or_else(|e| panic!("{name}: {e}"));
        assert!(out.is_none(), "{name}");
    }
}

#[tokio::test]
async fn http_post_rejects_non_http_schemes() {
    let f = lookup(HTTP_POST);
    for raw in [
        "file:///etc/passwd",
        "ftp://example.com/",
        "javascript:alert(1)",
        "not-a-url",
        "http://",
        "http://\x7f\x00.example",
    ] {
        let err = call(&f, session(""), &[raw, "{}"])
            .await
            .expect_err(&format!("input {raw:?} must be rejected"))
            .to_string();
        assert!(err.contains("http_post:"), "{raw:?}: {err}");
        assert!(err.contains("http(s)"), "{raw:?}: {err}");
    }
}

#[tokio::test]
async fn http_post_honours_context_cancellation() {
    // Hold the response hostage so the context deadline ends the request.
    let srv = MockServer::start().await;
    Mock::given(method("POST"))
        .respond_with(ResponseTemplate::new(200).set_delay(Duration::from_secs(30)))
        .mount(&srv)
        .await;

    let f = lookup(HTTP_POST);
    let ctx = ctx();
    let cancel = ctx.cancel.clone();
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(30)).await;
        cancel.cancel();
    });

    let start = Instant::now();
    let out = f(ctx, session(""), vec![srv.uri(), "{}".into()]).await;
    let elapsed = start.elapsed();

    // Network errors (incl. cancellation) are swallowed by design.
    assert!(out.unwrap().is_none());
    assert!(elapsed < Duration::from_millis(250), "{elapsed:?}");
}
