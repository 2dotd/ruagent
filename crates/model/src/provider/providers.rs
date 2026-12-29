//! Port of `pkg/model/provider/providers`: the built-in provider registry.
//! openai, anthropic, dmr, amazon-bedrock and google are registered; the
//! `google` type dispatches Vertex AI Model Garden configs (non-google
//! `publisher`) to the vertexai client and everything else to Gemini.

use std::collections::HashMap;
use std::sync::Arc;

use super::factory::{adapt, Factory, Registry};
use super::vertexai::modelgarden;
use super::{anthropic, bedrock, dmr, gemini, openai};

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
    m.insert("google".into(), google());
    m
}

/// Go `NewDefaultRegistry`.
pub fn new_default_registry() -> Arc<Registry> {
    Registry::new(default_factories())
}

/// Go `Google`: Gemini models through the Gemini API, or Vertex AI Model
/// Garden when the config asks for it.
pub fn google() -> Factory {
    google_factory_with(adapt(gemini::new_client), adapt(modelgarden::new_client))
}

/// Go `googleFactoryWith` (factory_compat_test.go): the dispatch behind
/// [`google`], with injectable inner factories.
pub fn google_factory_with(gemini: Factory, vertex: Factory) -> Factory {
    Arc::new(move |ctx, cfg, env, opts| {
        if modelgarden::is_model_garden_config(Some(&cfg)) {
            vertex(ctx, cfg, env, opts)
        } else {
            gemini(ctx, cfg, env, opts)
        }
    })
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

    #[test]
    fn registers_google_type() {
        assert!(new_default_registry().has("google"));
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
    async fn builds_google_client_through_registry() {
        let mut cfg = ModelConfig::new("google", "gemini-test");
        cfg.base_url = "http://127.0.0.1:1".into();
        let env = Arc::new(MapEnvProvider::new([("GOOGLE_API_KEY", "k")]));
        let p = new_default_registry()
            .new_provider(&Context::background(), &cfg, env, vec![])
            .await
            .unwrap();
        assert_eq!(p.id().to_string(), "google/gemini-test");
        assert!(p.as_any().downcast_ref::<gemini::Client>().is_some());
        // The Developer API surface exposes embeddings and reranking.
        assert!(p.as_embedding().is_some());
        assert!(p.as_batch_embedding().is_some());
        assert!(p.as_reranking().is_some());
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

/// Port of `pkg/model/provider/google_factory_test.go` (5 funcs).
#[cfg(test)]
mod google_factory_tests {
    use super::*;
    use crate::config::environment::{self, MapEnvProvider};
    use crate::config::{ModelConfig, ModelConfigExt};
    use crate::provider::contracts::{Config, ModelProvider};
    use crate::provider::options;
    use futures::FutureExt;
    use ruagent_core::chat::Message;
    use ruagent_core::provider::{MessageStream, ModelId, Provider};
    use ruagent_core::tools::Tool;
    use ruagent_core::{Context, Error, Result};
    use serde_json::json;

    /// Go `fakeProvider`: identifies which inner factory built it.
    struct FakeProvider {
        id: ModelId,
        config: Config,
    }

    #[async_trait::async_trait]
    impl Provider for FakeProvider {
        fn id(&self) -> ModelId {
            self.id.clone()
        }
        async fn create_chat_completion_stream(
            &self,
            _: &Context,
            _: &[Message],
            _: &[Tool],
        ) -> Result<MessageStream> {
            Err(Error::Provider("fake".into()))
        }
    }

    impl ModelProvider for FakeProvider {
        fn base_config(&self) -> &Config {
            &self.config
        }
        fn as_any(&self) -> &dyn std::any::Any {
            self
        }
    }

    /// Go `tagFactory`.
    fn tag_factory(tag: &'static str) -> Factory {
        Arc::new(move |_, cfg, env, opts| {
            async move {
                Ok(Box::new(FakeProvider {
                    id: ModelId::new("test", tag),
                    config: Config::new(cfg, options::apply(&opts), env, ""),
                }) as Box<dyn ModelProvider>)
            }
            .boxed()
        })
    }

    fn failing_factory(message: &'static str) -> Factory {
        Arc::new(move |_, _, _, _| async move { Err(Error::Provider(message.into())) }.boxed())
    }

    fn forbidden_factory(reason: &'static str) -> Factory {
        Arc::new(move |_, _, _, _| panic!("{reason}"))
    }

    /// Go `environment.NewNoEnvProvider`.
    fn no_env() -> Arc<dyn environment::Provider> {
        Arc::new(MapEnvProvider::default())
    }

    fn with_publisher(model: &str, publisher: &str) -> ModelConfig {
        let mut cfg = ModelConfig::new("google", model);
        cfg.provider_opts
            .insert("publisher".into(), json!(publisher));
        cfg
    }

    async fn dispatch(factory: Factory, cfg: ModelConfig) -> Result<Box<dyn ModelProvider>> {
        factory(Context::background(), cfg, no_env(), vec![]).await
    }

    fn tag_of(p: &dyn ModelProvider) -> String {
        p.as_any()
            .downcast_ref::<FakeProvider>()
            .expect("fake provider")
            .id
            .model
            .clone()
    }

    /// Go `TestGoogleFactory_RoutesGeminiByDefault`.
    #[tokio::test]
    async fn google_factory_routes_gemini_by_default() {
        let factory = google_factory_with(
            tag_factory("gemini"),
            forbidden_factory("vertex factory should not be called for plain Gemini config"),
        );
        let p = dispatch(factory, ModelConfig::new("google", "gemini-2.5-flash"))
            .await
            .unwrap();
        assert_eq!(tag_of(p.as_ref()), "gemini");
    }

    /// Go `TestGoogleFactory_RoutesGeminiWhenPublisherIsGoogle`.
    #[tokio::test]
    async fn google_factory_routes_gemini_when_publisher_is_google() {
        let factory = google_factory_with(
            tag_factory("gemini"),
            forbidden_factory("vertex factory must not be called when publisher=google"),
        );
        let p = dispatch(factory, with_publisher("gemini-2.5-flash", "google"))
            .await
            .unwrap();
        assert_eq!(tag_of(p.as_ref()), "gemini");
    }

    /// Go `TestGoogleFactory_RoutesVertexForModelGarden`.
    #[tokio::test]
    async fn google_factory_routes_vertex_for_model_garden() {
        let factory = google_factory_with(
            forbidden_factory("gemini factory must not be called for Model Garden config"),
            tag_factory("vertex"),
        );
        let p = dispatch(
            factory,
            with_publisher("claude-3-5-sonnet@20240620", "anthropic"),
        )
        .await
        .unwrap();
        assert_eq!(tag_of(p.as_ref()), "vertex");
    }

    /// Go `TestGoogleFactory_PropagatesGeminiError`.
    #[tokio::test]
    async fn google_factory_propagates_gemini_error() {
        let factory = google_factory_with(failing_factory("gemini-fail"), tag_factory("vertex"));
        let err = dispatch(factory, ModelConfig::new("google", "gemini-2.5-flash"))
            .await
            .err()
            .expect("gemini error");
        assert_eq!(err.to_string(), "provider: gemini-fail");
    }

    /// Go `TestGoogleFactory_PropagatesVertexError`.
    #[tokio::test]
    async fn google_factory_propagates_vertex_error() {
        let factory = google_factory_with(tag_factory("gemini"), failing_factory("vertex-fail"));
        let err = dispatch(
            factory,
            with_publisher("claude-3-5-sonnet@20240620", "anthropic"),
        )
        .await
        .err()
        .expect("vertex error");
        assert_eq!(err.to_string(), "provider: vertex-fail");
    }

    /// The default registry's google entry dispatches a Model Garden config
    /// to the vertexai client (Go `DefaultFactories` wires `Google`).
    #[tokio::test]
    async fn default_registry_google_routes_model_garden_to_vertexai() {
        let mut cfg = with_publisher("claude-sonnet-4-6", "anthropic");
        cfg.provider_opts
            .insert("project".into(), json!("test-project"));
        cfg.provider_opts
            .insert("location".into(), json!("us-east5"));
        let token: options::TokenSource =
            Arc::new(|_| Box::pin(async { Ok::<_, String>("test-token".to_owned()) }));
        let p = new_default_registry()
            .new_provider(
                &Context::background(),
                &cfg,
                no_env(),
                vec![options::with_token_source(token)],
            )
            .await
            .unwrap();
        assert!(p.as_any().downcast_ref::<modelgarden::Client>().is_some());
    }
}
