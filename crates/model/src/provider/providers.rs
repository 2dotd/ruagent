//! Port of `pkg/model/provider/providers`: the built-in provider registry.
//! openai, anthropic, dmr and amazon-bedrock are registered; google is
//! added as its client lands.

use std::collections::HashMap;
use std::sync::Arc;

use super::factory::{adapt, Factory, Registry};
use super::{anthropic, bedrock, dmr, openai};

/// Go `DefaultFactories`.
pub fn default_factories() -> HashMap<String, Factory> {
    let openai_factory = adapt(openai::new_client);
    let mut m: HashMap<String, Factory> = ["openai", "openai_chatcompletions", "openai_responses"]
        .into_iter()
        .map(|k| (k.to_owned(), openai_factory.clone()))
        .collect();
    m.insert("anthropic".into(), adapt(anthropic::new_client));
    m.insert("dmr".into(), adapt(dmr::new_client));
    m.insert("amazon-bedrock".into(), adapt(bedrock::new_client));
    m
}

/// Go `NewDefaultRegistry`.
pub fn new_default_registry() -> Arc<Registry> {
    Registry::new(default_factories())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::environment::MapEnvProvider;
    use crate::config::{ModelConfig, ModelConfigExt};
    use ruagent_core::Context;

    #[test]
    fn registers_openai_types() {
        let r = new_default_registry();
        for t in ["openai", "openai_chatcompletions", "openai_responses"] {
            assert!(r.has(t), "{t}");
        }
    }

    #[test]
    fn registers_dmr_type() {
        assert!(new_default_registry().has("dmr"));
    }

    #[tokio::test]
    async fn builds_openai_client_through_registry() {
        let mut cfg = ModelConfig::new("openai", "gpt-4o");
        cfg.base_url = "http://127.0.0.1:1/v1".into();
        let env = Arc::new(MapEnvProvider::new([("OPENAI_API_KEY", "sk")]));
        let p = new_default_registry()
            .new_provider(&Context::background(), &cfg, env, vec![])
            .await
            .unwrap();
        assert_eq!(p.id().to_string(), "openai/gpt-4o");
        assert!(p.as_any().downcast_ref::<openai::Client>().is_some());
    }

    #[tokio::test]
    async fn builds_bedrock_client_through_registry() {
        let cfg = ModelConfig::new("amazon-bedrock", "anthropic.claude-sonnet-4-6");
        let env = Arc::new(MapEnvProvider::new([("AWS_BEARER_TOKEN_BEDROCK", "tk")]));
        let p = new_default_registry()
            .new_provider(&Context::background(), &cfg, env, vec![])
            .await
            .unwrap();
        assert_eq!(
            p.id().to_string(),
            "amazon-bedrock/anthropic.claude-sonnet-4-6"
        );
        assert!(p.as_any().downcast_ref::<bedrock::Client>().is_some());
    }
}
