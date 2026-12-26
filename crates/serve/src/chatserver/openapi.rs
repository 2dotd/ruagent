//! Port of `pkg/chatserver/openapi.go` (docker-agent, read-only).

use axum::body::Body;
use axum::http::{header::CONTENT_TYPE, StatusCode};
use axum::response::{IntoResponse, Response};

/// Go `//go:embed openapi.json`. Embedding the JSON keeps the schema
/// diffable and tractable to review, and means we don't pay a generation
/// step on every build.
pub const OPENAPI_SPEC: &str = include_str!("openapi.json");

/// Go `handleOpenAPI`: serves the static OpenAPI document. It is exempted
/// from the bearer-auth middleware so tooling that wants to introspect the
/// API can do so without credentials.
pub async fn handle_openapi() -> Response {
    (
        StatusCode::OK,
        [(CONTENT_TYPE, "application/json")],
        Body::from(OPENAPI_SPEC),
    )
        .into_response()
}
