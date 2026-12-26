//! Port of `pkg/chatserver/handlers_test.go` (docker-agent, read-only).
//!
//! Deviations:
//! - Go calls the handlers directly against `httptest.NewRecorder`; the
//!   port drives the real router in-process (see [`helpers`]).
//! - `TestWriteError_ShapeAndType` has no standalone `writeError` in the
//!   port (it is inlined into `respond_json`/`json_response`); the shape
//!   contract — status→type mapping plus the error envelope — is asserted
//!   on the same [`ErrorResponse`] construction the handlers use. The
//!   through-the-router 400/500 envelopes are covered by the other tests
//!   in this file and the lifecycle suite.
//! - `openai.Model{}.Object.Default()` (the SDK constant `"model"`) becomes
//!   the literal, matching [`Model::new`]'s documented wire shape.

use axum::http::StatusCode;

use crate::chatserver::tests::helpers::{get_json, new_test_server, post_json, test_router};
use crate::chatserver::types::{ErrorResponse, err_type_for};

/// Go `TestHandleModels`.
#[tokio::test]
async fn test_handle_models() {
    let server = new_test_server(&["root", "reviewer"]);
    let (status, body) = get_json(test_router(server), "/v1/models").await;
    assert_eq!(status, StatusCode::OK);

    let got: serde_json::Value = serde_json::from_str(&body).expect("valid JSON");
    assert_eq!(got["object"], "list");
    let data = got["data"].as_array().expect("data array");
    assert_eq!(data.len(), 2);

    let mut ids: Vec<&str> = data.iter().map(|m| m["id"].as_str().unwrap()).collect();
    ids.sort();
    // Go: assert.ElementsMatch.
    assert_eq!(ids, vec!["reviewer", "root"]);
    for m in data {
        assert_eq!(m["owned_by"], "docker-agent");
        // openai.Model's typed object constant always serialises to "model".
        assert_eq!(m["object"], "model");
    }
}

/// Go `TestHandleChatCompletions_RejectsBadJSON`.
#[tokio::test]
async fn test_handle_chat_completions_rejects_bad_json() {
    let server = new_test_server(&["root"]);
    let (status, body) = post_json(test_router(server), "/v1/chat/completions", "not json").await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert!(
        body.contains("invalid_request_error"),
        "body must carry the client-error type: {body}"
    );
}

/// Go `TestHandleChatCompletions_RejectsEmptyMessages`.
#[tokio::test]
async fn test_handle_chat_completions_rejects_empty_messages() {
    let server = new_test_server(&["root"]);
    let (status, body) =
        post_json(test_router(server), "/v1/chat/completions", r#"{"messages":[]}"#).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);

    let got: ErrorResponseShape =
        serde_json::from_str(&body).expect("error envelope must parse");
    assert_eq!(got.error.kind, "invalid_request_error");
    assert!(
        got.error.message.contains("at least one message"),
        "message must explain the rejection: {}",
        got.error.message
    );
}

/// Go `TestHandleChatCompletions_RejectsHistoryWithoutUser`.
#[tokio::test]
async fn test_handle_chat_completions_rejects_history_without_user() {
    let server = new_test_server(&["root"]);
    let body = r#"{"messages":[{"role":"system","content":"be helpful"}]}"#;
    let (status, body) = post_json(test_router(server), "/v1/chat/completions", body).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert!(
        body.contains("no user message"),
        "body must explain the rejection: {body}"
    );
}

/// Go `TestWriteError_ShapeAndType` (both table subcases).
#[test]
fn test_write_error_shape_and_type() {
    let cases: [(u16, &str, &str); 2] = [
        (400, "bad input", "invalid_request_error"),
        (500, "boom", "internal_error"),
    ];
    for (status, message, want_type) in cases {
        // Go: writeError(c, status, message) → rec.Code + ErrorResponse.
        let err = ErrorResponse::new(message, err_type_for(status));
        let got: serde_json::Value = serde_json::to_value(&err).unwrap();
        assert_eq!(got["error"]["message"], message, "status {status}");
        assert_eq!(got["error"]["type"], want_type, "status {status}");
    }
}

/// Deserialize-side mirror of the Go `ErrorResponse` struct (the production
/// type is serialize-only).
#[derive(serde::Deserialize)]
struct ErrorResponseShape {
    error: ErrorDetailShape,
}

#[derive(serde::Deserialize)]
struct ErrorDetailShape {
    message: String,
    #[serde(rename = "type")]
    kind: String,
}
