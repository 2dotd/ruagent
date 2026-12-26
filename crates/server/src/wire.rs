//! Port of docker-agent `pkg/runtime/wire/server.go`: the
//! (work-in-progress) HTTP transport for the runtime. It exposes the
//! [`LoadTeamRequest`]/[`CreateSessionRequest`] payloads
//! (`ruagent-runtime`'s `runtime::payload` types) as JSON-over-HTTP
//! endpoints so a future server process can host the same backend a CLI
//! process drives in-process.
//!
//! Go's package doc: today the package contains only the server-side
//! decode/encode scaffolding plus round-trip tests. There is no client (a
//! future commit adds `wire::Client` driving `remote::Runtime`), no
//! streaming endpoint (a future commit adds `/v1/session/run`), and no
//! authentication (deliberately out of scope for the scaffold).

use std::sync::Arc;

use anyhow::Result;
use async_trait::async_trait;
use axum::body::{to_bytes, Body};
use axum::extract::{Request, State};
use axum::http::{header, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{post, Router};
use ruagent_core::Context;
use ruagent_runtime::runtime::payload::{CreateSessionRequest, LoadTeamRequest};
use ruagent_runtime::runtime::ERR_UNSUPPORTED;
use ruagent_runtime::session::SafetyPolicy;
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};

/// Go `wire.LoadTeamResponse`: the bare minimum a client needs to tell the
/// user 'the team loaded; here are the agents you can talk to'. The
/// server-side load result itself is intentionally NOT returned: it holds
/// live toolset handles the client cannot use.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct LoadTeamResponse {
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub agent_names: Vec<String>,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub default_agent: String,
}

/// Go `wire.CreateSessionResponse`: identifies a freshly created session.
/// The session document itself comes back later via the (yet-to-be-added)
/// `/v1/session/run` streaming endpoint.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct CreateSessionResponse {
    pub session_id: String,
}

/// Go `wire.Backend`: the surface [`new_handler`] expects. It is the
/// wire-side mirror of `cmd/root.backend` without the cleanup-closure
/// return values — those are owned server-side and don't cross the wire.
#[async_trait]
pub trait Backend: Send + Sync {
    /// Go `Backend.LoadTeam`. The context carries request-scoped
    /// cancellation in Go; see the handler note in [`new_handler`].
    async fn load_team(&self, ctx: &Context, req: LoadTeamRequest) -> Result<LoadTeamResponse>;
    /// Go `Backend.CreateSession`.
    async fn create_session(
        &self,
        ctx: &Context,
        req: CreateSessionRequest,
    ) -> Result<CreateSessionResponse>;
}

/// Go `maxRequestBodyBytes`: caps the JSON payload size each handler reads
/// before failing the request. The cap exists purely to keep an unbounded
/// body from being read into memory; the largest legitimate request today
/// (`CreateSessionRequest`) is a few dozen bytes, so 1 MiB is generous by
/// orders of magnitude. Bump it (or make it configurable) when a future
/// endpoint legitimately needs more.
const MAX_REQUEST_BODY_BYTES: usize = 1 << 20; // 1 MiB

/// Go `NewHandler`: decodes the JSON request payloads, dispatches to the
/// backend, and JSON-encodes the response.
///
/// Routes (subject to versioning under `/v1/`):
/// - `POST /v1/team/load` → [`Backend::load_team`]
/// - `POST /v1/session/create` → [`Backend::create_session`]
pub fn new_handler(backend: impl Backend + 'static) -> Router {
    // Go captures `b` directly in the two handler closures; axum's State
    // extractor needs a Clone-able state, so the backend is shared behind
    // an Arc (ledger §5).
    let backend: Arc<dyn Backend> = Arc::new(backend);
    Router::new()
        .route("/v1/team/load", post(load_team))
        .route("/v1/session/create", post(create_session))
        .with_state(backend)
}

/// Go's team/load closure.
async fn load_team(State(backend): State<Arc<dyn Backend>>, req: Request) -> Response {
    // Go passes r.Context() (request-scoped cancellation) to the backend.
    // The scaffold has no request-scoped Context insertion point yet, so a
    // background Context is passed (ledger §5 — a future server middleware
    // can insert the real one via request extensions).
    let ctx = Context::background();
    let req = match decode_json::<LoadTeamRequestDto>(req).await {
        Ok(req) => LoadTeamRequest::from(req),
        Err(response) => return response,
    };
    match backend.load_team(&ctx, req).await {
        Ok(resp) => write_json(StatusCode::OK, &resp),
        Err(err) => write_error(&err),
    }
}

/// Go's session/create closure.
async fn create_session(State(backend): State<Arc<dyn Backend>>, req: Request) -> Response {
    let ctx = Context::background();
    let req = match decode_json::<CreateSessionRequestDto>(req).await {
        Ok(req) => CreateSessionRequest::from(req),
        Err(response) => return response,
    };
    match backend.create_session(&ctx, req).await {
        Ok(resp) => write_json(StatusCode::OK, &resp),
        Err(err) => write_error(&err),
    }
}

/// Go `decodeJSON`: reads the body under the size cap and strict-decodes
/// it. Go wraps the body in `http.MaxBytesReader` and runs a
/// `DisallowUnknownFields` decoder; both failure modes surface as the 400
/// text response Go's handlers build via `http.Error`.
///
/// The decode is hand-rolled instead of axum's `Json` extractor: axum maps
/// serde data errors (unknown fields, type mismatches) to 422, while Go's
/// contract pins 400 + the error text (ledger §5). Go also does not check
/// Content-Type, which `Json` would enforce with 415.
async fn decode_json<T: DeserializeOwned>(req: Request) -> Result<T, Response> {
    let bytes = match to_bytes(req.into_body(), MAX_REQUEST_BODY_BYTES).await {
        Ok(bytes) => bytes,
        // Go: the MaxBytesReader limit error surfaces as a decode error →
        // http.Error 400.
        Err(e) => return Err(text_error(StatusCode::BAD_REQUEST, &e.to_string())),
    };
    serde_json::from_slice(&bytes).map_err(|e| text_error(StatusCode::BAD_REQUEST, &e.to_string()))
}

/// Go `writeJSON`: Content-Type + status, then encode. An encode failure
/// only logs (Go: `slog.Error`); the status is already committed, so the
/// body stays empty (Go would have written a partial body).
fn write_json(status: StatusCode, value: &impl Serialize) -> Response {
    let mut response = Response::new(Body::empty());
    *response.status_mut() = status;
    response
        .headers_mut()
        .insert(header::CONTENT_TYPE, HeaderValue::from_static("application/json"));
    match serde_json::to_vec(value) {
        Ok(body) => *response.body_mut() = Body::from(body),
        Err(e) => tracing::error!("wire: encode response: {e}"),
    }
    response
}

/// Go `writeError`: [`ERR_UNSUPPORTED`] maps to 501 so a client driving
/// `remote::Runtime` can surface a clear 'feature not supported by the
/// server' message; everything else becomes 500.
fn write_error(err: &anyhow::Error) -> Response {
    // Go: errors.Is(err, runtime.ErrUnsupported) — wrapping-aware.
    // ruagent's error carries no typed identity (the runtime's
    // `unsupported()` is `Error::Other(anyhow!(ERR_UNSUPPORTED))`), so the
    // rendered message is matched (precedent: app's is_unsupported; the
    // wire test wraps the sentinel, hence `contains`, not `==`).
    let status = if err.to_string().contains(ERR_UNSUPPORTED) {
        StatusCode::NOT_IMPLEMENTED
    } else {
        StatusCode::INTERNAL_SERVER_ERROR
    };
    text_error(status, &err.to_string())
}

/// Go `http.Error`: text/plain body + trailing newline, nosniff.
fn text_error(status: StatusCode, message: &str) -> Response {
    (
        status,
        [
            (
                header::CONTENT_TYPE,
                HeaderValue::from_static("text/plain; charset=utf-8"),
            ),
            (header::X_CONTENT_TYPE_OPTIONS, HeaderValue::from_static("nosniff")),
        ],
        Body::from(format!("{message}\n")),
    )
        .into_response()
}

// ---------------------------------------------------------------------------
// Strict request mirrors.
// ---------------------------------------------------------------------------
//
// Go decodes straight into `runtime.LoadTeamRequest` /
// `runtime.CreateSessionRequest` with a `DisallowUnknownFields` decoder:
// strictness is a property of the wire decoder, not of the payload types
// (`ruagent-runtime`'s structs stay lenient for other callers). These
// strict mirrors carry the same wire fields. A payload field added without
// a DTO update gets rejected here (400) instead of drifting silently.

/// Strict mirror of [`LoadTeamRequest`]'s wire fields.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct LoadTeamRequestDto {
    #[serde(default)]
    model_overrides: Vec<String>,
    #[serde(default)]
    prompt_files: Vec<String>,
}

impl From<LoadTeamRequestDto> for LoadTeamRequest {
    fn from(dto: LoadTeamRequestDto) -> Self {
        LoadTeamRequest {
            model_overrides: dto.model_overrides,
            prompt_files: dto.prompt_files,
        }
    }
}

/// Strict mirror of [`CreateSessionRequest`]'s wire fields. Every field
/// defaults: Go's decoder leaves missing fields at their zero value (it
/// only rejects *unknown* fields).
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct CreateSessionRequestDto {
    #[serde(default)]
    agent_name: String,
    #[serde(default)]
    tools_approved: bool,
    #[serde(default)]
    safety_policy: SafetyPolicy,
    #[serde(default)]
    hide_tool_results: bool,
    #[serde(default)]
    session_db: String,
    #[serde(default)]
    resume_session_id: String,
    #[serde(default)]
    snapshots_enabled: bool,
    #[serde(default)]
    working_dir: String,
}

impl From<CreateSessionRequestDto> for CreateSessionRequest {
    fn from(dto: CreateSessionRequestDto) -> Self {
        CreateSessionRequest {
            agent_name: dto.agent_name,
            tools_approved: dto.tools_approved,
            safety_policy: dto.safety_policy,
            hide_tool_results: dto.hide_tool_results,
            session_db: dto.session_db,
            resume_session_id: dto.resume_session_id,
            snapshots_enabled: dto.snapshots_enabled,
            working_dir: dto.working_dir,
        }
    }
}

#[cfg(test)]
#[path = "wire_tests.rs"]
mod wire_tests;
