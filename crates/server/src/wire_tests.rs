//! Port of docker-agent `pkg/runtime/wire/server_test.go` (6 cases), 1:1.
//!
//! Go drives each handler through `httptest.NewTestServer` (a real
//! loopback server) with a context-bound client; the Rust port drives the
//! same router stack in-process via `tower::ServiceExt::oneshot` — the
//! crate has no HTTP-client dependency, and every pinned property (routing,
//! strict decode, status mapping, body cap, backend dispatch) runs through
//! the identical handler code path (ledger §5).

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use anyhow::anyhow;
use axum::body::{to_bytes, Body};
use axum::http::{header, Method, StatusCode};
use axum::response::Response;
use axum::Router;
use pretty_assertions::assert_eq;
use ruagent_core::Context;
use ruagent_runtime::runtime::payload::{CreateSessionRequest, LoadTeamRequest};
use ruagent_runtime::runtime::ERR_UNSUPPORTED;
use tower::ServiceExt;

use super::*;

/// Go `stubBackend`: records the last request received and returns canned
/// responses, so the round-trip tests can assert on both directions of the
/// wire.
struct StubBackend {
    load_fn: LoadFn,
    sess_fn: SessFn,
}

type LoadFn =
    Arc<dyn Fn(LoadTeamRequest) -> anyhow::Result<LoadTeamResponse> + Send + Sync>;
type SessFn = Arc<dyn Fn(CreateSessionRequest) -> anyhow::Result<CreateSessionResponse> + Send + Sync>;

#[async_trait::async_trait]
impl Backend for StubBackend {
    async fn load_team(
        &self,
        _ctx: &Context,
        req: LoadTeamRequest,
    ) -> anyhow::Result<LoadTeamResponse> {
        (self.load_fn)(req)
    }

    async fn create_session(
        &self,
        _ctx: &Context,
        req: CreateSessionRequest,
    ) -> anyhow::Result<CreateSessionResponse> {
        (self.sess_fn)(req)
    }
}

/// Go `post`: issues a POST against the handler under test. `oneshot`
/// drives the full router stack in-process; Go's `t.Context()`-bound
/// request has no oneshot counterpart (the test harness bounds the run).
async fn post(router: Router, path: &str, body: Vec<u8>) -> Response {
    let req = axum::http::Request::builder()
        .method(Method::POST)
        .uri(format!("http://localhost{path}"))
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from(body))
        .unwrap();
    router.oneshot(req).await.unwrap()
}

/// Reads a response body for assertions (Go: `json.NewDecoder(resp.Body)`).
async fn body_of(resp: Response) -> Vec<u8> {
    to_bytes(resp.into_body(), usize::MAX).await.unwrap().to_vec()
}

/// Go TestLoadTeam_RoundTrip.
#[tokio::test]
async fn load_team_round_trip() {
    let got = Arc::new(Mutex::new(None::<LoadTeamRequest>));
    let recorder = Arc::clone(&got);
    let router = new_handler(StubBackend {
        load_fn: Arc::new(move |req: LoadTeamRequest| {
            *recorder.lock().unwrap_or_else(|e| e.into_inner()) = Some(req);
            Ok(LoadTeamResponse {
                agent_names: vec!["main".into(), "helper".into()],
                default_agent: "main".into(),
            })
        }),
        sess_fn: Arc::new(|_| unreachable!("the create_session route must not run")),
    });

    let body = serde_json::to_vec(
        &LoadTeamRequest {
            model_overrides: vec!["openai/gpt-4o".into()],
            prompt_files: vec!["role.md".into()],
        },
    )
    .unwrap();

    let resp = post(router, "/v1/team/load", body).await;
    assert_eq!(resp.status(), StatusCode::OK);

    let out: LoadTeamResponse = serde_json::from_slice(&body_of(resp).await).unwrap();

    // Server received the same fields the client sent.
    let got = got.lock().unwrap_or_else(|e| e.into_inner());
    let got = got.as_ref().expect("the backend must see the request");
    assert_eq!(got.model_overrides, vec!["openai/gpt-4o"]);
    assert_eq!(got.prompt_files, vec!["role.md"]);

    // Client received what the server sent.
    assert_eq!(out.agent_names, vec!["main", "helper"]);
    assert_eq!(out.default_agent, "main");
}

/// Go TestCreateSession_RoundTrip.
#[tokio::test]
async fn create_session_round_trip() {
    let got = Arc::new(Mutex::new(None::<CreateSessionRequest>));
    let recorder = Arc::clone(&got);
    let router = new_handler(StubBackend {
        load_fn: Arc::new(|_| unreachable!("the team/load route must not run")),
        sess_fn: Arc::new(move |req: CreateSessionRequest| {
            *recorder.lock().unwrap_or_else(|e| e.into_inner()) = Some(req);
            Ok(CreateSessionResponse {
                session_id: "sess-123".into(),
            })
        }),
    });

    let body = serde_json::to_vec(
        &CreateSessionRequest {
            agent_name: "main".into(),
            tools_approved: true,
            hide_tool_results: true,
            session_db: "/tmp/s.db".into(),
            resume_session_id: "01HF8...".into(),
            snapshots_enabled: true,
            working_dir: "/tmp/work".into(),
            ..Default::default()
        },
    )
    .unwrap();

    let resp = post(router, "/v1/session/create", body).await;
    assert_eq!(resp.status(), StatusCode::OK);

    let out: CreateSessionResponse = serde_json::from_slice(&body_of(resp).await).unwrap();

    let got = got.lock().unwrap_or_else(|e| e.into_inner());
    let got = got.as_ref().expect("the backend must see the request");
    assert_eq!(got.agent_name, "main");
    assert!(got.tools_approved);
    assert!(got.hide_tool_results);
    assert_eq!(got.session_db, "/tmp/s.db");
    assert_eq!(got.resume_session_id, "01HF8...");
    assert!(got.snapshots_enabled);
    assert_eq!(got.working_dir, "/tmp/work");

    assert_eq!(out.session_id, "sess-123");
}

/// Go TestLoadTeam_BackendErrorMapsTo500.
#[tokio::test]
async fn load_team_backend_error_maps_to_500() {
    let router = new_handler(StubBackend {
        load_fn: Arc::new(|_| Err(anyhow!("config invalid"))),
        sess_fn: Arc::new(|_| unreachable!()),
    });

    let resp = post(router, "/v1/team/load", b"{}".to_vec()).await;
    assert_eq!(resp.status(), StatusCode::INTERNAL_SERVER_ERROR);
}

/// Go TestCreateSession_ErrUnsupportedMapsTo501.
#[tokio::test]
async fn create_session_err_unsupported_maps_to_501() {
    let router = new_handler(StubBackend {
        load_fn: Arc::new(|_| unreachable!()),
        sess_fn: Arc::new(|_| {
            // Go: fmt.Errorf("snapshots: %w", runtime.ErrUnsupported).
            Err(anyhow!("snapshots: {ERR_UNSUPPORTED}"))
        }),
    });

    let resp = post(router, "/v1/session/create", b"{}".to_vec()).await;
    assert_eq!(resp.status(), StatusCode::NOT_IMPLEMENTED);
}

/// Go TestLoadTeam_RejectsUnknownField.
#[tokio::test]
async fn load_team_rejects_unknown_field() {
    let router = new_handler(StubBackend {
        load_fn: Arc::new(|_| Ok(LoadTeamResponse::default())),
        sess_fn: Arc::new(|_| unreachable!()),
    });

    let body = br#"{"model_overrides":["x"],"future_field":"oops"}"#.to_vec();
    let resp = post(router, "/v1/team/load", body).await;
    assert_eq!(resp.status(), StatusCode::BAD_REQUEST);
}

/// Go TestLoadTeam_RejectsOversizedBody.
///
/// Pins the body-size guard: an over-cap body must be rejected with 4xx
/// instead of being streamed into memory. What the test cares about is
/// that the request never reaches the backend and the server stays
/// healthy.
#[tokio::test]
async fn load_team_rejects_oversized_body() {
    let reached = Arc::new(AtomicBool::new(false));
    let flag = Arc::clone(&reached);
    let router = new_handler(StubBackend {
        load_fn: Arc::new(move |_| {
            flag.store(true, Ordering::SeqCst);
            Ok(LoadTeamResponse::default())
        }),
        sess_fn: Arc::new(|_| unreachable!()),
    });

    // 2 MiB of JSON-string padding, well past the 1 MiB cap.
    let mut body = b"{\"model_overrides\":[\"".to_vec();
    body.extend_from_slice(&vec![b'a'; 2 << 20]);
    body.extend_from_slice(b"\"]}");

    let resp = post(router, "/v1/team/load", body).await;
    assert!(
        resp.status().as_u16() >= 400,
        "oversized body must not return success"
    );
    assert!(
        resp.status().as_u16() < 500,
        "oversized body is a client error, not a server crash"
    );
    assert!(
        !reached.load(Ordering::SeqCst),
        "backend must not see an oversized body"
    );
}
