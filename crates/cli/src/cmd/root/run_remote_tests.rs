//! Port of `cmd/root/backend_auth_test.go`'s `TestRemoteBackendAuthentication`
//! (6 subtests). The file's second test, `TestRemoteAuthTokenRequiresRemote`,
//! is already ported in `run.rs`'s tests (`remote_auth_token_requires_remote`).
//!
//! Deviation: Go drives the real `server.NewWithManager` router over a live
//! listener; the ruagent server router has not ported `POST /api/sessions`
//! yet (docs/port/server.md §1), so the fixture is a wiremock server with
//! the same bearer gate ("secret") on the two endpoints the remote backend
//! touches — `POST /api/sessions` (create) and `GET /api/sessions` (the
//! store read). The 401/200 split reproduces the server's auth decision for
//! the cases Go covers. Mock order matters: wiremock answers with the first
//! registered match, so the header-matched success mocks are registered
//! before the catch-all 401s.
//!
//! The env-driven cases mutate `DOCKER_AGENT_REMOTE_AUTH_TOKEN` process-wide
//! (Go's `t.Setenv` does the same within its test); the subtests run
//! sequentially inside one test, and no other CLI test reads that variable.

use ruagent_core::Context;
use ruagent_runtime::runtime::payload::CreateSessionRequest;
use ruagent_runtime::runtime::Runtime;
use wiremock::matchers::{header, method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

use super::create_remote_runtime_and_session;

const SECRET: &str = "secret";
/// The session the fixture server "creates": the real server assigns the id,
/// the fixture pins one so the stored-session assertions can pin it too.
const SESSION_JSON: &str =
    r#"{"id":"card-remote-1","created_at":"2026-12-28T00:00:00Z","tools_approved":true}"#;
const SESSIONS_JSON: &str =
    r#"[{"id":"card-remote-1","created_at":"2026-12-28T00:00:00Z","tools_approved":true}]"#;

struct Case {
    name: &'static str,
    /// Go `flags.remoteAuthToken`.
    flag: &'static str,
    /// Go `t.Setenv("DOCKER_AGENT_REMOTE_AUTH_TOKEN", …)`; `None` unsets.
    env: Option<&'static str>,
    want_error: bool,
}

// Go TestRemoteBackendAuthentication.
#[tokio::test(flavor = "multi_thread")]
async fn remote_backend_authentication() {
    let server = MockServer::start().await;
    let address = server.uri();

    let unauthorized =
        || ResponseTemplate::new(401).set_body_json(serde_json::json!({"error": "unauthorized"}));
    Mock::given(method("POST"))
        .and(path("/api/sessions"))
        .and(header("authorization", format!("Bearer {SECRET}")))
        .respond_with(
            ResponseTemplate::new(200)
                .set_body_string(SESSION_JSON)
                .insert_header("content-type", "application/json"),
        )
        .mount(&server)
        .await;
    Mock::given(method("POST"))
        .and(path("/api/sessions"))
        .respond_with(unauthorized())
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path("/api/sessions"))
        .and(header("authorization", format!("Bearer {SECRET}")))
        .respond_with(
            ResponseTemplate::new(200)
                .set_body_string(SESSIONS_JSON)
                .insert_header("content-type", "application/json"),
        )
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path("/api/sessions"))
        .respond_with(unauthorized())
        .mount(&server)
        .await;

    for tc in [
        Case {
            name: "flag",
            flag: SECRET,
            env: None,
            want_error: false,
        },
        Case {
            name: "environment",
            flag: "",
            env: Some(SECRET),
            want_error: false,
        },
        Case {
            name: "flag overrides environment",
            flag: SECRET,
            env: Some("wrong"),
            want_error: false,
        },
        Case {
            name: "missing token",
            flag: "",
            env: None,
            want_error: true,
        },
        Case {
            name: "wrong token",
            flag: "wrong",
            env: None,
            want_error: true,
        },
        Case {
            name: "wrong flag overrides environment",
            flag: "wrong",
            env: Some(SECRET),
            want_error: true,
        },
    ] {
        match tc.env {
            Some(value) => std::env::set_var("DOCKER_AGENT_REMOTE_AUTH_TOKEN", value),
            None => std::env::remove_var("DOCKER_AGENT_REMOTE_AUTH_TOKEN"),
        }
        let result = create_remote_runtime_and_session(
            &Context::background(),
            &address,
            tc.flag,
            "agent.yaml",
            &CreateSessionRequest::default(),
        )
        .await;

        if tc.want_error {
            // Go: require.ErrorContains(err, "401") + nil rt/sess/cleanup.
            let err = match result {
                Ok(_) => panic!("{}: expected an auth error", tc.name),
                Err(e) => e,
            };
            let text = format!("{err}");
            assert!(text.contains("401"), "{}: {text}", tc.name);
            continue;
        }

        let (rt, sess) = result.unwrap_or_else(|e| panic!("{}: {e}", tc.name));
        // Go: stored, err := store.GetSession(ctx, sess.ID);
        //     require.NoError; assert.Equal(sess.ID, stored.ID). The fixture
        // server stores (and returns) the pinned session.
        assert_eq!(sess.id, "card-remote-1", "{}", tc.name);

        // Go: reads use the same authenticated client as session creation —
        // rt.SessionStore().GetSessions must contain the new session (and
        // would 401 if the read client dropped the token).
        let sessions = rt
            .session_store()
            .get_sessions()
            .await
            .unwrap_or_else(|e| panic!("{}: {e}", tc.name));
        assert!(
            sessions.iter().any(|s| s.id == sess.id),
            "{}: sessions {sessions:?}",
            tc.name
        );
    }

    std::env::remove_var("DOCKER_AGENT_REMOTE_AUTH_TOKEN");
}

/// Edge case Go does not cover: an unparseable `--remote` address fails at
/// client construction (Go `url.Parse` inside `remote.NewClient`) before any
/// request leaves the process, with the backend's wrapping message.
#[tokio::test]
async fn remote_backend_rejects_invalid_url() {
    let result = create_remote_runtime_and_session(
        &Context::background(),
        "not a url",
        "",
        "agent.yaml",
        &CreateSessionRequest::default(),
    )
    .await;
    let err = match result {
        Ok(_) => panic!("invalid address must fail"),
        Err(e) => e,
    };
    let text = format!("{err}");
    assert!(text.contains("failed to create remote client"), "{text}");
}
