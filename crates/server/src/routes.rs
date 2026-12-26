//! Port of docker-agent `pkg/server/server.go`: the `Server` struct,
//! `NewWithManager`'s middleware wiring (server.go:73-97) and
//! `registerRoutes` (server.go:99-150), plus the first three session
//! handlers — `getSessions` (server.go:281), `getSession` (server.go:361)
//! and `deleteSession` (server.go:502).
//!
//! Scope (docs/port/server.md): only the routes whose handlers are ported
//! are registered. Every other entry of `registerRoutes` (agents, run,
//! events, batch, OAuth, ping/health/ready, and the MCP-app routes that
//! server.go:126-129 registers conditionally on `sm.mcpApps`) lands with
//! its handler's slice; the table below marks each line's status.
//!
//! Middleware not yet ported (docs/port/server.md §5): the redacted
//! request logger, `BodyLimit(32MiB)` (the OversizedBody tests need it) and
//! `upstream.Handler`. `sameOrigin` and `BearerTokenMiddleware` are the
//! ported `crate::security` middleware, wired here in Go's order.

use std::sync::Arc;
use std::time::Duration;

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
use serde::Deserialize;
use serde_json::json;

use crate::api::{SessionResponse, SessionsResponse};
use crate::security::csrf::CrossOriginProtection;
use crate::security::{bearer_token, echo_http_error, same_origin};
use crate::session_manager::SessionManager;

/// Go `maxAPITimeout` (server.go:182): the cap on `?timeout=`.
const MAX_API_TIMEOUT: Duration = Duration::from_secs(5 * 60);

/// Handler state: the session manager (Go `s.sm`).
#[derive(Clone)]
struct AppState {
    sm: Arc<SessionManager>,
}

/// Go `Server` (server.go:38-61): the HTTP surface around a
/// SessionManager.
pub struct Server {
    /// Go `s.e` (the echo app); `Router<()>` after `with_state`.
    router: Router,
    /// Go `s.sm`: kept for `Serve`/run wiring (later slices).
    #[allow(dead_code)]
    sm: Arc<SessionManager>,
    /// Go `s.authToken`: kept for `Serve`'s listener-auth wiring (later
    /// slices).
    #[allow(dead_code)]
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
        // registerRoutes (server.go:99-150), ported lines only:
        //   GET  /api/sessions            → getSessions   (:109) ✅
        //   GET  /api/sessions/:id        → getSession     (:110) ✅
        //   DELETE /api/sessions/:id      → deleteSession  (:123) ✅
        //   (everything else: pending its handler's slice)
        let app = Router::new()
            .route("/api/sessions", get(get_sessions))
            .route("/api/sessions/{id}", get(get_session).delete(delete_session))
            .with_state(AppState {
                sm: Arc::clone(&sm),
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

    (StatusCode::OK, Json(json!({ "message": "session deleted" }))).into_response()
}

// Go's error bodies render through echo's DefaultHTTPErrorHandler as
// {"message": …} — [`echo_http_error`] reproduces that shape (and the
// HEAD-no-body rule); the success bodies above are plain `c.JSON`.

#[cfg(test)]
#[path = "routes_tests.rs"]
mod routes_tests;
