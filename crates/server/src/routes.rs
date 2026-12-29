//! Port of docker-agent `pkg/server/server.go`: the `Server` struct,
//! `NewWithManager`'s middleware wiring (server.go:73-97) and
//! `registerRoutes` (server.go:99-150), plus the first three session
//! handlers — `getSessions` (server.go:281), `getSession` (server.go:361)
//! and `deleteSession` (server.go:502).
//!
//! Scope (docs/port/server.md): only the routes whose handlers are ported
//! are registered (`/api/ping` landed with the `Serve` slice — its tests
//! drive it over a real socket). Every other entry of `registerRoutes`
//! (agents, run, events, batch, OAuth, health/ready, and the MCP-app routes
//! that server.go:126-129 registers conditionally on `sm.mcpApps`) lands with
//! its handler's slice; the table below marks each line's status.
//!
//! Middleware not yet ported (docs/port/server.md §5): the redacted
//! request logger, `BodyLimit(32MiB)` (the OversizedBody tests need it) and
//! `upstream.Handler`. `sameOrigin` and `BearerTokenMiddleware` are the
//! ported `crate::security` middleware, wired here in Go's order.

use std::sync::Arc;
use std::time::Duration;

use anyhow::{anyhow, Result};
use axum::{
    extract::{Path, Query, State},
    http::StatusCode,
    middleware,
    response::{IntoResponse, Response},
    routing::get,
    Json, Router,
};
use ruagent_config::GoDuration;
use ruagent_core::Context;
use ruagent_support::httpsec::{loopback_host, validate_listener_auth, ListenerAddr};
use serde::Deserialize;
use serde_json::json;

use crate::api::{SessionResponse, SessionsResponse};
use crate::listen::Listener;
use crate::security::csrf::CrossOriginProtection;
use crate::security::{bearer_token, echo_http_error, require_json, same_origin};
use crate::session_manager::SessionManager;

/// Go `maxAPITimeout` (server.go:182): the cap on `?timeout=`.
pub(crate) const MAX_API_TIMEOUT: Duration = Duration::from_secs(5 * 60);

/// Handler state: the session manager (Go `s.sm`).
#[derive(Clone)]
pub(crate) struct AppState {
    pub(crate) sm: Arc<SessionManager>,
    /// Go `Server.heartbeatInterval` (default 15s).
    pub(crate) heartbeat_interval: Duration,
}

/// Go `defaultMaxRequestBytes` (server.go:34): 32 MiB.
pub const DEFAULT_MAX_REQUEST_BYTES: i64 = 32 << 20;

/// Go `Option` (server.go:47).
#[derive(Debug, Clone, Copy)]
pub enum ServerOption {
    /// Go `WithMaxRequestBytes`: zero or negative falls back to the default.
    MaxRequestBytes(i64),
}

/// Go `WithMaxRequestBytes`.
pub fn with_max_request_bytes(n: i64) -> ServerOption {
    ServerOption::MaxRequestBytes(n)
}

/// Go echo `middleware.BodyLimit`: a declared length over the cap is a 413
/// before the handler runs.
async fn body_limit(
    State(limit): State<u64>,
    req: axum::extract::Request,
    next: middleware::Next,
) -> Response {
    let declared = req
        .headers()
        .get(axum::http::header::CONTENT_LENGTH)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.parse::<u64>().ok());
    if declared.is_some_and(|n| n > limit) {
        return echo_http_error(
            req.method(),
            StatusCode::PAYLOAD_TOO_LARGE,
            "Request Entity Too Large",
        );
    }
    next.run(req).await
}

/// Go `defaultEventsHeartbeatInterval` (server.go:713).
pub(crate) const DEFAULT_EVENTS_HEARTBEAT_INTERVAL: Duration = Duration::from_secs(15);

/// Go `Server` (server.go:38-61): the HTTP surface around a
/// SessionManager.
pub struct Server {
    /// Go `s.e` (the echo app); `Router<()>` after `with_state`.
    router: Router,
    /// Go `s.sm`: kept for the run wiring (later slices).
    #[allow(dead_code)]
    sm: Arc<SessionManager>,
    /// Go `s.authToken`: read by [`Server::serve`]'s listener-auth wiring.
    auth_token: String,
    // Go `heartbeatInterval` (default 15s) feeds the SSE events handler
    // (server.go:713) — lands with that slice.
}

impl Server {
    /// Go `NewWithManager` (server.go:73): builds the app with the
    /// middleware chain, then registers the routes.
    ///
    /// Layer order: Go runs sameOrigin (Pre) FIRST and the bearer check
    /// LAST before routing; axum applies the LAST `.layer()` outermost, so
    /// the bearer layer is added before `same_origin` (the security tests
    /// pin CSRF-before-bearer: attacker origin + valid bearer → 403).
    pub fn new_with_manager(sm: Arc<SessionManager>, auth_token: String) -> Self {
        Self::new_with_options(sm, auth_token, &[])
    }

    /// Go `NewWithManager(sm, token, opts...)`.
    pub fn new_with_options(
        sm: Arc<SessionManager>,
        auth_token: String,
        opts: &[ServerOption],
    ) -> Self {
        let mut max_bytes = 0;
        for opt in opts {
            match opt {
                ServerOption::MaxRequestBytes(n) => max_bytes = *n,
            }
        }
        if max_bytes <= 0 {
            max_bytes = DEFAULT_MAX_REQUEST_BYTES;
        }
        Self::build_with(sm, auth_token, DEFAULT_EVENTS_HEARTBEAT_INTERVAL, max_bytes)
    }

    #[cfg(test)]
    pub(crate) fn build(
        sm: Arc<SessionManager>,
        auth_token: String,
        heartbeat_interval: Duration,
    ) -> Self {
        Self::build_with(
            sm,
            auth_token,
            heartbeat_interval,
            DEFAULT_MAX_REQUEST_BYTES,
        )
    }

    /// `NewWithManager` with an explicit heartbeat interval (Go tests set
    /// `srv.heartbeatInterval` directly).
    fn build_with(
        sm: Arc<SessionManager>,
        auth_token: String,
        heartbeat_interval: Duration,
        max_request_bytes: i64,
    ) -> Self {
        use axum::routing::{patch, post};
        use handlers as h;
        let json = || middleware::from_fn(require_json);
        // registerRoutes (server.go:99-150).
        let mut app = Router::new();
        // Go server.go:126: the MCP-app routes exist only when enabled.
        if sm.mcp_apps {
            app = app
                .route(
                    "/api/sessions/{id}/mcp-apps/{app_id}/resource",
                    get(h::read_mcp_app),
                )
                .route(
                    "/api/sessions/{id}/mcp-apps/{app_id}/tools/call",
                    post(h::call_mcp_app_tool).layer(json()),
                );
        }
        let app = app
            .route("/api/agents", get(h::get_agents))
            .route("/api/agents/{id}", get(h::get_agent_config))
            .route(
                "/api/agents/{id}/{agent_name}/tools/count",
                get(h::get_agent_tool_count),
            )
            .route("/api/sessions/{id}/models", get(h::get_session_models))
            .route("/health", get(h::health))
            .route("/ready", get(h::ready))
            .route(
                "/api/sessions",
                get(get_sessions).merge(post(h::create_session).layer(json())),
            )
            .route(
                "/api/sessions/{id}",
                get(get_session).delete(delete_session),
            )
            .route("/api/sessions/{id}/status", get(h::get_session_status))
            .route("/api/sessions/{id}/snapshot", get(h::get_session_snapshot))
            .route(
                "/api/sessions/{id}/resume",
                post(h::resume_session).layer(json()),
            )
            .route(
                "/api/sessions/{id}/tools/toggle",
                post(h::toggle_session_yolo),
            )
            .route(
                "/api/sessions/{id}/safety-policy",
                patch(h::update_session_safety_policy).layer(json()),
            )
            .route(
                "/api/sessions/{id}/permissions",
                patch(h::update_session_permissions).layer(json()),
            )
            .route(
                "/api/sessions/{id}/title",
                patch(h::update_session_title).layer(json()),
            )
            .route(
                "/api/sessions/{id}/tokens",
                patch(h::update_session_tokens).layer(json()),
            )
            .route(
                "/api/sessions/{id}/starred",
                patch(h::set_session_starred).layer(json()),
            )
            .route(
                "/api/sessions/{id}/fork",
                post(h::fork_session).layer(json()),
            )
            .route(
                "/api/sessions/{id}/agent/{agent}",
                post(h::run_agent).layer(json()),
            )
            .route(
                "/api/sessions/{id}/agent/{agent}/{agent_name}",
                post(h::run_agent).layer(json()),
            )
            .route(
                "/api/sessions/{id}/elicitation",
                post(h::elicitation).layer(json()),
            )
            .route(
                "/api/sessions/{id}/steer",
                post(h::steer_session).layer(json()),
            )
            .route(
                "/api/sessions/{id}/followup",
                post(h::follow_up_session).layer(json()),
            )
            .route("/api/sessions/{id}/events", get(h::session_events))
            .route(
                "/api/sessions/{id}/messages",
                post(h::add_message).layer(json()),
            )
            .route(
                "/api/sessions/{id}/messages/{msg_id}",
                patch(h::update_message).layer(json()),
            )
            .route(
                "/api/sessions/{id}/summaries",
                post(h::add_summary).layer(json()),
            )
            .route("/api/sessions/{id}/queue", get(h::get_session_queue_status))
            .route(
                "/api/sessions/{id}/recovery",
                get(h::get_session_recovery_data),
            )
            .route(
                "/api/sessions/batch/delete",
                post(h::batch_delete_sessions).layer(json()),
            )
            .route(
                "/api/sessions/batch/export",
                post(h::batch_export_sessions).layer(json()),
            )
            .route("/api/mcp-oauth/callback", post(h::mcp_oauth_callback))
            .route("/api/ping", get(ping))
            .route("/api/ready", get(h::sessions_ready))
            .with_state(AppState {
                sm: Arc::clone(&sm),
                heartbeat_interval,
            });

        // Go server.go:90-92: bearer middleware only when the token is
        // configured.
        let app = if !auth_token.is_empty() {
            app.layer(middleware::from_fn_with_state(
                auth_token.clone(),
                bearer_token,
            ))
        } else {
            app
        };
        // Go server.go:86: middleware.BodyLimit(maxBytes), between
        // sameOrigin and the bearer check. The declared-length check runs
        // in the middleware; DefaultBodyLimit caps streamed bodies at the
        // Bytes extractor (both answer 413).
        let limit = max_request_bytes as u64;
        let app = app
            .layer(middleware::from_fn_with_state(limit, body_limit))
            .layer(axum::extract::DefaultBodyLimit::max(limit as usize));
        // Go server.go:84: e.Pre(sameOrigin()) — outermost (runs first).
        let app = app.layer(middleware::from_fn_with_state(
            Arc::new(CrossOriginProtection::new()),
            same_origin,
        ));

        Self {
            router: app,
            sm,
            auth_token,
        }
    }

    /// The built router (Go's `s.e`, as consumed by `Serve` and tests).
    pub fn router(&self) -> Router {
        self.router.clone()
    }

    /// Go `Serve` (server.go:152-180): validate the listener, guard the
    /// router against DNS rebinding when appropriate, and serve until the
    /// context is cancelled.
    ///
    /// Deviations (docs/port/server.md §5): Go's `otelhttp` wrapper and
    /// `ReadHeaderTimeout` have no axum equivalents here; the serving context
    /// does not reach handlers (they take `Context::background()` — the
    /// `wire`/`routes` convention); Go closes the listener out-of-band on ctx
    /// cancel, the port stops accepting via axum's graceful shutdown on the
    /// same signal and drains in-flight connections first.
    pub async fn serve(&self, ctx: &Context, ln: Listener) -> Result<()> {
        // Go server.go:153: httpsec.ValidateListenerAuth(ln.Addr(), token).
        let addr = ln.listener_addr()?;
        check_listener_auth(&addr, &self.auth_token)?;

        let mut router = self.router();
        // Go server.go:161: the LoopbackHost wrapper guards only unauthenticated
        // TCP listeners — unix-socket clients may use synthetic hostnames.
        if matches!(addr, ListenerAddr::Tcp(_)) && self.auth_token.is_empty() {
            router = router.layer(loopback_host());
        }

        let shutdown = ctx.cancel.clone();
        let result = match ln {
            // Both arms yield the same io::Result; awaiting inside the match
            // keeps the axum serve types (TCP vs Unix) apart.
            Listener::Tcp(l) => {
                axum::serve(l, router)
                    .with_graceful_shutdown(async move { shutdown.cancelled().await })
                    .await
            }
            #[cfg(unix)]
            Listener::Unix(l) => {
                axum::serve(l, router)
                    .with_graceful_shutdown(async move { shutdown.cancelled().await })
                    .await
            }
        };
        // Go server.go:176: a Serve error while the context is live is logged
        // and returned; a cancelled context (the listener closed on shutdown)
        // is not an error.
        match result {
            Ok(()) => Ok(()),
            Err(_) if ctx.is_cancelled() => Ok(()),
            Err(e) => {
                tracing::error!(error = %e, "Failed to start server");
                Err(anyhow!(e))
            }
        }
    }
}

/// Go `Serve`'s first act (`httpsec.ValidateListenerAuth`, server.go:153),
/// split out so the non-local-listener rejection is testable without binding
/// a wildcard address (serve_tests.rs; 127.0.0.1-only test rule).
fn check_listener_auth(addr: &ListenerAddr, auth_token: &str) -> Result<()> {
    validate_listener_auth(addr, auth_token).map_err(|e| anyhow!(e))
}

/// Go `c.QueryParam("active")` (server.go:282).
#[derive(Debug, Deserialize)]
struct SessionsQuery {
    active: Option<String>,
}

/// Go `c.QueryParam("timeout")` / `c.QueryParam("wait")` (server.go:506,
/// 520).
#[derive(Debug, Deserialize)]
struct DeleteSessionQuery {
    timeout: Option<String>,
    wait: Option<String>,
}

/// Go `getSessions` (server.go:281): `?active=true` answers the lightweight
/// runtime-attached list; otherwise the store-backed list.
async fn get_sessions(
    State(app): State<AppState>,
    Query(query): Query<SessionsQuery>,
    req: axum::extract::Request,
) -> Response {
    let method = req.method().clone();
    if query.active.as_deref() == Some("true") {
        return Json(app.sm.get_active_sessions().await).into_response();
    }

    match app.sm.get_sessions(&Context::background()).await {
        Err(e) => echo_http_error(
            &method,
            StatusCode::INTERNAL_SERVER_ERROR,
            &format!("failed to get sessions: {e}"),
        ),
        Ok(sessions) => {
            let responses: Vec<SessionsResponse> = sessions
                .iter()
                .map(|sess| {
                    // Go reads the mutable scalars through one locked
                    // snapshot each (the in-memory store hands back live
                    // pointers); ruagent's store hands out owned clones, so
                    // the snapshot IS the value.
                    let (input_tokens, output_tokens) = sess.usage();
                    SessionsResponse {
                        id: sess.id.clone(),
                        title: sess.title_snapshot(),
                        created_at: sess.created_at.to_rfc3339(),
                        num_messages: sess.all_message_count() as i64,
                        input_tokens,
                        output_tokens,
                        working_dir: sess.working_dir.clone(),
                        // Go leaves Streaming zero in the store-backed list.
                        streaming: false,
                    }
                })
                .collect();
            Json(responses).into_response()
        }
    }
}

/// Go `getSession` (server.go:361): any store error is a 404 carrying the
/// Go `session not found: %v` text.
async fn get_session(
    State(app): State<AppState>,
    Path(id): Path<String>,
    req: axum::extract::Request,
) -> Response {
    let method = req.method().clone();
    match app.sm.get_session(&Context::background(), &id).await {
        Err(e) => echo_http_error(
            &method,
            StatusCode::NOT_FOUND,
            &format!("session not found: {e}"),
        ),
        Ok(sess) => {
            let (input_tokens, output_tokens) = sess.usage();
            Json(SessionResponse {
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
                // Go's api.SessionResponse carries no cost fields; the
                // Rust type's extras stay at their wire-invisible zeros.
                cost: None,
                unpriced: false,
            })
            .into_response()
        }
    }
}

/// Go `deleteSession` (server.go:502): deletes, then — with `?wait=true` —
/// blocks until the runtime's stream has fully exited or the timeout fires
/// (a still-stopping session answers 202).
async fn delete_session(
    State(app): State<AppState>,
    Path(id): Path<String>,
    Query(query): Query<DeleteSessionQuery>,
    req: axum::extract::Request,
) -> Response {
    let method = req.method().clone();

    // Go: timeout defaults to 10s; ?timeout parses a Go duration and caps
    // at maxAPITimeout (5m).
    let mut timeout = Duration::from_secs(10);
    if let Some(v) = query.timeout.as_deref().filter(|v| !v.is_empty()) {
        match GoDuration::parse(v) {
            Err(e) => {
                return echo_http_error(
                    &method,
                    StatusCode::BAD_REQUEST,
                    &format!("invalid timeout: {e}"),
                )
            }
            Ok(d) => timeout = d.to_std().min(MAX_API_TIMEOUT),
        }
    }

    if let Err(e) = app.sm.delete_session(&Context::background(), &id).await {
        return echo_http_error(
            &method,
            StatusCode::INTERNAL_SERVER_ERROR,
            &format!("failed to delete session: {e}"),
        );
    }

    // Go: ?wait=true blocks until the stream goroutine exited or the
    // timeout fires; a still-stopping session answers 202.
    if query.wait.as_deref() == Some("true")
        && app
            .sm
            .wait_stopped(&Context::background(), &id, timeout)
            .await
            .is_err()
    {
        return (
            StatusCode::ACCEPTED,
            Json(json!({ "message": "session deleted, stop still in progress" })),
        )
            .into_response();
    }

    (
        StatusCode::OK,
        Json(json!({ "message": "session deleted" })),
    )
        .into_response()
}

// Go's error bodies render through echo's DefaultHTTPErrorHandler as
// {"message": …} — [`echo_http_error`] reproduces that shape (and the
// HEAD-no-body rule); the success bodies above are plain `c.JSON`.

/// Go server.go:146-148: the inline liveness handler. Landed with the
/// `Serve` slice — its tests (serve_tests.rs) drive it over a real socket.
async fn ping() -> Response {
    Json(json!({ "status": "ok" })).into_response()
}

#[path = "routes_handlers.rs"]
mod handlers;

#[cfg(test)]
#[path = "agents_tests.rs"]
mod agents_tests;
#[cfg(test)]
#[path = "routes_api_tests.rs"]
mod routes_api_tests;
#[cfg(test)]
#[path = "routes_tests.rs"]
mod routes_tests;
#[cfg(test)]
#[path = "serve_tests.rs"]
mod serve_tests;
