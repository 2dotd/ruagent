//! Key paths of the model switcher: configured-name override, clear,
//! thinking selection over the effective config.

use futures::FutureExt;
use ruagent_core::provider::MessageStream;
use ruagent_core::provider::ModelId;
use ruagent_model::provider::contracts::{Config, ModelProvider};
use ruagent_model::provider::factory::Factory;

use super::*;
use crate::testutil::FakeProvider;

/// A registry-built provider (the factory contract needs `ModelProvider`).
struct Built {
    config: Config,
}

#[async_trait::async_trait]
impl Provider for Built {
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
        _: &[ruagent_core::tools::Tool],
    ) -> Result<MessageStream> {
        Err(err("not used"))
    }
}

impl ModelProvider for Built {
    fn base_config(&self) -> &Config {
        &self.config
    }
    fn as_any(&self) -> &dyn std::any::Any {
        self
    }
}

fn cfg(name: &str, provider: &str, model: &str) -> ModelConfig {
    ModelConfig {
        name: name.into(),
        provider: provider.into(),
        model: model.into(),
        ..Default::default()
    }
}

fn switcher() -> Arc<ModelSwitcher> {
    let root = Agent::builder("root", "test")
        .with_model(FakeProvider::with_stream(
            "openai/gpt-5",
            crate::testutil::StreamBuilder::new(),
        ))
        .build();
    let team = Arc::new(Team::new(vec![root]));
    let factory: Factory = Arc::new(|_ctx, cfg, env, opts| {
        async move {
            let m = options::apply(&opts);
            Ok(Box::new(Built {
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
        ("default".to_string(), cfg("", "openai", "gpt-5")),
        (
            "alternative".to_string(),
            cfg("", "anthropic", "claude-sonnet-4-0"),
        ),
    ]
    .into_iter()
    .collect();
    ModelSwitcher::new(
        team,
        ModelSwitcherConfig {
            models,
            providers: BTreeMap::new(),
            provider_registry: registry,
            agent_default_models: [("root".to_string(), "default".to_string())].into(),
            env_provider: Arc::new(ruagent_platform::environment::NoEnvProvider),
            encrypted_config: String::new(),
            models_gateway: String::new(),
        },
    )
}

#[tokio::test]
async fn set_and_clear_configured_model() {
    let s = switcher();
    let ctx = Context::background();
    assert_eq!(s.effective_configs("root").unwrap()[0].model, "gpt-5");
    s.set_agent_model(&ctx, "root", "alternative")
        .await
        .unwrap();
    let root = s.team.agent("root").unwrap();
    assert!(root.has_model_override());
    assert_eq!(root.effective_models()[0].id().model, "claude-sonnet-4-0");
    let configs = s.effective_configs("root").unwrap();
    assert_eq!(configs[0].name, "alternative");
    s.set_agent_model(&ctx, "root", "").await.unwrap();
    assert!(!root.has_model_override());
    assert!(s.set_agent_model(&ctx, "root", "not a ref").await.is_err());
}

#[tokio::test]
async fn thinking_levels_follow_the_effective_model() {
    let s = switcher();
    let ctx = Context::background();
    s.set_agent_model(&ctx, "root", "alternative")
        .await
        .unwrap();
    let (levels, current) = s.agent_thinking_configuration("root");
    assert!(!levels.is_empty());
    assert_eq!(current, None);
    let level = levels[levels.len() - 1];
    s.set_agent_thinking_level(&ctx, "root", level)
        .await
        .unwrap();
    let (_, current) = s.agent_thinking_configuration("root");
    assert_eq!(current, Some(level));
    // An override installed by someone else is unknown.
    s.team
        .agent("root")
        .unwrap()
        .set_model_override(vec![FakeProvider::with_stream(
            "x/y",
            crate::testutil::StreamBuilder::new(),
        )]);
    assert!(s.effective_configs("root").is_none());
}
