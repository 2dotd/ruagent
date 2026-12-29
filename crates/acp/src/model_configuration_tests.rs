//! Key paths of the `model` / `thought_level` selectors (Go
//! configuration_test.go `TestSessionConfigurationPersistenceAndReasoning`,
//! `TestSessionConfigurationStalePersistedModelFailsColdLoad`). A child of
//! `load_tests` to share its fixtures.

use std::collections::BTreeMap;

use futures::FutureExt;
use ruagent_config::latest::{ModelConfig, ThinkingBudget};
use ruagent_core::provider::{MessageStream, ModelId, Provider};
use ruagent_model::provider::contracts::{Config, ModelProvider};
use ruagent_model::provider::factory::{Factory, Registry};
use ruagent_model::provider::options;

use super::*;

/// Go `configurationProvider`: never called for a model turn.
struct ConfigurationProvider {
    config: Config,
}

#[async_trait]
impl Provider for ConfigurationProvider {
    fn id(&self) -> ModelId {
        ModelId::new(
            &self.config.model_config.provider,
            &self.config.model_config.model,
        )
    }
    async fn create_chat_completion_stream(
        &self,
        _: &Context,
        _: &[ruagent_core::chat::Message],
        _: &[Tool],
    ) -> ruagent_core::Result<MessageStream> {
        Err(ruagent_core::Error::Other(anyhow::anyhow!(
            "configuration must not call model"
        )))
    }
}

impl ModelProvider for ConfigurationProvider {
    fn base_config(&self) -> &Config {
        &self.config
    }
    fn as_any(&self) -> &dyn std::any::Any {
        self
    }
}

fn model(provider: &str, model: &str, budget: Option<&str>) -> ModelConfig {
    ModelConfig {
        provider: provider.into(),
        model: model.into(),
        max_tokens: Some(100),
        thinking_budget: budget.map(|effort| ThinkingBudget {
            effort: effort.into(),
            tokens: 0,
        }),
        ..Default::default()
    }
}

/// Go `newConfigurationAgent` (configuration_test.go:42), over the
/// in-memory store.
fn model_load_result() -> LoadResult {
    let factory: Factory = Arc::new(|_ctx, cfg, env, opts| {
        async move {
            let m = options::apply(&opts);
            Ok(Box::new(ConfigurationProvider {
                config: Config::new(cfg, m, env, ""),
            }) as Box<dyn ModelProvider>)
        }
        .boxed()
    });
    let registry = Registry::new(
        [
            ("openai".to_string(), factory.clone()),
            ("anthropic".to_string(), factory),
        ]
        .into_iter()
        .collect(),
    );
    let models: BTreeMap<String, ModelConfig> = [
        ("default".to_string(), model("openai", "gpt-5", None)),
        (
            "alternative".to_string(),
            model("anthropic", "claude-sonnet-4-0", Some("adaptive")),
        ),
    ]
    .into();
    let root = RuntimeAgent::builder("root", "test")
        .with_model(FakeProvider::with_stream(
            "openai/gpt-5",
            StreamBuilder::new(),
        ))
        .build();
    let mut lr = team_load_result(Arc::new(Team::new(vec![root])));
    lr.models = models;
    lr.provider_registry = registry;
    lr.agent_default_models = [("root".to_string(), "default".to_string())].into();
    lr
}

fn value_of(options: &[SessionConfigOption], id: &str) -> String {
    options
        .iter()
        .find_map(|o| match o {
            SessionConfigOption::Select(s) if s.id == id => Some(s.current_value.clone()),
            _ => None,
        })
        .unwrap_or_else(|| panic!("option {id} absent"))
}

fn set(sid: &str, id: &str, value: &str) -> SetSessionConfigOptionRequest {
    SetSessionConfigOptionRequest::ValueId(SetSessionConfigOptionValueId {
        meta: None,
        config_id: id.into(),
        session_id: sid.into(),
        value: value.into(),
    })
}

fn agent_with_models(store: Arc<dyn Store>) -> Arc<Agent> {
    let (agent, slot) = new_agent(store);
    *slot.lock().unwrap() = Arc::new(|| Ok(model_load_result()));
    agent.bind_self();
    agent
}

/// Go `TestSessionConfigurationPersistenceAndReasoning`: model and
/// reasoning choices, kept by an active resume and restored on cold load.
#[tokio::test]
async fn model_and_reasoning_selection_persist() {
    let store: Arc<dyn Store> = Arc::new(InMemorySessionStore::new());
    let agent = agent_with_models(Arc::clone(&store));
    let _capture = capture_replay(&agent, None);
    let wd = tempfile::tempdir().unwrap();
    let created = agent
        .new_session(&Context::background(), path_str(&wd))
        .await
        .unwrap();
    let sid = created.session_id.clone();
    assert_eq!(value_of(&created.config_options, "model"), "default");
    assert_eq!(
        value_of(&created.config_options, "thought_level"),
        "default"
    );

    let response = agent
        .set_session_config_option(
            Context::background(),
            set(&sid, "model", "model:alternative"),
        )
        .await
        .expect("model switch");
    assert_eq!(
        value_of(&response.config_options, "model"),
        "model:alternative"
    );
    assert_eq!(
        value_of(&response.config_options, "thought_level"),
        "default",
        "adaptive is not a level"
    );
    let response = agent
        .set_session_config_option(Context::background(), set(&sid, "thought_level", "high"))
        .await
        .expect("reasoning");
    assert_eq!(value_of(&response.config_options, "thought_level"), "high");
    assert_eq!(
        value_of(&response.config_options, "model"),
        "model:alternative"
    );

    let resumed = agent
        .resume_session(
            Context::background(),
            ResumeSessionRequest {
                meta: None,
                additional_directories: Vec::new(),
                cwd: path_str(&wd),
                mcp_servers: Vec::new(),
                session_id: sid.clone(),
            },
        )
        .await
        .unwrap();
    assert_eq!(value_of(&resumed.config_options, "thought_level"), "high");

    close_session(&agent, &sid).await.unwrap();
    let loaded = agent
        .load_session(
            Context::background(),
            LoadSessionRequest {
                meta: None,
                additional_directories: Vec::new(),
                cwd: path_str(&wd),
                mcp_servers: Some(Vec::new()),
                session_id: sid.clone(),
            },
        )
        .await
        .unwrap();
    assert_eq!(
        value_of(&loaded.config_options, "model"),
        "model:alternative"
    );
    assert_eq!(value_of(&loaded.config_options, "thought_level"), "default");

    let err = agent
        .set_session_config_option(
            Context::background(),
            set(&sid, "thought_level", "nonsense"),
        )
        .await
        .unwrap_err();
    assert_eq!(err.code, -32602);
    agent.stop(&Context::background()).await.unwrap();
}

/// Go `TestSessionConfigurationStalePersistedModelFailsColdLoad`.
#[tokio::test]
async fn stale_persisted_model_fails_cold_load() {
    let store: Arc<dyn Store> = Arc::new(InMemorySessionStore::new());
    let agent = agent_with_models(Arc::clone(&store));
    let wd = tempfile::tempdir().unwrap();
    let created = agent
        .new_session(&Context::background(), path_str(&wd))
        .await
        .unwrap();
    let sid = created.session_id;
    close_session(&agent, &sid).await.unwrap();
    let mut stored = store.get_session(&sid).await.unwrap();
    stored.set_agent_model_override("root", "missing-configured-model");
    store.update_session(&stored).await.unwrap();
    let err = agent
        .load_session(
            Context::background(),
            LoadSessionRequest {
                meta: None,
                additional_directories: Vec::new(),
                cwd: path_str(&wd),
                mcp_servers: Some(Vec::new()),
                session_id: sid,
            },
        )
        .await
        .unwrap_err();
    assert!(
        err.to_string().contains("restoring model override"),
        "{err}"
    );
    assert!(agent.sessions.lock().unwrap().is_empty());
}
