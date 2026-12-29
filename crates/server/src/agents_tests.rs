//! Ports of `agents_test.go` (agentsAPIEntry ×4), `agent_source_errors_test.go`
//! (typed errors + HTTP status, the rows reachable without a team loader;
//! GetAgentsSkipsUnavailableSources) and the model-picker cases of
//! `session_models_test.go`.

use std::sync::Arc;

use async_trait::async_trait;
use axum::http::StatusCode;
use ruagent_config::latest::{AgentConfig, Agents, Config};
use ruagent_configload::config::{new_bytes_source, Source, Sources};
use ruagent_configload::error::{Error as LoadError, Result as LoadResult};
use ruagent_core::Context;
use ruagent_runtime::runtime::modelcatalog::ModelChoice;
use ruagent_runtime::session::store::{InMemorySessionStore, Store};
use ruagent_runtime::session::Session;
use serde_json::{json, Value};

use crate::routes::Server;
use crate::session_manager::{agents_api_entry, is_session_error, SessionError};
use crate::test_support::*;

fn agent(name: &str, description: &str) -> AgentConfig {
    AgentConfig {
        name: name.into(),
        description: description.into(),
        ..AgentConfig::default()
    }
}

fn config(agents: Vec<AgentConfig>) -> Config {
    let mut cfg = Config::default();
    cfg.agents = Agents(agents);
    cfg
}

/// Go TestAgentsAPIEntry_* (4 tests).
#[test]
fn agents_api_entry_cases() {
    // ZeroAgents: no panic, no entry.
    assert!(agents_api_entry("empty", &Config::default()).is_none());

    // SingleAndMultiAgent.
    let single = agents_api_entry("single", &config(vec![agent("root", "solo")])).unwrap();
    assert!(!single.multi);
    assert_eq!(single.description, "solo");
    let multi = agents_api_entry(
        "multi",
        &config(vec![agent("root", "lead"), agent("helper", "")]),
    )
    .unwrap();
    assert!(multi.multi);
    assert_eq!(multi.description, "lead");

    // UsesRootAgentWhenItIsNotFirst.
    let team = config(vec![
        agent("helper", "helper description"),
        agent("root", "root description"),
    ]);
    let entry = agents_api_entry("team", &team).unwrap();
    assert!(entry.multi);
    assert_eq!(entry.description, "root description");

    // FallsBackToFirstAgentWhenRootIsAbsent.
    let team = config(vec![
        agent("helper", "first description"),
        agent("reviewer", "second description"),
    ]);
    assert_eq!(
        agents_api_entry("team", &team).unwrap().description,
        "first description"
    );
}

/// Go `mockSource`: a source whose read fails.
struct FailingSource {
    name: String,
    fetch_failed: bool,
}

#[async_trait]
impl Source for FailingSource {
    fn name(&self) -> String {
        self.name.clone()
    }
    fn parent_dir(&self) -> String {
        String::new()
    }
    async fn read(&self, _ctx: &Context) -> LoadResult<Vec<u8>> {
        if self.fetch_failed {
            Err(LoadError::SourceFetchFailed("load source".into()))
        } else {
            Err(LoadError::Message("invalid configuration".into()))
        }
    }
}

fn failing_sources() -> Sources {
    let mut sources = Sources::new();
    for (name, fetch_failed) in [("broken", true), ("invalid", false)] {
        sources.insert(
            name.to_string(),
            Arc::new(FailingSource {
                name: name.into(),
                fetch_failed,
            }),
        );
    }
    sources
}

/// Go TestAgentSourceErrorsAreTyped (LoadAgentConfig rows).
#[tokio::test]
async fn agent_source_errors_are_typed() {
    let sm = manager_with_sources(Arc::new(InMemorySessionStore::new()), failing_sources()).await;
    let ctx = Context::background();
    let err = sm.load_agent_config(&ctx, "missing").await.unwrap_err();
    assert!(is_session_error(&err, SessionError::AgentNotFound), "{err}");
    let err = sm.load_agent_config(&ctx, "broken").await.unwrap_err();
    assert!(
        is_session_error(&err, SessionError::AgentSourceUnavailable),
        "{err}"
    );
    let err = sm.load_agent_config(&ctx, "invalid").await.unwrap_err();
    assert!(
        !is_session_error(&err, SessionError::AgentSourceUnavailable),
        "{err}"
    );
}

/// Go TestAgentSourceHTTPStatus (rows reachable without a team loader:
/// config missing/unavailable/invalid, tool count + run missing).
#[tokio::test]
async fn agent_source_http_status() {
    let store = Arc::new(InMemorySessionStore::new());
    let sess = Session::new();
    store.add_session(&sess).await.unwrap();
    let sm = manager_with_sources(store, failing_sources()).await;
    let r = Server::new_with_manager(sm, String::new()).router();
    for (name, method, path, want) in [
        (
            "config missing",
            "GET",
            "/api/agents/missing".to_string(),
            StatusCode::NOT_FOUND,
        ),
        (
            "config unavailable",
            "GET",
            "/api/agents/broken".to_string(),
            StatusCode::BAD_GATEWAY,
        ),
        (
            "config invalid",
            "GET",
            "/api/agents/invalid".to_string(),
            StatusCode::INTERNAL_SERVER_ERROR,
        ),
        (
            "tool count missing",
            "GET",
            "/api/agents/missing/root/tools/count".to_string(),
            StatusCode::NOT_FOUND,
        ),
        (
            "run missing",
            "POST",
            format!("/api/sessions/{}/agent/missing", sess.id),
            StatusCode::NOT_FOUND,
        ),
    ] {
        let (status, body) = send(&r, json_request(method, &path, json!({"messages": []}))).await;
        assert_eq!(status, want, "{name}: {body}");
    }
}

/// Go TestGetAgentsSkipsUnavailableSources.
#[tokio::test]
async fn get_agents_skips_unavailable_sources() {
    let mut sources = failing_sources();
    sources.remove("invalid");
    sources.insert(
        "healthy".into(),
        new_bytes_source(
            "healthy",
            b"version: \"2\"\nagents:\n  root:\n    instruction: hi\n    model: openai/gpt-4o\n"
                .to_vec(),
        ),
    );
    let sm = manager_with_sources(Arc::new(InMemorySessionStore::new()), sources).await;
    let r = Server::new_with_manager(sm, String::new()).router();
    let (status, body) = send(&r, request("GET", "/api/agents")).await;
    assert_eq!(status, StatusCode::OK);
    assert!(body.contains(r#""name":"healthy""#), "{body}");
    assert!(!body.contains("broken"), "{body}");
}

fn choice(name: &str, r: &str, model: &str, is_default: bool) -> ModelChoice {
    ModelChoice {
        name: name.into(),
        r#ref: r.into(),
        provider: "openai".into(),
        model: model.into(),
        is_default,
        ..ModelChoice::default()
    }
}

async fn attached_with(
    sess: Session,
    rt: TestRuntime,
) -> (
    Arc<crate::session_manager::SessionManager>,
    Arc<InMemorySessionStore>,
    Arc<TestRuntime>,
) {
    let store = Arc::new(InMemorySessionStore::new());
    store.add_session(&sess).await.unwrap();
    let sm = manager(store.clone()).await;
    let rt = Arc::new(rt);
    let id = sess.id.clone();
    sm.attach_runtime(&Context::background(), &id, rt.clone(), shared(sess))
        .await;
    (sm, store, rt)
}

/// Go TestAttachedServer_GetSessionModels.
#[tokio::test]
async fn attached_server_get_session_models() {
    let mut sess = Session::new();
    sess.set_agent_model_override("root", "openai/gpt-4o");
    let id = sess.id.clone();
    let rt = TestRuntime {
        models: Some(vec![
            choice("default", "openai/gpt-4o-mini", "gpt-4o-mini", true),
            choice("custom", "openai/gpt-4o", "gpt-4o", false),
        ]),
        ..TestRuntime::default()
    };
    let (sm, _, _) = attached_with(sess, rt).await;
    let r = Server::new_with_manager(sm, String::new()).router();
    let (status, body) = send(&r, request("GET", &format!("/api/sessions/{id}/models"))).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let got: Value = serde_json::from_str(&body).unwrap();
    assert_eq!(got["agent"], "root");
    assert_eq!(got["current_model_ref"], "openai/gpt-4o");
    let models = got["models"].as_array().unwrap();
    assert_eq!(models.len(), 2);
    assert_eq!(models[0]["ref"], "openai/gpt-4o-mini");
    assert_eq!(models[0]["is_default"], true);
    assert!(
        models[0].get("is_current").is_none(),
        "default must not be current under an override"
    );
    assert_eq!(models[1]["ref"], "openai/gpt-4o");
    assert_eq!(models[1]["is_current"], true);
}

/// Go TestAttachedServer_GetSessionModels_NotSupported and
/// TestAttachedServer_ModelEndpoints_404WhenNotRunning.
#[tokio::test]
async fn attached_server_session_models_error_statuses() {
    let sess = Session::new();
    let id = sess.id.clone();
    let (sm, store, _) = attached_with(sess, TestRuntime::default()).await;
    let r = Server::new_with_manager(sm, String::new()).router();
    let (status, _) = send(&r, request("GET", &format!("/api/sessions/{id}/models"))).await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);

    let idle = Session::new();
    store.add_session(&idle).await.unwrap();
    let (status, _) = send(
        &r,
        request("GET", &format!("/api/sessions/{}/models", idle.id)),
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
}

/// Additive (Go SetSessionAgentModel contract): the override reaches the
/// runtime, the live session and the store; "" clears it.
#[tokio::test]
async fn set_session_agent_model_persists_and_clears() {
    let sess = Session::new();
    let id = sess.id.clone();
    let rt = TestRuntime {
        models: Some(Vec::new()),
        ..TestRuntime::default()
    };
    let (sm, store, rt) = attached_with(sess, rt).await;
    let ctx = Context::background();
    let (agent, model) = sm
        .set_session_agent_model(&ctx, &id, "openai/gpt-4o")
        .await
        .unwrap();
    assert_eq!((agent.as_str(), model.as_str()), ("root", "openai/gpt-4o"));
    assert_eq!(
        rt.overrides.lock().unwrap().get("root").map(String::as_str),
        Some("openai/gpt-4o")
    );
    let stored = store.get_session(&id).await.unwrap();
    assert_eq!(stored.agent_model_override("root"), Some("openai/gpt-4o"));

    sm.set_session_agent_model(&ctx, &id, "").await.unwrap();
    assert!(rt.overrides.lock().unwrap().is_empty());
    assert_eq!(
        store
            .get_session(&id)
            .await
            .unwrap()
            .agent_model_override("root"),
        None
    );

    let err = sm
        .set_session_agent_model(&ctx, "nope", "x")
        .await
        .unwrap_err();
    assert!(is_session_error(&err, SessionError::SessionNotRunning));
}
