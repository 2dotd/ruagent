//! config YAML → model `Registry` (provider factory) → runtime `Agent` → stream.
//! Mirrors the Go path teamloader takes: `latest.ModelConfig` → `provider.New` →
//! `agent.WithModel`. The concrete provider is a fake registered under `openai`,
//! so no network is touched.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use futures::StreamExt;
use ruagent_config::latest::Config;
use ruagent_core::chat::{FinishReason, Message};
use ruagent_core::provider::{MessageStream, ModelId, Provider};
use ruagent_core::tools::Tool;
use ruagent_core::{Context, Result};
use ruagent_model::config::{environment, ModelConfig};
use ruagent_model::provider::contracts::{Config as BaseConfig, ModelProvider};
use ruagent_model::provider::options::{ModelOptions, Opt};
use ruagent_model::provider::{adapt, Factory, Registry};
use ruagent_runtime::agent::Agent;
use ruagent_runtime::testutil::{FakeProvider, StreamBuilder};

/// Provider client produced by the fake `openai` factory; streams a canned reply.
struct FakeClient {
    base: BaseConfig,
    inner: Arc<FakeProvider>,
}

#[async_trait]
impl Provider for FakeClient {
    fn id(&self) -> ModelId {
        ModelId::new(
            &self.base.model_config.provider,
            &self.base.model_config.model,
        )
    }
    async fn create_chat_completion_stream(
        &self,
        ctx: &Context,
        m: &[Message],
        t: &[Tool],
    ) -> Result<MessageStream> {
        self.inner.create_chat_completion_stream(ctx, m, t).await
    }
}

impl ModelProvider for FakeClient {
    fn base_config(&self) -> &BaseConfig {
        &self.base
    }
    fn as_any(&self) -> &dyn std::any::Any {
        self
    }
}

type Seen = Arc<Mutex<Vec<ModelConfig>>>;

fn registry(seen: Seen) -> Arc<Registry> {
    let f: Factory = adapt(
        move |_ctx: Context,
              cfg: ModelConfig,
              env: Arc<dyn environment::Provider>,
              _opts: Vec<Opt>| {
            let seen = seen.clone();
            async move {
                seen.lock().unwrap().push(cfg.clone());
                let inner = FakeProvider::with_stream(
                    "openai/fake",
                    StreamBuilder::new()
                        .add_content("hello ")
                        .add_content("world")
                        .add_stop_with_usage(3, 2),
                );
                Ok(FakeClient {
                    base: BaseConfig::new(cfg, ModelOptions::default(), env, ""),
                    inner,
                })
            }
        },
    );
    Registry::new(HashMap::from([("openai".to_string(), f)]))
}

const YAML: &str = r#"
agents:
  root:
    model: fast
    instruction: be helpful
models:
  fast:
    provider: openai
    model: gpt-5-mini
    max_tokens: 1000
"#;

fn model_from_yaml(name: &str) -> ModelConfig {
    let cfg: Config = serde_yaml::from_str(YAML).expect("latest config");
    let mut m: ModelConfig =
        serde_json::from_value(serde_json::to_value(&cfg.models[name]).unwrap()).unwrap();
    m.name = name.to_string();
    m
}

fn env() -> Arc<dyn environment::Provider> {
    Arc::new(environment::MapEnvProvider::new([(
        "OPENAI_API_KEY",
        "test",
    )]))
}

#[tokio::test]
async fn yaml_model_reaches_factory_and_streams_through_agent() {
    let seen: Seen = Default::default();
    let reg = registry(seen.clone());
    let model = reg
        .new_provider(
            &Context::background(),
            &model_from_yaml("fast"),
            env(),
            vec![],
        )
        .await
        .expect("provider");

    let got = seen.lock().unwrap().clone();
    assert_eq!(got.len(), 1, "factory called once");
    assert_eq!(
        (got[0].provider.as_str(), got[0].model.as_str()),
        ("openai", "gpt-5-mini")
    );
    assert_eq!(got[0].max_tokens, Some(1000));
    assert_eq!(model.base_config().model_config.model, "gpt-5-mini");

    let provider: Arc<dyn Provider> = model;
    let agent = Agent::builder("root", "be helpful")
        .with_model(provider)
        .build();
    let m = agent.model().expect("agent model");
    assert_eq!(m.id().to_string(), "openai/gpt-5-mini");

    let mut stream = m
        .create_chat_completion_stream(&Context::background(), &[], &[])
        .await
        .unwrap();
    let (mut text, mut finish) = (String::new(), None);
    while let Some(chunk) = stream.next().await {
        for c in chunk.unwrap().choices {
            text.push_str(&c.delta.content);
            finish = c.finish_reason.or(finish);
        }
    }
    assert_eq!(text, "hello world");
    assert_eq!(finish, Some(FinishReason::Stop));
}

#[tokio::test]
async fn unknown_provider_type_is_rejected() {
    let reg = registry(Default::default());
    let mut m = model_from_yaml("fast");
    m.provider = "no-such-provider".into();
    let err = match reg
        .new_provider(&Context::background(), &m, env(), vec![])
        .await
    {
        Ok(_) => panic!("expected error"),
        Err(e) => e.to_string(),
    };
    assert!(err.contains("unknown provider type"), "{err}");
}
