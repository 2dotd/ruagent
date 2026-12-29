//! Port of the remaining docker-agent `pkg/server/server.go` handlers:
//! health/readiness, session status/snapshot/control, message edits, the
//! run-agent and `/events` SSE streams, batch operations, queue status and
//! recovery export.
//!
//! Every handler keeps Go's status codes and message texts. Request bodies
//! bind through [`bind`] (echo `c.Bind`: an empty body leaves the zero
//! value, malformed JSON is a 400 `invalid request body: …`). Handlers that
//! stream (`runAgent`, `sessionEvents`) own a request [`Context`] whose
//! cancel fires when the response body is dropped (Go:
//! `c.Request().Context()` ends on client disconnect).

use std::convert::Infallible;
use std::sync::Arc;
use std::time::Duration;

use axum::body::{Body, Bytes};
use axum::extract::{Path, Query, State};
use axum::http::{header, HeaderMap, HeaderValue, Method, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::Json;
use ruagent_config::GoDuration;
use ruagent_core::{Context, Error};
use ruagent_runtime::runtime::{ERR_FOLLOW_UP_QUEUE_FULL, ERR_STEER_QUEUE_FULL};
use ruagent_runtime::session::{Item, Session};
use serde::de::DeserializeOwned;
use serde::Deserialize;
use serde_json::{json, Value};
use tokio::sync::mpsc;
use tokio_util::sync::{CancellationToken, DropGuard};

use super::{AppState, MAX_API_TIMEOUT};
use crate::api::{
    AddMessageRequest, AddSummaryRequest, BatchDeleteSessionsRequest, BatchDeleteSessionsResponse,
    BatchExportSessionsRequest, ErrorResponse, FollowUpResponse, ForkSessionRequest,
    HealthResponse, QueueDepth, QueueDepthResponse, ReadyResponse, ResumeElicitationRequest,
    ResumeSessionRequest, RunAgentRequest, SessionResponse, SetSessionStarredRequest,
    SteerSessionRequest, UpdateSessionPermissionsRequest, UpdateSessionTitleRequest,
    UpdateSessionTitleResponse, UpdateSessionTokensRequest, ERR_CODE_UNKNOWN_SESSION,
};
use crate::eventlog::SeqEvent;
use crate::security::echo_http_error;
use crate::session_manager::{agents_api_entry, api_title_source, is_session_error, SessionError};

/// Go `maxSummaryModelNameLen` (server.go:899).
pub(crate) const MAX_SUMMARY_MODEL_NAME_LEN: usize = 256;

type HandlerResult = std::result::Result<Response, Response>;

fn http_error(method: &Method, status: StatusCode, msg: &str) -> Response {
    echo_http_error(method, status, msg)
}

fn ok_json(status: StatusCode, v: impl serde::Serialize) -> Response {
    (status, Json(v)).into_response()
}

/// Go `c.Bind(&req)` for JSON bodies: an empty body binds nothing.
fn bind<T: DeserializeOwned + Default>(
    method: &Method,
    body: &Bytes,
) -> std::result::Result<T, Response> {
    if body.is_empty() {
        return Ok(T::default());
    }
    serde_json::from_slice(body).map_err(|e| {
        http_error(
            method,
            StatusCode::BAD_REQUEST,
            &format!("invalid request body: {e}"),
        )
    })
}

fn collapse(r: HandlerResult) -> Response {
    r.unwrap_or_else(|e| e)
}

/// Go `time.ParseDuration` on a query value, clamped to `maxAPITimeout`.
fn parse_timeout(method: &Method, what: &str, v: &str) -> std::result::Result<Duration, Response> {
    GoDuration::parse(v)
        .map(|d| d.to_std().min(MAX_API_TIMEOUT))
        .map_err(|e| {
            http_error(
                method,
                StatusCode::BAD_REQUEST,
                &format!("invalid {what}: {e}"),
            )
        })
}

/// Go `agentSourceHTTPError` (server.go:268).
pub(crate) fn agent_source_http_error(method: &Method, operation: &str, err: &Error) -> Response {
    if is_session_error(err, SessionError::AgentNotFound) {
        http_error(method, StatusCode::NOT_FOUND, &err.to_string())
    } else if is_session_error(err, SessionError::AgentSourceUnavailable) {
        http_error(
            method,
            StatusCode::BAD_GATEWAY,
            &format!("{operation}: {err}"),
        )
    } else {
        http_error(
            method,
            StatusCode::INTERNAL_SERVER_ERROR,
            &format!("{operation}: {err}"),
        )
    }
}

/// A request-scoped context cancelled when the guard (held by the
/// response body) drops.
fn request_context() -> (Context, DropGuard) {
    let ctx = Context::background().child();
    let guard = ctx.cancel.clone().drop_guard();
    (ctx, guard)
}

/// An SSE body fed by `rx`; dropping the body cancels `guard`'s context.
fn sse_body(rx: mpsc::UnboundedReceiver<Bytes>, guard: DropGuard) -> Response {
    let stream = futures::stream::unfold((rx, guard), |(mut rx, guard)| async move {
        rx.recv()
            .await
            .map(|chunk| (Ok::<_, Infallible>(chunk), (rx, guard)))
    });
    let mut resp = Response::new(Body::from_stream(stream));
    let headers = resp.headers_mut();
    headers.insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("text/event-stream"),
    );
    headers.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-cache"));
    headers.insert(header::CONNECTION, HeaderValue::from_static("keep-alive"));
    resp
}

// ---------------------------------------------------------------------------
// Health / readiness.
// ---------------------------------------------------------------------------

/// Go `health` (server.go:1014).
pub(crate) async fn health() -> Response {
    ok_json(
        StatusCode::OK,
        HealthResponse {
            status: "ok".into(),
            version: String::new(),
        },
    )
}

/// Go `ready` (server.go:1020): a store probe bounded to 100ms; a timeout
/// still counts as connected.
pub(crate) async fn ready(State(app): State<AppState>) -> Response {
    let probe = tokio::time::timeout(
        Duration::from_millis(100),
        app.sm.get_sessions(&Context::background()),
    )
    .await;
    let (store_connected, active_sessions) = match probe {
        Ok(Ok(sessions)) => (true, sessions.len() as i64),
        Ok(Err(_)) => (false, 0),
        Err(_) => (true, 0),
    };
    let status = if store_connected {
        StatusCode::OK
    } else {
        StatusCode::SERVICE_UNAVAILABLE
    };
    ok_json(
        status,
        ReadyResponse {
            ready: store_connected,
            active_sessions,
            store_connected,
            toolset_health: if store_connected { "ok" } else { "unavailable" }.into(),
            latest_error: if store_connected {
                String::new()
            } else {
                "store disconnected".into()
            },
        },
    )
}

#[derive(Debug, Deserialize)]
pub(crate) struct TimeoutQuery {
    timeout: Option<String>,
}

/// Go `sessionsReady` (server.go:184): blocks until a session registers
/// (default 30s, max 5m).
pub(crate) async fn sessions_ready(
    State(app): State<AppState>,
    method: Method,
    Query(q): Query<TimeoutQuery>,
) -> Response {
    collapse(
        async {
            let mut timeout = Duration::from_secs(30);
            if let Some(v) = q.timeout.as_deref().filter(|v| !v.is_empty()) {
                timeout = parse_timeout(&method, "timeout", v)?;
            }
            let ctx = Context::background().child();
            let waited = tokio::time::timeout(timeout, app.sm.wait_ready(&ctx)).await;
            if !matches!(waited, Ok(Ok(()))) {
                return Err(http_error(
                    &method,
                    StatusCode::SERVICE_UNAVAILABLE,
                    "no sessions registered within timeout",
                ));
            }
            Ok(ok_json(StatusCode::OK, json!({"status": "ready"})))
        }
        .await,
    )
}

// ---------------------------------------------------------------------------
// Session create / fork / reads.
// ---------------------------------------------------------------------------

/// Go `createSession` (server.go:311).
pub(crate) async fn create_session(
    State(app): State<AppState>,
    method: Method,
    body: Bytes,
) -> Response {
    collapse(
        async {
            let template = bind_session_template(&body).map_err(|e| {
                http_error(
                    &method,
                    StatusCode::BAD_REQUEST,
                    &format!("invalid request body: {e}"),
                )
            })?;
            match app
                .sm
                .create_session(&Context::background(), &template)
                .await
            {
                Ok(sess) => Ok(ok_json(StatusCode::OK, sess)),
                Err(e) if is_session_error(&e, SessionError::InvalidWorkingDir(String::new())) => {
                    Err(http_error(&method, StatusCode::BAD_REQUEST, &e.to_string()))
                }
                Err(e) => Err(agent_source_http_error(
                    &method,
                    "failed to create session",
                    &e,
                )),
            }
        }
        .await,
    )
}

/// Go `c.Bind(&session.Session{})`: a partial JSON object overlays the
/// zero session (ruagent's `Session` requires its fields, so the overlay
/// starts from a zeroed template).
fn bind_session_template(body: &[u8]) -> std::result::Result<Session, serde_json::Error> {
    let mut zero = Session::new();
    zero.id.clear();
    zero.max_iterations = 0;
    zero.max_consecutive_tool_calls = 0;
    zero.max_old_tool_call_tokens = 0;
    zero.max_tool_result_tokens = 0;
    zero.tools_approved = false;
    if body.is_empty() {
        return Ok(zero);
    }
    let Value::Object(overlay) = serde_json::from_slice::<Value>(body)? else {
        return serde_json::from_slice(body);
    };
    let mut base = serde_json::to_value(&zero)?;
    if let Value::Object(base) = &mut base {
        base.extend(overlay);
    }
    serde_json::from_value(base)
}

fn session_response(sess: &Session) -> SessionResponse {
    let (input_tokens, output_tokens) = sess.usage();
    SessionResponse {
        id: sess.id.clone(),
        title: sess.title_snapshot(),
        messages: sess.get_all_messages(),
        created_at: sess.created_at,
        tools_approved: sess.tools_approved,
        safety_policy: sess.safety_policy,
        input_tokens,
        output_tokens,
        working_dir: sess.working_dir.clone(),
        permissions: sess.permissions.clone(),
        cost: None,
        unpriced: false,
    }
}

/// Go `forkSession` (server.go:331).
pub(crate) async fn fork_session(
    State(app): State<AppState>,
    method: Method,
    Path(id): Path<String>,
    body: Bytes,
) -> Response {
    collapse(
        async {
            let req: ForkSessionRequest = bind(&method, &body)?;
            match app
                .sm
                .fork_session(&Context::background(), &id, req.user_message_index)
                .await
            {
                Ok(forked) => Ok(ok_json(StatusCode::OK, session_response(&forked))),
                Err(e)
                    if is_session_error(&e, SessionError::ForkOutOfRange(0))
                        || is_session_error(&e, SessionError::ForkInSubSession(0)) =>
                {
                    Err(http_error(&method, StatusCode::BAD_REQUEST, &e.to_string()))
                }
                Err(e) => Err(http_error(
                    &method,
                    StatusCode::INTERNAL_SERVER_ERROR,
                    &format!("failed to fork session: {e}"),
                )),
            }
        }
        .await,
    )
}

#[derive(Debug, Deserialize)]
pub(crate) struct WaitQuery {
    wait: Option<String>,
}

/// Go `getSessionStatus` (server.go:387): `?wait=<duration>` blocks until
/// the runtime is attached.
pub(crate) async fn get_session_status(
    State(app): State<AppState>,
    method: Method,
    Path(id): Path<String>,
    Query(q): Query<WaitQuery>,
) -> Response {
    collapse(
        async {
            let ctx = Context::background();
            if let Some(v) = q.wait.as_deref().filter(|v| !v.is_empty()) {
                let d = parse_timeout(&method, "wait", v)?;
                if !app.sm.wait_session_attached(&ctx, &id, d).await {
                    return Err(http_error(
                        &method,
                        StatusCode::SERVICE_UNAVAILABLE,
                        "session not ready within timeout",
                    ));
                }
            }
            match app.sm.get_session_status(&ctx, &id).await {
                Ok(status) => Ok(ok_json(StatusCode::OK, status)),
                Err(e) => Err(http_error(
                    &method,
                    StatusCode::NOT_FOUND,
                    &format!("session not found: {e}"),
                )),
            }
        }
        .await,
    )
}

/// Go `getSessionSnapshot` (server.go:415): an unknown session is a 404
/// carrying `unknown_session`.
pub(crate) async fn get_session_snapshot(
    State(app): State<AppState>,
    Path(id): Path<String>,
) -> Response {
    match app
        .sm
        .get_session_snapshot(&Context::background(), &id)
        .await
    {
        Ok(snapshot) => ok_json(StatusCode::OK, snapshot),
        Err(e) => ok_json(
            StatusCode::NOT_FOUND,
            ErrorResponse {
                code: ERR_CODE_UNKNOWN_SESSION.into(),
                message: format!("session not found: {e}"),
            },
        ),
    }
}

// ---------------------------------------------------------------------------
// Session control.
// ---------------------------------------------------------------------------

/// Go `resumeSession` (server.go:426).
pub(crate) async fn resume_session(
    State(app): State<AppState>,
    method: Method,
    Path(id): Path<String>,
    body: Bytes,
) -> Response {
    collapse(
        async {
            let req: ResumeSessionRequest = bind(&method, &body)?;
            app.sm
                .resume_session(
                    &Context::background(),
                    &id,
                    &req.confirmation,
                    &req.reason,
                    &req.tool_name,
                )
                .await
                .map_err(|e| {
                    http_error(
                        &method,
                        StatusCode::INTERNAL_SERVER_ERROR,
                        &format!("failed to resume session: {e}"),
                    )
                })?;
            Ok(ok_json(
                StatusCode::OK,
                json!({"message": "session resumed"}),
            ))
        }
        .await,
    )
}

/// Go `toggleSessionYolo` (server.go:439).
pub(crate) async fn toggle_session_yolo(
    State(app): State<AppState>,
    method: Method,
    Path(id): Path<String>,
) -> Response {
    match app
        .sm
        .toggle_tool_approval(&Context::background(), &id)
        .await
    {
        Ok(()) => ok_json(StatusCode::OK, Value::Null),
        Err(e) => http_error(
            &method,
            StatusCode::INTERNAL_SERVER_ERROR,
            &format!("failed to toggle session tool approval mode: {e}"),
        ),
    }
}

/// Go `api.UpdateSessionSafetyPolicyRequest` with the raw wire string: Go's
/// `SafetyPolicy` is a string type validated by the manager.
#[derive(Debug, Default, Deserialize)]
struct RawSafetyPolicyRequest {
    #[serde(default)]
    safety_policy: String,
}

/// Go `updateSessionSafetyPolicy` (server.go:446).
pub(crate) async fn update_session_safety_policy(
    State(app): State<AppState>,
    method: Method,
    Path(id): Path<String>,
    body: Bytes,
) -> Response {
    collapse(
        async {
            let req: RawSafetyPolicyRequest = bind(&method, &body)?;
            app.sm
                .set_session_safety_policy(&Context::background(), &id, &req.safety_policy)
                .await
                .map_err(|e| http_error(&method, StatusCode::BAD_REQUEST, &e.to_string()))?;
            Ok(ok_json(
                StatusCode::OK,
                json!({"message": "session safety policy updated"}),
            ))
        }
        .await,
    )
}

/// Go `updateSessionPermissions` (server.go:466).
pub(crate) async fn update_session_permissions(
    State(app): State<AppState>,
    method: Method,
    Path(id): Path<String>,
    body: Bytes,
) -> Response {
    collapse(
        async {
            let req: UpdateSessionPermissionsRequest = bind(&method, &body)?;
            app.sm
                .update_session_permissions(&Context::background(), &id, req.permissions)
                .await
                .map_err(|e| {
                    http_error(
                        &method,
                        StatusCode::INTERNAL_SERVER_ERROR,
                        &format!("failed to update session permissions: {e}"),
                    )
                })?;
            Ok(ok_json(
                StatusCode::OK,
                json!({"message": "session permissions updated"}),
            ))
        }
        .await,
    )
}

/// Go `updateSessionTitle` (server.go:480): a blank title is a 400.
pub(crate) async fn update_session_title(
    State(app): State<AppState>,
    method: Method,
    Path(id): Path<String>,
    body: Bytes,
) -> Response {
    collapse(
        async {
            let req: UpdateSessionTitleRequest = bind(&method, &body)?;
            if req.title.trim().is_empty() {
                return Err(http_error(
                    &method,
                    StatusCode::BAD_REQUEST,
                    "title must not be blank",
                ));
            }
            let state = app
                .sm
                .update_session_title_with_state(&Context::background(), &id, &req.title)
                .await
                .map_err(|e| {
                    http_error(
                        &method,
                        StatusCode::INTERNAL_SERVER_ERROR,
                        &format!("failed to update session title: {e}"),
                    )
                })?;
            Ok(ok_json(
                StatusCode::OK,
                UpdateSessionTitleResponse {
                    id,
                    title: state.title,
                    title_version: state.version,
                    title_source: api_title_source(state.source),
                },
            ))
        }
        .await,
    )
}

/// Go `updateSessionTokens` (server.go:925).
pub(crate) async fn update_session_tokens(
    State(app): State<AppState>,
    method: Method,
    Path(id): Path<String>,
    body: Bytes,
) -> Response {
    collapse(
        async {
            let req: UpdateSessionTokensRequest = bind(&method, &body)?;
            app.sm
                .update_session_tokens(
                    &Context::background(),
                    &id,
                    req.input_tokens,
                    req.output_tokens,
                    req.cost,
                )
                .await
                .map_err(|e| {
                    http_error(
                        &method,
                        StatusCode::INTERNAL_SERVER_ERROR,
                        &format!("failed to update tokens: {e}"),
                    )
                })?;
            Ok(ok_json(StatusCode::OK, json!({"status": "updated"})))
        }
        .await,
    )
}

/// Go `setSessionStarred` (server.go:939).
pub(crate) async fn set_session_starred(
    State(app): State<AppState>,
    method: Method,
    Path(id): Path<String>,
    body: Bytes,
) -> Response {
    collapse(
        async {
            let req: SetSessionStarredRequest = bind(&method, &body)?;
            app.sm
                .set_session_starred(&Context::background(), &id, req.starred)
                .await
                .map_err(|e| {
                    http_error(
                        &method,
                        StatusCode::INTERNAL_SERVER_ERROR,
                        &format!("failed to set starred: {e}"),
                    )
                })?;
            Ok(ok_json(StatusCode::OK, json!({"status": "updated"})))
        }
        .await,
    )
}

/// Go `elicitation` (server.go:589).
pub(crate) async fn elicitation(
    State(app): State<AppState>,
    method: Method,
    Path(id): Path<String>,
    body: Bytes,
) -> Response {
    collapse(
        async {
            let req: ResumeElicitationRequest = bind(&method, &body)?;
            app.sm
                .resume_elicitation(
                    &Context::background(),
                    &id,
                    &req.action,
                    req.content.unwrap_or_default(),
                    &req.elicitation_id,
                )
                .await
                .map_err(|e| {
                    http_error(
                        &method,
                        StatusCode::INTERNAL_SERVER_ERROR,
                        &format!("failed to resume elicitation: {e}"),
                    )
                })?;
            Ok(ok_json(StatusCode::OK, Value::Null))
        }
        .await,
    )
}

fn is_message(err: &Error, text: &str) -> bool {
    err.to_string().contains(text)
}

fn retry_after(mut resp: Response) -> Response {
    resp.headers_mut()
        .insert(header::RETRY_AFTER, HeaderValue::from_static("1"));
    resp
}

/// Go `steerSession` (server.go:674).
pub(crate) async fn steer_session(
    State(app): State<AppState>,
    method: Method,
    Path(id): Path<String>,
    body: Bytes,
) -> Response {
    collapse(
        async {
            let req: SteerSessionRequest = bind(&method, &body)?;
            if req.messages.is_empty() {
                return Err(http_error(
                    &method,
                    StatusCode::BAD_REQUEST,
                    "at least one message is required",
                ));
            }
            if let Err(e) = app
                .sm
                .steer_session(&Context::background(), &id, &req.messages)
            {
                if is_message(&e, ERR_STEER_QUEUE_FULL) {
                    return Err(retry_after(http_error(
                        &method,
                        StatusCode::TOO_MANY_REQUESTS,
                        "steer queue full",
                    )));
                }
                return Err(http_error(
                    &method,
                    StatusCode::CONFLICT,
                    &format!("failed to steer session: {e}"),
                ));
            }
            Ok(ok_json(StatusCode::ACCEPTED, json!({"status": "queued"})))
        }
        .await,
    )
}

/// Go `followUpSession` (server.go:806): the optional `Idempotency-Key`
/// header makes the call safe to retry.
pub(crate) async fn follow_up_session(
    State(app): State<AppState>,
    method: Method,
    Path(id): Path<String>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    collapse(
        async {
            let req: SteerSessionRequest = bind(&method, &body)?;
            if req.messages.is_empty() {
                return Err(http_error(
                    &method,
                    StatusCode::BAD_REQUEST,
                    "at least one message is required",
                ));
            }
            let key = headers
                .get("Idempotency-Key")
                .and_then(|v| v.to_str().ok())
                .unwrap_or_default();
            let (streaming, duplicate) = match app
                .sm
                .follow_up_session(&Context::background(), &id, &req.messages, key)
                .await
            {
                Ok(r) => r,
                Err(e) if is_message(&e, ERR_FOLLOW_UP_QUEUE_FULL) => {
                    return Err(retry_after(http_error(
                        &method,
                        StatusCode::TOO_MANY_REQUESTS,
                        "follow-up queue full",
                    )));
                }
                Err(e) => {
                    return Err(http_error(
                        &method,
                        StatusCode::CONFLICT,
                        &format!("failed to enqueue follow-up: {e}"),
                    ))
                }
            };
            let status = if duplicate {
                "duplicate"
            } else if !streaming {
                "queued_idle"
            } else {
                "queued_streaming"
            };
            Ok(ok_json(
                StatusCode::ACCEPTED,
                FollowUpResponse {
                    status: status.into(),
                    duplicate,
                },
            ))
        }
        .await,
    )
}

// ---------------------------------------------------------------------------
// Message edits.
// ---------------------------------------------------------------------------

/// Go `addMessage` (server.go:841).
pub(crate) async fn add_message(
    State(app): State<AppState>,
    method: Method,
    Path(id): Path<String>,
    body: Bytes,
) -> Response {
    collapse(
        async {
            let req: AddMessageRequest = bind(&method, &body)?;
            let Some(msg) = req.message else {
                return Err(http_error(
                    &method,
                    StatusCode::BAD_REQUEST,
                    "message is required",
                ));
            };
            if let Err(e) = app.sm.add_message(&Context::background(), &id, &msg).await {
                if is_session_error(&e, SessionError::SessionBusy) {
                    return Err(http_error(&method, StatusCode::CONFLICT, &e.to_string()));
                }
                return Err(http_error(
                    &method,
                    StatusCode::INTERNAL_SERVER_ERROR,
                    &format!("failed to add message: {e}"),
                ));
            }
            Ok(ok_json(StatusCode::CREATED, json!({"status": "added"})))
        }
        .await,
    )
}

/// Go `updateMessage` (server.go:862).
pub(crate) async fn update_message(
    State(app): State<AppState>,
    method: Method,
    Path((id, msg_id)): Path<(String, String)>,
    body: Bytes,
) -> Response {
    collapse(
        async {
            let req: AddMessageRequest = bind(&method, &body)?;
            let Some(msg) = req.message else {
                return Err(http_error(
                    &method,
                    StatusCode::BAD_REQUEST,
                    "message is required",
                ));
            };
            if let Err(e) = app
                .sm
                .update_message(&Context::background(), &id, &msg_id, &msg)
                .await
            {
                if is_session_error(&e, SessionError::SessionBusy) {
                    return Err(http_error(&method, StatusCode::CONFLICT, &e.to_string()));
                }
                return Err(http_error(
                    &method,
                    StatusCode::INTERNAL_SERVER_ERROR,
                    &format!("failed to update message: {e}"),
                ));
            }
            Ok(ok_json(StatusCode::OK, json!({"status": "updated"})))
        }
        .await,
    )
}

/// Go `validateSummaryAttribution` (server.go:905): bounds the model name,
/// rejects control characters and negative token counts, and normalizes
/// an all-zero usage to nil.
pub(crate) fn validate_summary_attribution(
    req: &mut AddSummaryRequest,
) -> std::result::Result<(), String> {
    if req.model.len() > MAX_SUMMARY_MODEL_NAME_LEN {
        return Err(format!(
            "model name exceeds {MAX_SUMMARY_MODEL_NAME_LEN} characters"
        ));
    }
    if req.model.chars().any(char::is_control) {
        return Err("model name must not contain control characters".into());
    }
    if let Some(u) = &req.usage {
        if u.input_tokens < 0
            || u.output_tokens < 0
            || u.cached_input_tokens < 0
            || u.cache_write_tokens < 0
            || u.reasoning_tokens < 0
        {
            return Err("usage token counts must not be negative".into());
        }
        if *u == ruagent_core::chat::Usage::default() {
            req.usage = None;
        }
    }
    Ok(())
}

/// Go `addSummary` (server.go:883).
pub(crate) async fn add_summary(
    State(app): State<AppState>,
    method: Method,
    Path(id): Path<String>,
    body: Bytes,
) -> Response {
    collapse(
        async {
            let mut req: AddSummaryRequest = bind(&method, &body)?;
            if req.summary.is_empty() {
                return Err(http_error(
                    &method,
                    StatusCode::BAD_REQUEST,
                    "summary is required",
                ));
            }
            validate_summary_attribution(&mut req)
                .map_err(|e| http_error(&method, StatusCode::BAD_REQUEST, &e))?;
            // Older clients send first_kept_entry under the legacy "tokens" name.
            let first_kept = if req.first_kept_entry != 0 {
                req.first_kept_entry
            } else {
                req.tokens
            };
            let item = Item {
                summary: req.summary,
                first_kept_entry: first_kept.max(0) as usize,
                cost: req.cost,
                model: req.model,
                usage: req.usage,
                ..Item::default()
            };
            app.sm
                .add_summary(&Context::background(), &id, item)
                .await
                .map_err(|e| {
                    http_error(
                        &method,
                        StatusCode::INTERNAL_SERVER_ERROR,
                        &format!("failed to add summary: {e}"),
                    )
                })?;
            Ok(ok_json(StatusCode::CREATED, json!({"status": "added"})))
        }
        .await,
    )
}

// ---------------------------------------------------------------------------
// Streams.
// ---------------------------------------------------------------------------

/// Go `runAgent` (server.go:531) for both `/agent/:agent` and
/// `/agent/:agent/:agent_name`.
pub(crate) async fn run_agent(
    State(app): State<AppState>,
    method: Method,
    Path(params): Path<Vec<(String, String)>>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let param = |name: &str| {
        params
            .iter()
            .find(|(k, _)| k == name)
            .map(|(_, v)| v.clone())
            .unwrap_or_default()
    };
    let (session_id, agent_filename, current_agent) =
        (param("id"), param("agent"), param("agent_name"));

    // Go decodes with json.NewDecoder: an empty body is an EOF error.
    let req: RunAgentRequest = match serde_json::from_slice(&body) {
        Ok(r) => r,
        Err(e) => {
            return http_error(
                &method,
                StatusCode::BAD_REQUEST,
                &format!("invalid request body: {e}"),
            )
        }
    };
    let apps =
        app.sm.mcp_apps && headers.get("X-MCP-Apps").and_then(|v| v.to_str().ok()) == Some("1");

    let (ctx, guard) = request_context();
    let mut run_events = match app
        .sm
        .run_session_with_apps(
            &ctx,
            &session_id,
            &agent_filename,
            &current_agent,
            req.messages,
            &req.model,
            apps,
        )
        .await
    {
        Ok(rx) => rx,
        Err(e) if is_session_error(&e, SessionError::SessionBusy) => {
            return http_error(&method, StatusCode::CONFLICT, &e.to_string())
        }
        Err(e) if is_session_error(&e, SessionError::ModelSwitchingNotSupported) => {
            return http_error(&method, StatusCode::UNPROCESSABLE_ENTITY, &e.to_string())
        }
        Err(e) => return agent_source_http_error(&method, "failed to run session", &e),
    };

    // Go: eventmerge.Coalesce(ctx, runEvents, window), then streamEvents.
    let (raw_tx, raw_rx) = mpsc::unbounded_channel();
    let pump_ctx = ctx.clone();
    tokio::spawn(async move {
        loop {
            tokio::select! {
                _ = pump_ctx.cancelled() => return,
                ev = run_events.recv() => match ev {
                    Some(ev) => if raw_tx.send(ev).is_err() { return },
                    None => return,
                },
            }
        }
    });
    let merged = app
        .sm
        .event_merger
        .coalesce(ctx.clone(), raw_rx, app.sm.stream_coalesce_window);
    let (tx, rx) = mpsc::unbounded_channel::<Bytes>();
    tokio::spawn(async move {
        let mut merged = merged;
        loop {
            tokio::select! {
                _ = ctx.cancelled() => return,
                ev = merged.recv() => {
                    let Some(ev) = ev else { return };
                    let Ok(data) = serde_json::to_string(&ev) else {
                        tracing::error!("failed to marshal event");
                        return;
                    };
                    if tx.send(Bytes::from(format!("data: {data}\n\n"))).is_err() {
                        return;
                    }
                }
            }
        }
    });
    sse_body(rx, guard)
}

#[derive(Debug, Deserialize)]
pub(crate) struct SinceQuery {
    since: Option<String>,
}

/// Go `parseSinceParam` (server.go:787): `?since=` wins over the
/// `Last-Event-ID` header; unparseable values mean "no resume point".
pub(crate) fn parse_since_param(since: Option<&str>, headers: &HeaderMap) -> Option<u64> {
    let raw = match since.filter(|s| !s.is_empty()) {
        Some(s) => s.to_string(),
        None => headers
            .get("Last-Event-ID")
            .and_then(|v| v.to_str().ok())
            .unwrap_or_default()
            .to_string(),
    };
    if raw.is_empty() {
        return None;
    }
    raw.parse().ok()
}

/// Go `sessionEvents` (server.go:731): sequenced SSE with replay, a
/// terminal `session_exited` and `: ping` heartbeats.
pub(crate) async fn session_events(
    State(app): State<AppState>,
    method: Method,
    Path(id): Path<String>,
    Query(q): Query<SinceQuery>,
    headers: HeaderMap,
) -> Response {
    if !app.sm.has_event_source(&id) {
        return http_error(
            &method,
            StatusCode::NOT_FOUND,
            "no event source for session",
        );
    }
    let since = parse_since_param(q.since.as_deref(), &headers);
    let (ctx, guard) = request_context();
    let (tx, rx) = mpsc::unbounded_channel::<Bytes>();

    // One channel serializes event and heartbeat frames (Go: writeMu).
    let hb_tx = tx.clone();
    let hb_ctx = ctx.clone();
    let interval = app.heartbeat_interval;
    let heartbeat_stop = CancellationToken::new();
    let hb_stop = heartbeat_stop.clone();
    tokio::spawn(async move {
        let mut ticker = tokio::time::interval(interval);
        ticker.tick().await;
        loop {
            tokio::select! {
                _ = hb_ctx.cancelled() => return,
                _ = hb_stop.cancelled() => return,
                _ = ticker.tick() => {
                    if hb_tx.send(Bytes::from_static(b": ping\n\n")).is_err() {
                        return;
                    }
                }
            }
        }
    });

    let sm = Arc::clone(&app.sm);
    tokio::spawn(async move {
        sm.stream_events(&ctx, &id, since, |se: SeqEvent<_>| {
            let Ok(data) = serde_json::to_string(&se.event) else {
                return;
            };
            // seq 0 marks a per-connection control event (gap): no id.
            let frame = if se.seq > 0 {
                format!("id: {}\ndata: {data}\n\n", se.seq)
            } else {
                format!("data: {data}\n\n")
            };
            let _ = tx.send(Bytes::from(frame));
        })
        .await;
        // The stream ended: stop the heartbeat so the body closes.
        heartbeat_stop.cancel();
    });
    sse_body(rx, guard)
}

// ---------------------------------------------------------------------------
// Batch / queue / recovery.
// ---------------------------------------------------------------------------

/// Go `batchDeleteSessions` (server.go:978).
pub(crate) async fn batch_delete_sessions(
    State(app): State<AppState>,
    method: Method,
    body: Bytes,
) -> Response {
    collapse(
        async {
            let req: BatchDeleteSessionsRequest = bind(&method, &body)?;
            if req.session_ids.is_empty() {
                return Err(http_error(
                    &method,
                    StatusCode::BAD_REQUEST,
                    "session_ids cannot be empty",
                ));
            }
            let (deleted, failed) = app
                .sm
                .batch_delete_sessions(&Context::background(), &req.session_ids)
                .await;
            Ok(ok_json(
                StatusCode::OK,
                BatchDeleteSessionsResponse {
                    deleted_count: deleted as i64,
                    failed_count: failed.len() as i64,
                    failed_ids: failed,
                },
            ))
        }
        .await,
    )
}

/// Go `batchExportSessions` (server.go:996).
pub(crate) async fn batch_export_sessions(
    State(app): State<AppState>,
    method: Method,
    body: Bytes,
) -> Response {
    collapse(
        async {
            let req: BatchExportSessionsRequest = bind(&method, &body)?;
            if req.session_ids.is_empty() {
                return Err(http_error(
                    &method,
                    StatusCode::BAD_REQUEST,
                    "session_ids cannot be empty",
                ));
            }
            let export = app
                .sm
                .batch_export_sessions(&Context::background(), &req.session_ids)
                .await
                .map_err(|e| {
                    http_error(
                        &method,
                        StatusCode::INTERNAL_SERVER_ERROR,
                        &format!("failed to export sessions: {e}"),
                    )
                })?;
            Ok(ok_json(StatusCode::OK, export))
        }
        .await,
    )
}

/// Go `getSessionRecoveryData` (server.go:1063).
pub(crate) async fn get_session_recovery_data(
    State(app): State<AppState>,
    method: Method,
    Path(id): Path<String>,
) -> Response {
    match app
        .sm
        .export_session_for_recovery(&Context::background(), &id)
        .await
    {
        Ok(data) => ok_json(StatusCode::OK, data),
        Err(e) => http_error(
            &method,
            StatusCode::INTERNAL_SERVER_ERROR,
            &format!("failed to export session: {e}"),
        ),
    }
}

/// Go `getSessionQueueStatus` (server.go:1073).
pub(crate) async fn get_session_queue_status(
    State(app): State<AppState>,
    method: Method,
    Path(id): Path<String>,
) -> Response {
    match app.sm.session_queue_status(&id) {
        None => http_error(
            &method,
            StatusCode::NOT_FOUND,
            "session not found or not running",
        ),
        Some(qs) => ok_json(
            StatusCode::OK,
            QueueDepthResponse {
                steer: QueueDepth {
                    depth: qs.steer_depth,
                    capacity: qs.steer_capacity,
                },
                followup: QueueDepth {
                    depth: qs.followup_depth,
                    capacity: qs.followup_capacity,
                },
            },
        ),
    }
}

/// Go `mcpOAuthCallback` (server.go:618): parameter validation is ported;
/// the pending-OAuth registry (`mcp.DeliverPendingOAuthCallback`) is not,
/// so every well-formed callback answers as an unknown state (404).
pub(crate) async fn mcp_oauth_callback(
    method: Method,
    Query(q): Query<std::collections::HashMap<String, String>>,
) -> Response {
    let get = |k: &str| q.get(k).map(String::as_str).unwrap_or_default();
    if get("state").is_empty() {
        return http_error(
            &method,
            StatusCode::BAD_REQUEST,
            "missing state query parameter",
        );
    }
    if get("code").is_empty() && get("error").is_empty() {
        return http_error(
            &method,
            StatusCode::BAD_REQUEST,
            "missing both code and error query parameters",
        );
    }
    http_error(
        &method,
        StatusCode::NOT_FOUND,
        "no pending OAuth flow for the given state",
    )
}

// ---------------------------------------------------------------------------
// Agents and the model picker.
// ---------------------------------------------------------------------------

/// Go `getAgents` (server.go:208): a failing source is logged and skipped
/// so it cannot hide healthy agents; the listing is sorted by name.
pub(crate) async fn get_agents(State(app): State<AppState>) -> Response {
    let ctx = Context::background();
    let mut agents = Vec::new();
    for key in app.sm.sources.keys() {
        match app.sm.load_agent_config(&ctx, key).await {
            Err(e) => {
                tracing::error!(key = %key, error = %e, "Failed to load config from API source")
            }
            Ok(cfg) => match agents_api_entry(key, &cfg) {
                Some(agent) => agents.push(agent),
                None => tracing::warn!(key = %key, "No agents found in config from API source"),
            },
        }
    }
    agents.sort_by(|a, b| a.name.cmp(&b.name));
    ok_json(StatusCode::OK, agents)
}

/// Go `getAgentConfig` (server.go:260).
pub(crate) async fn get_agent_config(
    State(app): State<AppState>,
    method: Method,
    Path(id): Path<String>,
) -> Response {
    match app.sm.load_agent_config(&Context::background(), &id).await {
        Ok(cfg) => ok_json(StatusCode::OK, cfg),
        Err(e) => agent_source_http_error(&method, "failed to load agent source", &e),
    }
}

/// Go `getAgentToolCount` (server.go:458).
pub(crate) async fn get_agent_tool_count(
    State(app): State<AppState>,
    method: Method,
    Path((id, agent_name)): Path<(String, String)>,
) -> Response {
    match app
        .sm
        .get_agent_tool_count(&Context::background(), &id, &agent_name)
        .await
    {
        Ok(count) => ok_json(StatusCode::OK, json!({"available_tools": count})),
        Err(e) => agent_source_http_error(&method, "failed to get agent tool count", &e),
    }
}

/// Go `getSessionModels` (server.go:956): 404 without an active runtime,
/// 422 when the runtime cannot switch models.
pub(crate) async fn get_session_models(
    State(app): State<AppState>,
    method: Method,
    Path(id): Path<String>,
) -> Response {
    match app
        .sm
        .available_session_models(&Context::background(), &id)
        .await
    {
        Ok((agent, current_model_ref, models)) => ok_json(
            StatusCode::OK,
            ruagent_runtime::runtime::modelcatalog::SessionModelsResponse {
                agent,
                current_model_ref,
                models,
            },
        ),
        Err(e) if is_session_error(&e, SessionError::ModelSwitchingNotSupported) => {
            http_error(&method, StatusCode::UNPROCESSABLE_ENTITY, &e.to_string())
        }
        Err(e) if is_session_error(&e, SessionError::SessionNotRunning) => {
            http_error(&method, StatusCode::NOT_FOUND, &e.to_string())
        }
        Err(e) => http_error(&method, StatusCode::INTERNAL_SERVER_ERROR, &e.to_string()),
    }
}

// ---------------------------------------------------------------------------
// MCP apps (mcp_apps.go).
// ---------------------------------------------------------------------------

fn app_http_error(method: &Method, err: &Error) -> Response {
    let (status, msg) = crate::mcp_apps::app_error(err);
    http_error(method, status, &msg)
}

/// Go `readMCPApp` (mcp_apps.go:44).
pub(crate) async fn read_mcp_app(
    State(app): State<AppState>,
    method: Method,
    Path((id, app_id)): Path<(String, String)>,
) -> Response {
    let rs = match app.sm.app_runtime(&id) {
        Ok(rs) => rs,
        Err(e) => return app_http_error(&method, &e),
    };
    let sess = {
        let _model_switch = rs.model_switch.lock().await;
        rs.session_handle()
    };
    let result = rs
        .runtime
        .read_mcp_app(&Context::background(), sess.as_ref(), &app_id)
        .await;
    if !app.sm.runtime_active(&id, &rs) {
        return app_http_error(&method, &crate::mcp_apps::mcp_app_unavailable());
    }
    match result {
        Err(e) => app_http_error(&method, &e),
        Ok(result) => {
            let mut resp = ok_json(StatusCode::OK, result);
            let h = resp.headers_mut();
            h.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
            h.insert(
                "X-Content-Type-Options",
                HeaderValue::from_static("nosniff"),
            );
            resp
        }
    }
}

#[derive(Debug, Default, Deserialize)]
struct McpAppToolCall {
    #[serde(default)]
    name: String,
    #[serde(default)]
    arguments: Option<serde_json::Map<String, Value>>,
}

/// Go `callMCPAppTool` (mcp_apps.go:63): runs the tool under the session's
/// streaming guard (an app call is a turn) and streams its events as SSE.
pub(crate) async fn call_mcp_app_tool(
    State(app): State<AppState>,
    method: Method,
    Path((id, app_id)): Path<(String, String)>,
    body: Bytes,
) -> Response {
    let req = match serde_json::from_slice::<McpAppToolCall>(&body) {
        Ok(r) if !r.name.trim().is_empty() => r,
        _ => {
            return http_error(
                &method,
                StatusCode::BAD_REQUEST,
                "expected a tool name and optional arguments object",
            )
        }
    };
    let rs = match app.sm.app_runtime(&id) {
        Ok(rs) => rs,
        Err(e) => return app_http_error(&method, &e),
    };
    if !rs.streaming.try_lock() {
        return app_http_error(&method, &Error::Other(SessionError::SessionBusy.into()));
    }
    let (ctx, guard) = request_context();
    let sess = {
        let _model_switch = rs.model_switch.lock().await;
        if !app.sm.runtime_active(&id, &rs) {
            drop(_model_switch);
            app.sm.unlock_stream(&id, &rs).await;
            return app_http_error(&method, &crate::mcp_apps::mcp_app_unavailable());
        }
        rs.set_cancel(ctx.cancel.clone());
        rs.session_handle()
    };
    let mut stream = match rs
        .runtime
        .call_mcp_app_tool(
            &ctx,
            sess.as_ref(),
            &app_id,
            &req.name,
            req.arguments.unwrap_or_default(),
        )
        .await
    {
        Ok(s) => s,
        Err(e) => {
            app.sm.unlock_stream(&id, &rs).await;
            return app_http_error(&method, &e);
        }
    };
    let (tx, rx) = mpsc::unbounded_channel::<Bytes>();
    let sm = Arc::clone(&app.sm);
    tokio::spawn(async move {
        loop {
            tokio::select! {
                _ = ctx.cancelled() => break,
                ev = stream.recv() => {
                    let Some(ev) = ev else { break };
                    let Ok(data) = serde_json::to_string(&ev) else { break };
                    if tx.send(Bytes::from(format!("data: {data}\n\n"))).is_err() {
                        break;
                    }
                }
            }
        }
        // Go defers: cancel, drain the stream, then release the guard.
        ctx.cancel.cancel();
        while stream.recv().await.is_some() {}
        sm.unlock_stream(&id, &rs).await;
    });
    sse_body(rx, guard)
}
