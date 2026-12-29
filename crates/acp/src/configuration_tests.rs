//! Port of docker-agent `pkg/acp/configuration_test.go` — the tool-safety
//! `mode` half. The `model` / `thought_level` selectors are blocked on the
//! runtime model switcher (configuration.rs module docs), so the Go cases
//! built around them are adapted to their mode assertions or skipped
//! (docs/port/acp.md).
//!
//! A child of `load_tests` to share its fixtures.

use super::*;
use crate::configuration::SessionConfiguration;
use crate::test_support::{send_request, DeletionStore, Latch};
use ruagent_runtime::session::{PermissionsConfig, SafetyPolicy};

/// Go `newConfigurationAgent` (configuration_test.go:42): an initialized
/// agent whose sessions load the lifecycle team, over `store`, with a
/// capture connection.
async fn configuration_agent(
    store: Arc<dyn Store>,
    hook: Option<WriteHook>,
) -> (
    Arc<Agent>,
    (Capture, Arc<AgentSideConnection>, DuplexStream),
) {
    let (agent, slot) = new_agent(store);
    *slot.lock().unwrap() = lifecycle_loader();
    agent.bind_self();
    let capture = capture_replay(&agent, hook);
    (agent, capture)
}

/// Go `configValue` (configuration_test.go:65).
fn config_value(options: &[SessionConfigOption], id: &str) -> String {
    options
        .iter()
        .find_map(|option| match option {
            SessionConfigOption::Select(select) if select.id == id => {
                Some(select.current_value.clone())
            }
            _ => None,
        })
        .unwrap_or_else(|| panic!("option {id} absent"))
}

/// Go `configRequest` (configuration_test.go:76).
fn config_request(sid: &str, id: &str, value: &str) -> SetSessionConfigOptionRequest {
    SetSessionConfigOptionRequest::ValueId(SetSessionConfigOptionValueId {
        meta: None,
        config_id: id.to_string(),
        session_id: sid.to_string(),
        value: value.to_string(),
    })
}

fn mode_request(sid: &str, mode: &str) -> SetSessionModeRequest {
    SetSessionModeRequest {
        meta: None,
        mode_id: mode.to_string(),
        session_id: sid.to_string(),
    }
}

async fn create(agent: &Agent) -> (NewSessionResponse, tempfile::TempDir) {
    let wd = tempfile::tempdir().unwrap();
    let created = agent
        .new_session(&Context::background(), path_str(&wd))
        .await
        .expect("new session");
    (created, wd)
}

fn policy(agent: &Agent, sid: &str) -> SafetyPolicy {
    agent
        .get_session(sid)
        .unwrap()
        .shared_session
        .read()
        .unwrap()
        .get_safety_policy()
}

/// Go `TestSessionConfigurationPersistenceAndReasoning`
/// (configuration_test.go:82), mode assertions only. Go uses the SQLite
/// store; the Rust SQLite store does not persist `safety_policy` yet
/// (docs/port/acp.md), so the cold load reads the in-memory store.
#[tokio::test]
async fn session_configuration_persistence() {
    let store: Arc<dyn Store> = Arc::new(InMemorySessionStore::new());
    let (agent, _capture) = configuration_agent(store, None).await;
    let (created, wd) = create(&agent).await;
    let sid = created.session_id.clone();
    assert_eq!(config_value(&created.config_options, "mode"), "default");
    assert_eq!(created.modes.as_ref().unwrap().current_mode_id, "default");

    let response = agent
        .set_session_config_option(
            Context::background(),
            config_request(&sid, "mode", "strict"),
        )
        .await
        .expect("set mode");
    assert_eq!(config_value(&response.config_options, "mode"), "strict");

    let resume = ResumeSessionRequest {
        meta: None,
        additional_directories: Vec::new(),
        cwd: path_str(&wd),
        mcp_servers: Vec::new(),
        session_id: sid.clone(),
    };
    let resumed = agent
        .resume_session(Context::background(), resume)
        .await
        .expect("resume");
    assert_eq!(config_value(&resumed.config_options, "mode"), "strict");
    close_session(&agent, &sid).await.expect("close");
    let load = LoadSessionRequest {
        meta: None,
        additional_directories: Vec::new(),
        cwd: path_str(&wd),
        mcp_servers: Some(Vec::new()),
        session_id: sid.clone(),
    };
    let loaded = agent
        .load_session(Context::background(), load)
        .await
        .expect("load");
    assert_eq!(config_value(&loaded.config_options, "mode"), "strict");

    let (second, _wd2) = create(&agent).await;
    assert_eq!(config_value(&second.config_options, "mode"), "default");
    agent.stop(&Context::background()).await.expect("stop");
}

/// Go `TestSessionConfigurationRollbackAndSafety`
/// (configuration_test.go:137), mode assertions only.
#[tokio::test]
async fn session_configuration_rollback_and_safety() {
    let store = Arc::new(DeletionStore::new(Arc::new(InMemorySessionStore::new())));
    let (agent, _capture) = configuration_agent(Arc::clone(&store) as Arc<dyn Store>, None).await;
    let (created, _wd) = create(&agent).await;
    let sid = created.session_id;
    let permissions = PermissionsConfig {
        allow: vec!["one_tool".into()],
        deny: vec!["blocked".into()],
        ..Default::default()
    };
    agent
        .get_session(&sid)
        .unwrap()
        .shared_session
        .write()
        .unwrap()
        .permissions = Some(permissions.clone());
    agent
        .set_session_mode(Context::background(), mode_request(&sid, "autonomous"))
        .await
        .expect("autonomous");
    *store.update_failure.lock().unwrap() = Some("persist failed".into());
    let err = agent
        .set_session_mode(Context::background(), mode_request(&sid, "strict"))
        .await
        .unwrap_err();
    assert!(err.to_string().contains("persist failed"), "{err}");
    assert_eq!(policy(&agent, &sid), SafetyPolicy::Autonomous);
    *store.update_failure.lock().unwrap() = None;
    agent
        .set_session_mode(Context::background(), mode_request(&sid, "default"))
        .await
        .expect("default");
    let s = agent.get_session(&sid).unwrap();
    let sess = s.shared_session.read().unwrap();
    assert_eq!(sess.get_safety_policy(), SafetyPolicy::Legacy);
    assert!(!sess.is_tools_approved());
    assert_eq!(sess.permissions.as_ref(), Some(&permissions));
}

/// Go `TestSessionConfigurationRejectsInvalidAndBusyRequests`
/// (configuration_test.go:169).
#[tokio::test]
async fn session_configuration_rejects_invalid_and_busy_requests() {
    let (agent, _capture) = configuration_agent(Arc::new(InMemorySessionStore::new()), None).await;
    let (created, _wd) = create(&agent).await;
    let sid = created.session_id;
    let requests = vec![
        SetSessionConfigOptionRequest::ValueId(Default::default()),
        SetSessionConfigOptionRequest::Boolean(SetSessionConfigOptionBoolean {
            config_id: "mode".into(),
            session_id: sid.clone(),
            value: true,
            ..Default::default()
        }),
        config_request(&sid, "bogus", "value"),
        config_request(&sid, "mode", "unsafe"),
        config_request(&sid, "mode", "AUTONOMOUS"),
        config_request(&sid, "model", "openai/arbitrary"),
        config_request(&sid, "thought_level", "nonsense"),
    ];
    for request in requests {
        let label = format!("{request:?}");
        assert!(
            agent
                .set_session_config_option(Context::background(), request)
                .await
                .is_err(),
            "{label}"
        );
    }
    assert_eq!(policy(&agent, &sid), SafetyPolicy::Legacy);

    let s = agent.get_session(&sid).unwrap();
    let turn = Arc::clone(&s)
        .begin_turn(&Context::background())
        .await
        .map_err(|_| "turn")
        .unwrap();
    assert!(agent
        .set_session_config_option(
            Context::background(),
            config_request(&sid, "mode", "autonomous")
        )
        .await
        .is_err());
    drop(turn);
    assert_eq!(policy(&agent, &sid), SafetyPolicy::Legacy);
    assert!(agent
        .set_session_mode(Context::background(), mode_request("missing", "strict"))
        .await
        .is_err());
}

/// Go `TestSessionConfigurationCloseJoinsPersistence`
/// (configuration_test.go:231).
#[tokio::test]
async fn session_configuration_close_joins_persistence() {
    let entered = Latch::new();
    let release = Latch::new();
    let store = Arc::new(DeletionStore {
        update_gate: Some((Arc::clone(&entered), Arc::clone(&release))),
        ..DeletionStore::new(Arc::new(InMemorySessionStore::new()))
    });
    let (agent, _capture) = configuration_agent(Arc::clone(&store) as Arc<dyn Store>, None).await;
    let (created, _wd) = create(&agent).await;
    let sid = created.session_id;
    let configured = {
        let agent = Arc::clone(&agent);
        let req = mode_request(&sid, "autonomous");
        tokio::spawn(async move { agent.set_session_mode(Context::background(), req).await })
    };
    entered.wait().await;
    assert!(agent
        .prompt(Context::background(), prompt_request(&sid, "must not run"))
        .await
        .is_err());
    let closed = {
        let agent = Arc::clone(&agent);
        let sid = sid.clone();
        tokio::spawn(async move { close_session(&agent, &sid).await })
    };
    tokio::time::sleep(Duration::from_millis(50)).await;
    assert!(!closed.is_finished(), "close completed before persistence");
    release.open();
    let err = configured.await.unwrap().unwrap_err();
    assert_eq!(err.code, crate::prompt::cancel_error().code, "{err}");
    closed.await.unwrap().expect("close");
}

/// Go `TestSessionConfigurationPostCommitNotificationFailureDoesNotRollback`
/// (configuration_test.go:376).
#[tokio::test]
async fn session_configuration_post_commit_notification_failure_does_not_rollback() {
    let store: Arc<dyn Store> = Arc::new(InMemorySessionStore::new());
    let (agent, _capture) = configuration_agent(Arc::clone(&store), None).await;
    let (created, _wd) = create(&agent).await;
    let sid = created.session_id;
    let hook: WriteHook = Arc::new(|_| WriteAction::Fail("io: read/write on closed pipe"));
    let _failing = capture_replay(&agent, Some(hook));
    assert!(agent
        .set_session_config_option(
            Context::background(),
            config_request(&sid, "mode", "strict")
        )
        .await
        .is_err());
    assert_eq!(policy(&agent, &sid), SafetyPolicy::Strict);
    let stored = store.get_session(&sid).await.unwrap();
    assert_eq!(stored.get_safety_policy(), SafetyPolicy::Strict);
}

/// Go `TestSessionConfigurationWireContract` (configuration_test.go:477):
/// the mode rows (module docs).
#[tokio::test]
async fn session_configuration_wire_contract() {
    let (agent, _capture) = configuration_agent(Arc::new(InMemorySessionStore::new()), None).await;
    let (created, _wd) = create(&agent).await;
    let sid = created.session_id;
    let (agent_write, client_read) = duplex(1 << 20);
    let (client_write, agent_read) = duplex(1 << 20);
    let conn = Arc::new(AgentSideConnection::new(
        Arc::clone(&agent) as Arc<dyn SdkAgent>,
        agent_write,
        agent_read,
    ));
    agent.set_agent_connection(&conn);
    let mut writer = tokio::io::BufWriter::new(client_write);
    let mut reader = BufReader::new(client_read);
    let cases: [(&str, Value, bool); 5] = [
        ("session/set_mode", json!({"modeId": "strict"}), false),
        (
            "session/set_config_option",
            json!({"configId": "mode", "value": "autonomous"}),
            false,
        ),
        (
            "session/set_config_option",
            json!({"configId": "mode", "type": "boolean", "value": true}),
            true,
        ),
        (
            "session/set_config_option",
            json!({"configId": "mode", "value": "unsafe"}),
            true,
        ),
        ("session/set_mode", json!({"modeId": "bogus"}), true),
    ];
    for (i, (method, mut params, want_error)) in cases.into_iter().enumerate() {
        params["sessionId"] = json!(sid);
        let id = i as i64;
        send_request(&mut writer, id, method, params).await;
        let mut notified: Option<Value> = None;
        let mut mode: Option<Value> = None;
        let response = loop {
            let msg = crate::test_support::read_message(&mut reader).await;
            if msg.get("id").is_none() {
                let update = &msg["params"]["update"];
                match update["sessionUpdate"].as_str() {
                    Some("config_option_update") => {
                        notified = Some(update["configOptions"].clone())
                    }
                    Some("current_mode_update") => mode = Some(update["currentModeId"].clone()),
                    _ => {}
                }
                continue;
            }
            break msg;
        };
        assert_eq!(response["id"], id);
        if want_error {
            assert_eq!(response["error"]["code"], -32602, "{response}");
            assert!(notified.is_none(), "case {i}");
            continue;
        }
        assert!(response.get("error").is_none(), "{response}");
        let notified = notified.expect("config_option_update");
        for option in notified.as_array().unwrap() {
            assert_eq!(option["type"], "select");
            let current = &option["currentValue"];
            assert!(option["options"]
                .as_array()
                .unwrap()
                .iter()
                .any(|value| &value["value"] == current));
        }
        if method == "session/set_config_option" {
            assert_eq!(response["result"]["configOptions"], notified);
        } else {
            assert_eq!(response["result"], json!({}));
            assert_eq!(mode, Some(json!("strict")));
        }
    }
}

/// Edge: test-literal sessions (Go's zero `configEnabled`) advertise no
/// configuration and reject every option.
#[tokio::test]
async fn disabled_configuration_rejects_options() {
    let fx = LoadFixture::new(Arc::new(CommandRuntime::default()), None);
    assert_eq!(
        fx.s.configuration(&Context::background()),
        SessionConfiguration::default()
    );
    let err = fx
        .agent
        .set_session_mode(Context::background(), mode_request(&fx.s.id, "strict"))
        .await
        .unwrap_err();
    assert_eq!(err.code, -32602, "{err}");
}

/// Go `NewSession` (agent.go:532-546): the workspace is validated before
/// any construction — relative, missing and non-directory cwds and
/// relative additional directories are -32602; a valid request records
/// the normalized additional directories.
#[tokio::test]
async fn new_session_validates_workspace() {
    let (agent, _capture) = configuration_agent(Arc::new(InMemorySessionStore::new()), None).await;
    let wd = tempfile::tempdir().unwrap();
    let file = wd.path().join("file.txt");
    std::fs::write(&file, "x").unwrap();
    let extra = tempfile::tempdir().unwrap();
    let request = |cwd: String, dirs: Vec<String>| NewSessionRequest {
        cwd,
        additional_directories: dirs,
        mcp_servers: Some(Vec::new()),
        ..Default::default()
    };
    for (cwd, dirs) in [
        (path_str(&wd) + "/missing", Vec::new()),
        (file.to_str().unwrap().to_string(), Vec::new()),
        (path_str(&wd), vec!["relative".to_string()]),
        (path_str(&wd), vec![path_str(&wd) + "/missing"]),
    ] {
        let err = SdkAgent::new_session(&*agent, Context::background(), request(cwd.clone(), dirs))
            .await
            .unwrap_err();
        assert_eq!(err.code, -32602, "{cwd}: {err}");
    }
    assert!(agent.sessions.lock().unwrap().is_empty());
    let created = SdkAgent::new_session(
        &*agent,
        Context::background(),
        request(path_str(&wd), vec![path_str(&extra), path_str(&extra)]),
    )
    .await
    .expect("valid session");
    let s = agent.get_session(&created.session_id).unwrap();
    assert_eq!(*s.additional_dirs.lock().unwrap(), vec![path_str(&extra)]);
}

/// Go `TestACPLogoutRetiresMCPAndDrainsForeground` (authentication_test.go),
/// core path: Logout closes the loaded sessions and blocks prompts and new
/// sessions until Authenticate succeeds.
#[tokio::test]
async fn logout_closes_sessions_and_blocks_work() {
    let (agent, _capture) = configuration_agent(Arc::new(InMemorySessionStore::new()), None).await;
    *agent.initialized.lock().unwrap() = true;
    let (created, wd) = create(&agent).await;
    agent
        .logout(Context::background(), LogoutRequest::default())
        .await
        .expect("logout");
    assert!(agent.sessions.lock().unwrap().is_empty());
    let err = agent
        .prompt(
            Context::background(),
            prompt_request(&created.session_id, "hi"),
        )
        .await
        .unwrap_err();
    assert_eq!(err.code, -32000, "{err}");
    let err = SdkAgent::new_session(
        &*agent,
        Context::background(),
        NewSessionRequest {
            cwd: path_str(&wd),
            mcp_servers: Some(Vec::new()),
            ..Default::default()
        },
    )
    .await
    .unwrap_err();
    assert_eq!(err.code, -32000, "{err}");
}
