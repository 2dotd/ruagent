//! 1:1 port of docker-agent `pkg/mcp/attach_test.go`.
//!
//! Wire-level mappings:
//! - Go `httptest.NewServer` mock of the control plane (`activeSessionsServer`)
//!   → an in-memory [`ControlPlane`] fake. The sandbox blocks TCP loopback
//!   (`tcp connect ... Operation not permitted`), and mgr-f's assignment rule
//!   is NO real network, so the Go HTTP mock is replaced at the seam the Rust
//!   port already has: `attach.rs` grew `resolve_attach_session_with` /
//!   `live_attach_sessions_with` cores that take `&dyn ControlPlane`, and the
//!   fake serves the same `GET /api/sessions?active=true` payload those
//!   functions would decode. Decision-table assertions (error texts, session
//!   selection) are unchanged.
//! - Go `ResolveAttachSession` → [`resolve_attach_session_with`]; the
//!   error-text assertions carry over verbatim.
//! - Go `AttachServer` → [`attach_server`]; no I/O in either, so the
//!   "builds with valid args" case points at an address nothing listens on.

use async_trait::async_trait;
use ruagent_core::Context;
use ruagent_server::api::{Message, SessionResponse, SessionsResponse};

use crate::mcp::attach::{attach_server, resolve_attach_session_with};
use crate::mcp::remote::ControlPlane;

/// The fake control-plane address the tests resolve against (error texts
/// embed it, exactly where Go's tests embed the httptest server URL).
const FAKE_ADDR: &str = "http://control-plane.test";

/// Go `activeSessionsServer`: serves `GET /api/sessions?active=true` with the
/// given session IDs, mimicking a `--listen` control plane. The fake answers
/// at the [`ControlPlane`] seam; the other three endpoints are never called
/// by the resolve flow and fail loudly if they ever are.
struct FakeControlPlane {
    sessions: Vec<SessionsResponse>,
}

fn session(id: &str) -> SessionsResponse {
    // Go builds the response from `[]api.SessionsResponse{{ID: id}}`; the
    // remaining fields stay zero-valued (Go's zero values serialize the same
    // way, minus omitempty fields).
    SessionsResponse {
        id: id.to_string(),
        title: String::new(),
        created_at: String::new(),
        num_messages: 0,
        input_tokens: 0,
        output_tokens: 0,
        working_dir: String::new(),
        streaming: false,
    }
}

#[async_trait]
impl ControlPlane for FakeControlPlane {
    async fn steer_session(
        &self,
        _ctx: &Context,
        session_id: &str,
        _messages: Vec<Message>,
    ) -> Result<(), String> {
        Err(format!("fake control plane: unexpected steer_session({session_id})"))
    }

    async fn follow_up_session(
        &self,
        _ctx: &Context,
        session_id: &str,
        _messages: Vec<Message>,
    ) -> Result<(), String> {
        Err(format!(
            "fake control plane: unexpected follow_up_session({session_id})"
        ))
    }

    async fn get_session(
        &self,
        _ctx: &Context,
        session_id: &str,
    ) -> Result<SessionResponse, String> {
        Err(format!("fake control plane: unexpected get_session({session_id})"))
    }

    async fn get_active_sessions(&self, _ctx: &Context) -> Result<Vec<SessionsResponse>, String> {
        Ok(self.sessions.clone())
    }
}

// ---------------------------------------------------------------------------
// Go TestResolveAttachSession_UsesAttachedRecordedSession
// ---------------------------------------------------------------------------

#[tokio::test]
async fn resolve_attach_session_uses_attached_recorded_session() {
    let cp = FakeControlPlane {
        sessions: vec![session("initial"), session("spawned")],
    };
    let ctx = Context::background();

    let session_id = resolve_attach_session_with(&ctx, FAKE_ADDR, "initial", true, &cp)
        .await
        .expect("recorded session is live");
    assert_eq!(session_id, "initial");

    let session_id = resolve_attach_session_with(&ctx, FAKE_ADDR, "spawned", false, &cp)
        .await
        .expect("recorded session is live");
    assert_eq!(session_id, "spawned");
}

// ---------------------------------------------------------------------------
// Go TestResolveAttachSession_ExplicitClosedSessionFailsClearly
// ---------------------------------------------------------------------------

#[tokio::test]
async fn resolve_attach_session_explicit_closed_session_fails_clearly() {
    let cp = FakeControlPlane {
        sessions: vec![session("spawned")],
    };
    let ctx = Context::background();

    let err = resolve_attach_session_with(&ctx, FAKE_ADDR, "closed-initial", true, &cp)
        .await
        .unwrap_err()
        .to_string();
    assert!(err.contains("closed-initial"), "{err}");
    assert!(err.contains("no longer attached"), "{err}");
    assert!(
        err.contains("spawned"),
        "the error must list the live sessions: {err}"
    );
}

// ---------------------------------------------------------------------------
// Go TestResolveAttachSession_DiscoveryResolvesUnambiguousLiveSession
// ---------------------------------------------------------------------------

#[tokio::test]
async fn resolve_attach_session_discovery_resolves_unambiguous_live_session() {
    let cp = FakeControlPlane {
        sessions: vec![session("spawned")],
    };
    let ctx = Context::background();

    let session_id =
        resolve_attach_session_with(&ctx, FAKE_ADDR, "closed-initial", false, &cp)
            .await
            .expect("discovery resolves the live tab");
    assert_eq!(
        session_id, "spawned",
        "run-level discovery must resolve the live tab instead of the closed initial session"
    );
}

// ---------------------------------------------------------------------------
// Go TestResolveAttachSession_DiscoveryFailsWhenAmbiguous
// ---------------------------------------------------------------------------

#[tokio::test]
async fn resolve_attach_session_discovery_fails_when_ambiguous() {
    let cp = FakeControlPlane {
        sessions: vec![session("tab-a"), session("tab-b")],
    };
    let ctx = Context::background();

    let err = resolve_attach_session_with(&ctx, FAKE_ADDR, "closed-initial", false, &cp)
        .await
        .unwrap_err()
        .to_string();
    assert!(err.contains("tab-a"), "{err}");
    assert!(err.contains("tab-b"), "{err}");
    assert!(err.contains("--attach=<session-id>"), "{err}");
}

// ---------------------------------------------------------------------------
// Go TestResolveAttachSession_DiscoveryFailsWhenRunHasNoTabs
// ---------------------------------------------------------------------------

#[tokio::test]
async fn resolve_attach_session_discovery_fails_when_run_has_no_tabs() {
    let cp = FakeControlPlane { sessions: vec![] };
    let ctx = Context::background();

    let err = resolve_attach_session_with(&ctx, FAKE_ADDR, "closed-initial", false, &cp)
        .await
        .unwrap_err()
        .to_string();
    assert!(err.contains("no attached session"), "{err}");
}

// ---------------------------------------------------------------------------
// Go TestAttachServer_RequiresArgs
// ---------------------------------------------------------------------------

#[tokio::test]
async fn attach_server_requires_args() {
    let ctx = Context::background();

    let err = attach_server(&ctx, "", "session-1")
        .unwrap_err()
        .to_string();
    assert!(err.contains("addr and sessionID"), "{err}");

    let err = attach_server(&ctx, "http://127.0.0.1:1234", "")
        .unwrap_err()
        .to_string();
    assert!(err.contains("addr and sessionID"), "{err}");
}

// ---------------------------------------------------------------------------
// Go TestAttachServer_BuildsWithValidArgs: remote.NewClient only parses the
// URL, so nothing listens on 127.0.0.1:1234.
// ---------------------------------------------------------------------------

#[tokio::test]
async fn attach_server_builds_with_valid_args() {
    let ctx = Context::background();
    let _srv = attach_server(&ctx, "http://127.0.0.1:1234", "session-1")
        .expect("server builds without I/O");
}
