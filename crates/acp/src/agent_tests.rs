//! Tests for [`super`] (`agent.rs`).
//!
//! Go agent_test.go's `TestResolveSessionPathUsesSessionRoots` (line 115)
//! and `TestACPSessionPersistence` (line 152) are ported 1:1; the rest
//! pins the fallback/cleanup semantics traced from the Go sources cited in
//! the module docs (additive edge tests, crate convention).

use std::collections::HashMap;
use std::sync::Arc;

use ruagent_core::chat::MessageRole;
use ruagent_core::Context;
use ruagent_runtime::agent::Agent as RuntimeAgent;
use ruagent_runtime::session::store::SqliteSessionStore;
use ruagent_runtime::session::{Message, Session as RuntimeSession};
use ruagent_runtime::team::Team;
use ruagent_runtime::testutil::{FakeProvider, StreamBuilder};
use ruagent_teamloader::loader::LoadResult;

use super::*;

// ---------------------------------------------------------------------------
// Go agent_test.go ports
// ---------------------------------------------------------------------------

/// Go agent_test.go:115 `TestResolveSessionPathUsesSessionRoots`: a session
/// with a working dir and an additional dir resolves relative paths inside
/// the former and absolute paths inside the latter; a path in a third
/// directory escapes. (Go's `Session.id` field is unobservable here — the
/// map key is the id; `runConfig: &config.RuntimeConfig{}` is the empty
/// working-dir string the seam takes.)
#[test]
fn resolve_session_path_uses_session_roots() {
    let working_dir = tempfile::tempdir().unwrap();
    let additional_dir = tempfile::tempdir().unwrap();
    let outside_dir = tempfile::tempdir().unwrap();
    let abs_working_dir = working_dir.path().canonicalize().unwrap();
    let abs_additional_dir = additional_dir.path().canonicalize().unwrap();
    let abs_working_dir_s = abs_working_dir.to_str().unwrap().to_string();
    let abs_additional_dir_s = abs_additional_dir.to_str().unwrap().to_string();
    let working_dir_s = working_dir.path().to_str().unwrap().to_string();
    let additional_dir_s = additional_dir.path().to_str().unwrap().to_string();
    let outside_dir_s = outside_dir.path().to_str().unwrap().to_string();

    let mut sessions = HashMap::new();
    sessions.insert(
        "session-id".to_string(),
        SessionWorkspace {
            working_dir: working_dir_s.clone(),
            additional_dirs: vec![additional_dir_s.clone()],
            session: Some(RuntimeSession::new().with_working_dir(&working_dir_s)),
        },
    );

    let resolved = resolve_session_path(&sessions, "", "session-id", "relative.txt").unwrap();
    assert_eq!(resolved, format!("{abs_working_dir_s}/relative.txt"));

    let resolved = resolve_session_path(
        &sessions,
        "",
        "session-id",
        &format!("{additional_dir_s}/attached.txt"),
    )
    .unwrap();
    assert_eq!(resolved, format!("{abs_additional_dir_s}/attached.txt"));

    let err = resolve_session_path(
        &sessions,
        "",
        "session-id",
        &format!("{outside_dir_s}/blocked.txt"),
    )
    .unwrap_err();
    assert!(
        err.to_string().contains("escapes the working directory"),
        "error = {err}"
    );
}

/// Go agent_test.go:152 `TestACPSessionPersistence`: drives the full ACP
/// stack against a temp SQLite store — a mock provider streaming one
/// assistant delta + a finish/usage chunk, `agent.New`/`team.New`,
/// `NewAgent(nil, &config.RuntimeConfig{}, sessStore)`, the `NewSession`
/// RPC (cwd = temp dir), a user message, then `rt.RunStream` — asserting
/// the session appears in `GetSessionSummaries`/`GetSession` with the
/// "ACP Session" title, the request working dir, and both user and
/// assistant messages persisted.
#[tokio::test]
async fn acp_session_persistence() {
    let ctx = Context::background();

    // Go (agent_test.go:154-266): open the temp SQLite store, script the
    // mock provider stream, build root + team, NewAgent, NewSession{Cwd},
    // AddMessage(UserMessage("Hello, agent!")), drain RunStream, then
    // assert the summaries/loaded session title, working dir and messages.

    // Create a temp SQLite session DB.
    let temp_dir = tempfile::tempdir().unwrap();
    let db_path = temp_dir.path().join("session.db");
    let sess_store = Arc::new(SqliteSessionStore::open(&db_path).unwrap());

    // Create a mock provider that returns a simple assistant message.
    // Go (agent_test.go:163-181): mockStream with one assistant delta + finish/usage.
    let stream = StreamBuilder::new()
        .add_content("Hello from the agent!")
        .add_stop_with_usage(10, 5);
    let prov = FakeProvider::with_stream("test/mock-model", stream);

    // Create a minimal team with a root agent.
    // Go (agent_test.go:184-185): agent.New("root", "You are a test agent", agent.WithModel(prov))
    let root = RuntimeAgent::builder("root", "You are a test agent")
        .with_model(prov)
        .build();
    let team = Arc::new(Team::new(vec![root]));

    // Create the agent with a custom load_team seam.
    // Go (agent_test.go:187-191): NewAgent(nil, &config.RuntimeConfig{}, sessStore), then override loadTeam.
    let agent = Agent::new(None, Default::default(), sess_store.clone()).with_load_team(
        move |_ctx, _working_dir| {
            // Clone before the async block: the seam closure is Fn, so each
            // call captures a fresh clone.
            let team = team.clone();
            async move {
                Ok(LoadResult {
                    team: Some(team),
                    models: Default::default(),
                    providers: Default::default(),
                    provider_registry: ruagent_model::provider::factory::Registry::new(
                        Default::default(),
                    ),
                    agent_default_models: Default::default(),
                    budget: None,
                    budgets: Default::default(),
                    agent_budgets: Default::default(),
                    encrypted_config: String::new(),
                })
            }
        },
    );

    // Go: `acpAgent.team = team.New()` (initialized agent).
    *agent.team.lock().unwrap() = Some(Arc::new(Team::new(Vec::new())));

    // Create a new session via ACP with a real temp directory.
    // Go (agent_test.go:194-201): NewSession{Cwd: workingDir}.
    let working_dir = tempfile::tempdir().unwrap();
    let cwd = working_dir.path().to_str().unwrap().to_string();
    let new_sess_resp = agent.new_session(&ctx, cwd.clone()).await.unwrap();
    let acp_session_id = new_sess_resp.session_id;
    assert!(!acp_session_id.is_empty());

    // Go (agent_test.go:204-212): fetch the session from the agent's map;
    // the session ID it carries matches the ACP session ID.
    let acp_sess = agent
        .get_session(&acp_session_id)
        .expect("session registered");
    let session_id = acp_sess.shared_session.read().unwrap().id.clone();
    assert_eq!(session_id, acp_session_id);

    // Go (agent_test.go:215): acpSess.sess.AddMessage(session.UserMessage("Hello, agent!")).
    acp_sess
        .shared_session
        .write()
        .unwrap()
        .add_message(Message::user("Hello, agent!"));

    // Go (agent_test.go:218-224): run the runtime directly (bypasses the ACP
    // connection, which the test does not have) and drain the events.
    let rt = acp_sess.runtime.clone().expect("session runtime");
    let mut events = rt.run_stream(&ctx, acp_sess.shared_session.clone());
    while events.recv().await.is_some() {
        // Just consume all events.
    }

    // Go (agent_test.go:227-239): the session appears in GetSessionSummaries
    // with the "ACP Session" title.
    let summaries = sess_store.get_session_summaries().await.unwrap();
    let mut found = false;
    for s in &summaries {
        if s.id == session_id {
            found = true;
            assert!(s.title.contains("ACP Session"), "title = {}", s.title);
            break;
        }
    }
    assert!(found, "ACP session should appear in GetSessionSummaries");

    // Go (agent_test.go:241-246): full session retrieval carries the title
    // and the request working dir.
    let loaded = sess_store.get_session(&session_id).await.unwrap();
    assert_eq!(session_id, loaded.id);
    assert!(
        loaded.title.contains("ACP Session"),
        "title = {}",
        loaded.title
    );
    assert_eq!(cwd, loaded.working_dir);

    // Go (agent_test.go:248-265): user + assistant messages were persisted.
    assert!(
        loaded.messages.len() >= 2,
        "Session should have at least user and assistant messages"
    );
    let mut has_user_msg = false;
    let mut has_assistant_msg = false;
    for item in &loaded.messages {
        if let Some(m) = &item.message {
            if m.message.role == MessageRole::User {
                has_user_msg = true;
            }
            if m.message.role == MessageRole::Assistant {
                has_assistant_msg = true;
            }
        }
    }
    assert!(has_user_msg, "Session should have a user message");
    assert!(
        has_assistant_msg,
        "Session should have an assistant message"
    );

    // Go (agent_test.go:192): defer acpAgent.Stop(ctx).
    agent.stop(&ctx).await.unwrap();
}

// ---------------------------------------------------------------------------
// Edge tests (additive)
// ---------------------------------------------------------------------------

/// Edges of [`dedupe_paths`]: empties dropped, cleaned paths kept, the
/// first occurrence wins per comparison key.
#[test]
fn dedupe_paths_edges() {
    let owned = |s: &str| s.to_string();
    assert!(dedupe_paths(&[]).is_empty());
    assert!(dedupe_paths(&[owned(""), owned("")]).is_empty());
    // Clean applies: "./x" and "x" collapse to one entry.
    assert_eq!(dedupe_paths(&[owned("./x"), owned("x")]), vec![owned("x")]);
    // First occurrence wins; later dups are dropped.
    assert_eq!(
        dedupe_paths(&[owned("b"), owned("a"), owned("b")]),
        vec![owned("b"), owned("a")]
    );
}

/// Edges of [`workspace_snapshot`]: the runtime session's working dir is
/// the fallback only when the acp field is empty; a `None` session keeps
/// the field empty.
#[test]
fn workspace_snapshot_edges() {
    let sess = RuntimeSession::new().with_working_dir("/from/session");
    let (wd, dirs) = workspace_snapshot("/acp", Some(&sess), &[owned("/add")]);
    assert_eq!(wd, "/acp");
    assert_eq!(dirs, vec![owned("/add")]);

    let (wd, _) = workspace_snapshot("", Some(&sess), &[]);
    assert_eq!(wd, "/from/session");

    let (wd, _) = workspace_snapshot("", None, &[]);
    assert_eq!(wd, "");
}

/// Edges of [`path_roots`]: the fallback applies only when both the acp
/// field and the runtime session are empty; an empty working dir is
/// skipped as a root; additional dirs follow the working dir and are
/// deduplicated against it.
#[test]
fn path_roots_edges() {
    // Fallback applied; roots = [fallback, additions...].
    let (wd, roots) = path_roots("", None, &[owned("/add")], "/fallback");
    assert_eq!(wd, "/fallback");
    assert_eq!(roots, vec![owned("/fallback"), owned("/add")]);

    // Empty working dir at every level + no fallback: no roots at all.
    let (wd, roots) = path_roots("", None, &[], "");
    assert_eq!(wd, "");
    assert!(roots.is_empty());

    // An additional dir equal to the working dir is deduplicated away.
    let (wd, roots) = path_roots("/wd", None, &[owned("/wd")], "");
    assert_eq!(wd, "/wd");
    assert_eq!(roots, vec![owned("/wd")]);
}

/// Edges of [`resolve_working_dir`]: blank → empty, absolute paths are
/// cleaned, relative paths are joined onto the cwd.
#[test]
fn resolve_working_dir_edges() {
    assert_eq!(resolve_working_dir("").unwrap(), "");
    assert_eq!(resolve_working_dir("   ").unwrap(), "");
    assert_eq!(resolve_working_dir("  /tmp/x/../y  ").unwrap(), "/tmp/y");

    let cwd = std::env::current_dir().unwrap();
    let cwd_s = crate::filesystem::clean(&cwd.to_string_lossy());
    assert_eq!(
        resolve_working_dir("sub").unwrap(),
        crate::filesystem::join_paths(&[&cwd_s, "sub"])
    );
}

/// [`default_working_dir`]: the run-config dir wins when set; otherwise the
/// process cwd (cleaned) is the fallback.
#[test]
fn default_working_dir_edges() {
    assert_eq!(default_working_dir("/tmp/x/../y"), "/tmp/y");

    let cwd = std::env::current_dir().unwrap();
    assert_eq!(
        default_working_dir(""),
        crate::filesystem::clean(&cwd.to_string_lossy())
    );
}

/// [`resolve_session_path`] on an unknown session: Go's
/// `fmt.Errorf("session %s not found", sessionID)` (agent.go:1146).
#[test]
fn resolve_session_path_missing_session() {
    let sessions = HashMap::new();
    let err = resolve_session_path(&sessions, "", "missing", "x.txt").unwrap_err();
    assert!(matches!(err, ResolveSessionPathError::SessionNotFound(_)));
    assert_eq!(err.to_string(), "session missing not found");
}

/// [`resolve_session_path`] with an empty session workspace: the fallback
/// working dir (the process cwd) roots the resolution.
#[test]
fn resolve_session_path_falls_back_to_default_working_dir() {
    let mut sessions = HashMap::new();
    sessions.insert(
        "s".to_string(),
        SessionWorkspace {
            working_dir: String::new(),
            additional_dirs: Vec::new(),
            session: None,
        },
    );

    let resolved = resolve_session_path(&sessions, "", "s", "relative.txt").unwrap();
    let cwd = std::env::current_dir().unwrap().canonicalize().unwrap();
    assert_eq!(resolved, format!("{}/relative.txt", cwd.to_string_lossy()));
}

fn owned(s: &str) -> String {
    s.to_string()
}

// ---------------------------------------------------------------------------
// Initialize / Authenticate ports (agent.go:338, authentication.go)
// ---------------------------------------------------------------------------

use std::sync::atomic::{AtomicUsize, Ordering};

use ruagent_configload::Error as ConfigError;
use ruagent_platform::environment::RequiredEnvError;
use ruagent_runtime::session::store::InMemorySessionStore;

use crate::sdk::types_gen::{AuthenticateRequest, InitializeRequest, LogoutRequest};

/// Go `session.NewInMemorySessionStore()`.
fn mem_store() -> Arc<InMemorySessionStore> {
    Arc::new(InMemorySessionStore::new())
}

/// A minimal fixture team for the load_team seam (Go's fixture teams:
/// `team.New(team.WithAgents(root))` with a mock provider).
fn fixture_team() -> Arc<Team> {
    let prov = FakeProvider::with_stream("test/mock-model", StreamBuilder::new());
    let root = RuntimeAgent::builder("root", "You are a test agent")
        .with_model(prov)
        .build();
    Arc::new(Team::new(vec![root]))
}

/// Go `teamloader.LoadResult` wrapping the fixture team.
fn fixture_load_result(team: Arc<Team>) -> LoadResult {
    LoadResult {
        team: Some(team),
        models: Default::default(),
        providers: Default::default(),
        provider_registry: ruagent_model::provider::factory::Registry::new(Default::default()),
        agent_default_models: Default::default(),
        budget: None,
        budgets: Default::default(),
        agent_budgets: Default::default(),
        encrypted_config: String::new(),
    }
}

/// Go `initializedAuthAgent` (authentication_test.go:35-43): an initialized
/// agent — the fixture team loads, so Initialize succeeds and the agent is
/// ready for the auth-method checks.
fn initialized_agent() -> Agent {
    Agent::new(None, Default::default(), mem_store()).with_load_team(|_ctx, _working_dir| {
        let team = fixture_team();
        async move { Ok(fixture_load_result(team)) }
    })
}

/// Go load_test.go:564 `TestInitializeAdvertisesLoadSession`: an agent whose
/// team load succeeds advertises the `loadSession` capability.
#[tokio::test]
async fn initialize_advertises_load_session() {
    let agent = initialized_agent();
    let response = agent
        .initialize(
            Context::background(),
            InitializeRequest {
                protocol_version: 1,
                ..Default::default()
            },
        )
        .await
        .expect("Initialize succeeds");
    assert!(response.agent_capabilities.load_session);
}

/// Go authentication_test.go:128
/// `TestACPAuthenticationRejectsInvalidMethodsAndErrors`: an initialized
/// agent rejects every unadvertised method id with -32602; Initialize
/// tolerates only recoverable (auth-required) load failures; a
/// never-initialized agent rejects Authenticate and Logout.
#[tokio::test]
async fn authentication_rejects_invalid_methods_and_errors() {
    let agent = initialized_agent();
    agent
        .initialize(Context::background(), InitializeRequest::default())
        .await
        .expect("Initialize succeeds");
    for id in ["", "unknown", "terminal", "env_var"] {
        let err = agent
            .authenticate(
                Context::background(),
                AuthenticateRequest {
                    meta: None,
                    method_id: id.to_string(),
                },
            )
            .await
            .expect_err("unadvertised method rejected");
        assert_eq!(err.code, -32602, "method {id:?}");
    }

    // Go's candidate table (authentication_test.go:143-168): Initialize
    // tolerates only recoverable (auth-required) load failures; the rest
    // fail Initialize and leave the agent uninitialized.
    type Candidate = (&'static str, fn() -> anyhow::Error, bool);
    let cases: Vec<Candidate> = vec![
        (
            "model credentials",
            || {
                anyhow::Error::new(RequiredEnvError {
                    missing: vec!["TOKEN".into()],
                    missing_model_credentials: true,
                })
            },
            true,
        ),
        (
            "tool env",
            || {
                anyhow::Error::new(RequiredEnvError {
                    missing: vec!["TOOL_PATH".into()],
                    missing_model_credentials: false,
                })
            },
            false,
        ),
        (
            "gateway",
            || anyhow::Error::new(ConfigError::GatewayAuthentication),
            true,
        ),
        (
            "bad config",
            || anyhow::anyhow!("invalid configuration"),
            false,
        ),
        (
            "canceled",
            || anyhow::Error::new(ruagent_core::Error::Cancelled),
            false,
        ),
    ];
    for (name, make_err, recoverable) in cases {
        let candidate = Agent::new(None, Default::default(), mem_store()).with_load_team(
            move |_ctx, _working_dir| {
                let err = make_err();
                async move { Err(err) }
            },
        );
        let result = candidate
            .initialize(
                Context::background(),
                InitializeRequest {
                    protocol_version: 1,
                    ..Default::default()
                },
            )
            .await;
        if recoverable {
            result.expect("recoverable load failure keeps Initialize successful");
            assert!(
                *candidate.auth_blocked.lock().unwrap(),
                "{name}: authBlocked set"
            );
        } else {
            assert!(result.is_err(), "{name}: Initialize fails");
            assert!(
                !*candidate.initialized.lock().unwrap(),
                "{name}: not initialized"
            );
        }
    }

    // Go: a never-initialized agent rejects Authenticate (and the staged
    // Logout) before any method check.
    let before = Agent::new(None, Default::default(), mem_store());
    assert!(before
        .authenticate(
            Context::background(),
            AuthenticateRequest {
                meta: None,
                method_id: HOST_CREDENTIALS_METHOD.to_string(),
            },
        )
        .await
        .is_err());
    assert!(before
        .logout(Context::background(), LogoutRequest { meta: None })
        .await
        .is_err());
}

/// The -32000 the Go wire test (authentication_test.go:359) observes for
/// session/new while the agent is auth-blocked: Go's NewSession reaches
/// `registerSessionIfAbsent`'s `authenticationErrorLocked` (agent.go:501)
/// after the team loads. Direct-call port: the first load fails
/// recoverably (Initialize → authBlocked), later loads succeed.
#[tokio::test]
async fn new_session_rejected_while_auth_blocked() {
    let calls = AtomicUsize::new(0);
    let team = fixture_team();
    let agent = Agent::new(None, Default::default(), mem_store()).with_load_team(
        move |_ctx, _working_dir| {
            let call = calls.fetch_add(1, Ordering::SeqCst);
            let team = Arc::clone(&team);
            async move {
                if call == 0 {
                    Err(anyhow::Error::new(RequiredEnvError {
                        missing: vec!["TOKEN".into()],
                        missing_model_credentials: true,
                    }))
                } else {
                    Ok(fixture_load_result(team))
                }
            }
        },
    );
    agent
        .initialize(Context::background(), InitializeRequest::default())
        .await
        .expect("Initialize succeeds while blocked");
    assert!(*agent.auth_blocked.lock().unwrap());

    let working_dir = tempfile::tempdir().unwrap();
    let err = agent
        .new_session(
            &Context::background(),
            working_dir.path().to_str().unwrap().to_string(),
        )
        .await
        .expect_err("session/new refused while auth-blocked");
    assert!(
        matches!(err, NewSessionError::AuthRequired(_)),
        "err = {err}"
    );
}
