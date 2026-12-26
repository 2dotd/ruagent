//! Shared test helpers mirroring the Go chatserver test scaffolding:
//! `newTestServer` (handlers_test.go) and the in-process request drivers
//! that replace echo's `httptest.NewRecorder` + `e.NewContext`.
//!
//! Go drives handlers directly (`srv.handleModels(c)`); the Rust port drives
//! the same handlers through the real axum router via
//! [`tower::ServiceExt::oneshot`] — in-memory, no socket, but the full
//! middleware chain (body limit, timeout, auth, CORS) participates, which
//! is strictly closer to production than Go's direct calls.

use std::sync::Arc;
use std::time::Duration;

use axum::body::Body;
use axum::http::{Request, StatusCode};
use axum::Router;
use tower::ServiceExt;

use ruagent_runtime::session::SafetyPolicy;

use crate::chatserver::agent::AgentPolicy;
use crate::chatserver::conversations::ConversationStore;
use crate::chatserver::conversation_lock::ConversationLockSet;
use crate::chatserver::runtime_pool::{RuntimePool, err_invalid_runtime};
use crate::chatserver::server::{Options, Server, new_router};

/// Go `newTestServer(exposed...)`: a server with a fake policy for tests
/// that don't run the agent loop.
///
/// Deviations: Go leaves `runtimes`/`conversations` nil (the tests never
/// reach them); the Rust `Server` owns those by value, so a *failing*
/// runtime factory and a plain store stand in — unreachable in the
/// rejection-path tests, exactly as Go's nil fields are.
pub fn new_test_server(exposed: &[&str]) -> Arc<Server> {
    let exposed: Vec<String> = exposed.iter().map(|s| (*s).to_string()).collect();
    Arc::new(Server {
        policy: AgentPolicy {
            exposed: exposed.clone(),
            fallback: exposed[0].clone(),
        },
        safety: SafetyPolicy::default(),
        conversations: ConversationStore::new(64, Duration::from_secs(30 * 60)),
        conversation_locks: ConversationLockSet::new(),
        runtimes: RuntimePool::new(Arc::new(|_| Err(err_invalid_runtime())), 0),
        working_dir: String::new(),
        terminal_gate: None,
    })
}

/// The router under test: production wiring with default [`Options`].
pub fn test_router(server: Arc<Server>) -> Router {
    new_router(server, &Options::default())
}

/// GET `uri`, returning (status, body-as-utf8).
pub async fn get_json(router: Router, uri: &str) -> (StatusCode, String) {
    let req = Request::builder()
        .method("GET")
        .uri(uri)
        .body(Body::empty())
        .expect("valid request");
    call(router, req).await
}

/// POST `body` as JSON to `uri`, returning (status, body-as-utf8).
pub async fn post_json(router: Router, uri: &str, body: &str) -> (StatusCode, String) {
    let req = Request::builder()
        .method("POST")
        .uri(uri)
        .header("content-type", "application/json")
        .body(Body::from(body.to_string()))
        .expect("valid request");
    call(router, req).await
}

async fn call(router: Router, req: Request<Body>) -> (StatusCode, String) {
    let res = router.oneshot(req).await.expect("router is infallible");
    let status = res.status();
    let bytes = axum::body::to_bytes(res.into_body(), 4 << 20)
        .await
        .expect("response body");
    (status, String::from_utf8(bytes.to_vec()).expect("utf8 body"))
}
