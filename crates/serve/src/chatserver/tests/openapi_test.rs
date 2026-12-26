//! Port of `pkg/chatserver/openapi_test.go` (docker-agent, read-only).

use axum::body::Body;
use axum::http::{Request, StatusCode};
use tower::ServiceExt;

use crate::chatserver::server::{new_router, Options};
use crate::chatserver::tests::helpers::{get_json, new_test_server, test_router};

/// Go `TestOpenAPIEndpoint`.
#[tokio::test]
async fn test_openapi_endpoint() {
    let server = new_test_server(&["root"]);
    let router = test_router(server);
    let res = router
        .oneshot(
            Request::builder()
                .method("GET")
                .uri("/openapi.json")
                .body(Body::empty())
                .expect("valid request"),
        )
        .await
        .expect("router is infallible");
    assert_eq!(res.status(), StatusCode::OK);
    assert_eq!(
        res.headers()["content-type"],
        "application/json",
        "schema route serves JSON"
    );

    let bytes = axum::body::to_bytes(res.into_body(), 4 << 20)
        .await
        .expect("response body");
    let doc: serde_json::Value =
        serde_json::from_slice(&bytes).expect("valid OpenAPI document");
    assert_eq!(doc["openapi"], "3.1.0", "OpenAPI version");
    let paths = doc["paths"].as_object().expect("paths object");
    assert!(paths.contains_key("/v1/chat/completions"));
    assert!(paths.contains_key("/v1/models"));
}

/// Go `TestOpenAPIEndpoint_BypassesAuth`.
///
/// `/openapi.json` must be reachable without a bearer token even when
/// `--api-key` is set, so introspection tooling works against locked-down
/// deployments.
#[tokio::test]
async fn test_openapi_endpoint_bypasses_auth() {
    let server = new_test_server(&["root"]);
    let router = new_router(
        server,
        &Options {
            api_key: "secret".to_string(),
            ..Default::default()
        },
    );
    let (status, _) = get_json(router, "/openapi.json").await;
    assert_eq!(status, StatusCode::OK);
}
