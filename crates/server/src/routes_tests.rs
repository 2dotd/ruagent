//! Ports of the session list/get handler tests of
//! `pkg/server/server_test.go`: `TestServer_ListActiveSessionsIsLightweightAndIncludesStreaming`
//! (:172), `TestServer_ListActiveSessionsEmptyIsArray` (:203),
//! `TestServer_ListSessions` (:216) and `TestServer_GetSessionsRace`
//! (:441, which also exercises `getSession`).
//!
//! Test-harness deviations (docs/port/server.md §5):
//! - Go's `startServer`/`httpGET` drive a real server over a unix socket
//!   (`Listen` + `Serve`); the Rust ports drive the built router through
//!   `tower::ServiceExt::oneshot` (the ledger's httptest→oneshot mapping).
//! - Go's `startServer`/`startServerWithStore` plumb an agents directory
//!   and a `mockStore` (GetSessions → nil, nil) through `server.New`; the
//!   Rust tests build the manager directly over an in-memory store — for
//!   `TestServer_ListSessions` an empty store is behaviorally identical to
//!   the mock's nil/nil answer (the assertion is the empty array).
//! - Go's httptest requests carry Host "example.com" (path-only target);
//!   the Rust requests carry "localhost:8080" like the security tests
//!   (sameOrigin accepts either — neither carries Origin/Sec-Fetch-Site).
//! - Go's writer goroutine (`wg.Go` + done channel) becomes a
//!   `tokio::spawn` + `CancellationToken`; the 25-iteration read loop and
//!   the per-snapshot `output == 2*input` invariant are unchanged.

use std::collections::HashMap;
use std::sync::{Arc, RwLock};
use std::time::Duration;

use async_trait::async_trait;
use axum::{
    body::Body,
    http::{Request, StatusCode},
    Router,
};
use ruagent_configload::config::{RuntimeConfig, Sources};
use ruagent_core::tools::Tool;
use ruagent_core::{Context, Result};
use ruagent_runtime::runtime::{
    CurrentAgentInfo, ElicitationAction, Event, EventSink, ResumeRequest, Runtime,
};
use ruagent_runtime::session::store::{InMemorySessionStore, Store};
use ruagent_runtime::session::{Message, Session, SharedSession};
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;
use tower::ServiceExt;

use crate::api::{SessionResponse, SessionsResponse};
use crate::routes::Server;
use crate::seams::ServerRuntime;
use crate::session_manager::{new_session_manager, SessionManager};

/// Go's `fakeRuntime` for attach tests: never runs, only registers. The
/// `Runtime` impl is the crate's standard stub set (same shape as
/// `CommandFakeRuntime`); the empty `ServerRuntime` impl adds no MCP-app
/// capability.
struct FakeRuntime;

#[async_trait]
impl Runtime for FakeRuntime {
    fn current_agent_info(&self, _ctx: &Context) -> CurrentAgentInfo {
        CurrentAgentInfo::default()
    }
    fn current_agent_name(&self, _ctx: &Context) -> String {
        "root".to_string()
    }
    fn set_current_agent(&self, _ctx: &Context, _agent_name: &str) -> Result<()> {
        Ok(())
    }
    async fn current_agent_tools(&self, _ctx: &Context) -> Result<Vec<Tool>> {
        Ok(Vec::new())
    }
    async fn restart_toolset(&self, _ctx: &Context, _name: &str) -> Result<()> {
        Ok(())
    }
    async fn emit_startup_info(&self, _ctx: &Context, _sess: &SharedSession, _events: &EventSink) {}
    fn emit_agent_info(&self, _ctx: &Context, _events: &EventSink) {}
    fn reset_startup_info(&self) {}
    fn run_stream(&self, _ctx: &Context, _sess: SharedSession) -> mpsc::UnboundedReceiver<Event> {
        let (_tx, rx) = mpsc::unbounded_channel();
        rx
    }
    async fn run(&self, _ctx: &Context, _sess: SharedSession) -> Result<Vec<Message>> {
        Ok(Vec::new())
    }
    fn resume(&self, _ctx: &Context, _req: ResumeRequest) {}
    fn resume_elicitation(
        &self,
        _ctx: &Context,
        _action: ElicitationAction,
        _content: serde_json::Map<String, serde_json::Value>,
        _elicitation_id: Option<&str>,
    ) -> Result<()> {
        Ok(())
    }
    fn session_store(&self) -> Arc<dyn Store> {
        Arc::new(InMemorySessionStore::new())
    }
    async fn summarize(
        &self,
        _ctx: &Context,
        _sess: &SharedSession,
        _additional_prompt: &str,
        _events: &EventSink,
    ) {
    }
    async fn update_session_title(
        &self,
        _ctx: &Context,
        _sess: &SharedSession,
        _title: &str,
    ) -> Result<()> {
        Ok(())
    }
    fn close(&self) -> Result<()> {
        Ok(())
    }
}

impl ServerRuntime for FakeRuntime {}

fn session_with_working_dir(working_dir: &str) -> Session {
    // Go `session.New(session.WithWorkingDir(…))`.
    let mut sess = Session::new();
    sess.working_dir = working_dir.to_string();
    sess
}

async fn test_manager(store: Arc<InMemorySessionStore>) -> Arc<SessionManager> {
    new_session_manager(
        &Context::background(),
        Sources::new(),
        store,
        Duration::from_secs(0),
        RuntimeConfig::default(),
        Vec::new(),
    )
    .await
}

fn router_for(sm: Arc<SessionManager>) -> Router {
    Server::new_with_manager(sm, String::new()).router()
}

fn request(method: &str, path: &str) -> Request<Body> {
    Request::builder()
        .method(method)
        .uri(format!("http://localhost:8080{path}"))
        .header(axum::http::header::HOST, "localhost:8080")
        .body(Body::empty())
        .expect("request builds")
}

/// Go `httpGET`/`httpDo`: send and require a <400 status (the helper
/// fails the test otherwise).
async fn send_ok(router: Router, req: Request<Body>) -> (StatusCode, String) {
    let res = router.oneshot(req).await.expect("router serves");
    let status = res.status();
    let bytes = axum::body::to_bytes(res.into_body(), 4 * 1024 * 1024)
        .await
        .expect("body reads");
    let body = String::from_utf8_lossy(&bytes).into_owned();
    assert!(status < StatusCode::BAD_REQUEST, "status {status}: {body}");
    (status, body)
}

fn decode<T: serde::de::DeserializeOwned>(body: &str) -> T {
    serde_json::from_str(body).unwrap_or_else(|e| panic!("body {body:?}: {e}"))
}

/// Go `TestServer_ListActiveSessionsIsLightweightAndIncludesStreaming`
/// (server_test.go:172): the active list answers one lightweight entry per
/// attached runtime (stored-but-unattached sessions excluded), and the
/// streaming probe reports the guard state.
#[tokio::test]
async fn list_active_sessions_is_lightweight_and_includes_streaming() {
    let store = Arc::new(InMemorySessionStore::new());
    let historical = session_with_working_dir("/historical");
    store
        .add_session(&historical)
        .await
        .expect("add historical");

    let idle_sess = session_with_working_dir("/work");
    let idle_id = idle_sess.id.clone();
    let idle_created = idle_sess.created_at.to_rfc3339();
    let running_sess = session_with_working_dir("/work");
    let running_id = running_sess.id.clone();
    let running_created = running_sess.created_at.to_rfc3339();

    let idle: SharedSession = Arc::new(RwLock::new(idle_sess));
    let running: SharedSession = Arc::new(RwLock::new(running_sess));

    let sm = test_manager(store).await;
    let ctx = Context::background();
    sm.attach_runtime(&ctx, &idle_id, Arc::new(FakeRuntime), Arc::clone(&idle))
        .await;
    // Go: runningGuard.Lock() held across the request.
    let running_guard = sm
        .attach_runtime(
            &ctx,
            &running_id,
            Arc::new(FakeRuntime),
            Arc::clone(&running),
        )
        .await;
    running_guard.lock().await;

    let router = router_for(sm);
    let (status, body) = send_ok(router, request("GET", "/api/sessions?active=true")).await;
    assert_eq!(status, StatusCode::OK);

    let sessions: Vec<SessionsResponse> = decode(&body);
    // Go: "stored sessions without an attached runtime are excluded".
    assert_eq!(sessions.len(), 2, "{body}");

    // Go `assert.ElementsMatch` — compare per id.
    let mut by_id: HashMap<String, SessionsResponse> =
        sessions.into_iter().map(|s| (s.id.clone(), s)).collect();
    let expected_idle = SessionsResponse {
        id: idle_id.clone(),
        created_at: idle_created,
        working_dir: "/work".to_string(),
        ..SessionsResponse::default()
    };
    assert_eq!(by_id.remove(&idle_id).as_ref(), Some(&expected_idle));
    let expected_running = SessionsResponse {
        id: running_id.clone(),
        created_at: running_created,
        working_dir: "/work".to_string(),
        streaming: true,
        ..SessionsResponse::default()
    };
    assert_eq!(by_id.remove(&running_id).as_ref(), Some(&expected_running));
    assert!(by_id.is_empty(), "historical session excluded");

    // Go `defer runningGuard.Unlock()`.
    running_guard.unlock().await;
}

/// Go `TestServer_ListActiveSessionsEmptyIsArray` (server_test.go:203).
#[tokio::test]
async fn list_active_sessions_empty_is_array() {
    let sm = test_manager(Arc::new(InMemorySessionStore::new())).await;
    let router = router_for(sm);
    let (status, body) = send_ok(router, request("GET", "/api/sessions?active=true")).await;
    assert_eq!(status, StatusCode::OK);
    // Go `assert.JSONEq(t, "[]", …)`.
    assert_eq!(body.trim(), "[]");
}

/// Go `TestServer_ListSessions` (server_test.go:216): the store-backed
/// list answers an empty array for a manager with no sessions.
#[tokio::test]
async fn list_sessions_empty_store() {
    let sm = test_manager(Arc::new(InMemorySessionStore::new())).await;
    let router = router_for(sm);
    let (status, body) = send_ok(router, request("GET", "/api/sessions")).await;
    assert_eq!(status, StatusCode::OK);
    let sessions: Vec<SessionsResponse> = decode(&body);
    assert!(sessions.is_empty(), "{body}");
}

/// Go `TestServer_GetSessionsRace` (server_test.go:441): list + single-get
/// stay consistent (one session, `output == 2*input` per snapshot) while a
/// writer hammers title/tokens through the store.
#[tokio::test]
async fn get_sessions_race_with_store_mutation() {
    let store = Arc::new(InMemorySessionStore::new());
    let mut sess = Session::new();
    // Go `session.New(session.WithTitle("initial"))`.
    sess.set_title("initial");
    let sess_id = sess.id.clone();
    store.add_session(&sess).await.expect("add session");

    let sm = test_manager(Arc::clone(&store)).await;
    let router = router_for(sm);

    // Go writer goroutine: hammer title+tokens until `done`.
    let done = CancellationToken::new();
    let writer = {
        let store = Arc::clone(&store);
        let id = sess_id.clone();
        let done = done.clone();
        tokio::spawn(async move {
            let mut n: i64 = 1;
            while !done.is_cancelled() {
                store
                    .update_session_title(&id, "concurrent title")
                    .await
                    .expect("UpdateSessionTitle");
                store
                    .update_session_tokens(&id, n, 2 * n, n as f64)
                    .await
                    .expect("UpdateSessionTokens");
                n += 1;
            }
        })
    };

    for _ in 0..25 {
        let (_status, body) = send_ok(router.clone(), request("GET", "/api/sessions")).await;
        let sessions: Vec<SessionsResponse> = decode(&body);
        assert_eq!(sessions.len(), 1);
        assert_eq!(sessions[0].id, sess_id);
        assert_eq!(2 * sessions[0].input_tokens, sessions[0].output_tokens);

        let path = format!("/api/sessions/{sess_id}");
        let (_status, body) = send_ok(router.clone(), request("GET", &path)).await;
        let single: SessionResponse = decode(&body);
        assert_eq!(single.id, sess_id);
        assert_eq!(2 * single.input_tokens, single.output_tokens);
    }

    done.cancel();
    writer.await.expect("writer joins");
}

/// Additive (Go `server_test.go` has no direct deleteSession test): the
/// success path — 200 + the Go message, the session gone afterwards, and
/// the invalid-`?timeout` 400 carrying Go's ParseDuration text.
#[tokio::test]
async fn delete_session_answers_deleted_message() {
    let store = Arc::new(InMemorySessionStore::new());
    let sess = Session::new();
    let sess_id = sess.id.clone();
    store.add_session(&sess).await.expect("add session");

    let sm = test_manager(store).await;
    let router = router_for(sm);

    // Invalid timeout is rejected before the store is touched (Go order).
    let res = router
        .clone()
        .oneshot(request(
            "DELETE",
            "/api/sessions/whatever?timeout=notaduration",
        ))
        .await
        .expect("router serves");
    assert_eq!(res.status(), StatusCode::BAD_REQUEST);
    let bytes = axum::body::to_bytes(res.into_body(), 1024 * 1024)
        .await
        .expect("body reads");
    let msg = String::from_utf8_lossy(&bytes).into_owned();
    assert_eq!(
        decode::<serde_json::Value>(&msg)["message"],
        serde_json::json!(r#"invalid timeout: time: invalid duration "notaduration""#)
    );

    let (status, body) = send_ok(
        router.clone(),
        request("DELETE", &format!("/api/sessions/{sess_id}")),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        decode::<serde_json::Value>(&body)["message"],
        serde_json::json!("session deleted")
    );

    // Gone: the single-get answers 404 with the Go error shape.
    let res = router
        .oneshot(request("GET", &format!("/api/sessions/{sess_id}")))
        .await
        .expect("router serves");
    assert_eq!(res.status(), StatusCode::NOT_FOUND);
    let bytes = axum::body::to_bytes(res.into_body(), 1024 * 1024)
        .await
        .expect("body reads");
    let msg = String::from_utf8_lossy(&bytes).into_owned();
    assert!(msg.contains("session not found:"), "{msg}");
}
