//! Port of `pkg/model/provider/factory.go`: explicit factory registry.

use std::collections::HashMap;
use std::future::Future;
use std::sync::Arc;

use futures::future::BoxFuture;
use futures::FutureExt;
use ruagent_core::{Context, Error, Result};

use crate::config::{
    budget_is_disabled, environment, has_custom_base_url, ModelConfig, ThinkingBudget,
};
use crate::provider::contracts::{ModelProvider, RebuildProviderFn};
use crate::provider::defaults::{
    apply_provider_defaults, expand_model_config_env, is_openai_vendor, resolve_provider_type,
};
use crate::provider::options::{self, Opt};

/// Go `provider.Factory`. Arguments are owned so factories can be `'static` futures.
pub type Factory = Arc<
    dyn Fn(
            Context,
            ModelConfig,
            Arc<dyn environment::Provider>,
            Vec<Opt>,
        ) -> BoxFuture<'static, Result<Box<dyn ModelProvider>>>
        + Send
        + Sync,
>;

/// Go `provider.Adapt`: turns an async constructor into a [`Factory`].
pub fn adapt<P, F, Fut>(new_client: F) -> Factory
where
    P: ModelProvider + 'static,
    F: Fn(Context, ModelConfig, Arc<dyn environment::Provider>, Vec<Opt>) -> Fut
        + Send
        + Sync
        + 'static,
    Fut: Future<Output = Result<P>> + Send + 'static,
{
    Arc::new(move |ctx, cfg, env, opts| {
        new_client(ctx, cfg, env, opts)
            .map(|r| r.map(|p| Box::new(p) as Box<dyn ModelProvider>))
            .boxed()
    })
}

#[derive(Clone, Default)]
pub struct Registry {
    factories: HashMap<String, Factory>,
}

pub fn unknown_provider_error(provider_type: &str) -> Error {
    Error::Provider(format!("unknown provider type {provider_type:?} (register it with provider.NewRegistry or use providers.NewDefaultRegistry)"))
}

impl Registry {
    pub fn new(factories: HashMap<String, Factory>) -> Arc<Self> {
        Arc::new(Self { factories })
    }

    pub fn empty() -> Arc<Self> {
        Self::new(HashMap::new())
    }

    /// `openai_*` protocol variants fall back to the `openai` factory.
    fn factory(&self, provider_type: &str) -> Option<&Factory> {
        self.factories.get(provider_type).or_else(|| {
            provider_type
                .starts_with("openai_")
                .then(|| self.factories.get("openai"))
                .flatten()
        })
    }

    pub fn has(&self, provider_type: &str) -> bool {
        self.factory(provider_type).is_some()
    }

    pub fn types(&self) -> Vec<String> {
        let mut v: Vec<_> = self.factories.keys().cloned().collect();
        v.sort();
        v
    }

    pub async fn new_provider(
        self: &Arc<Self>,
        ctx: &Context,
        cfg: &ModelConfig,
        env: Arc<dyn environment::Provider>,
        opts: Vec<Opt>,
    ) -> Result<Arc<dyn ModelProvider>> {
        self.new_with_models(ctx, cfg, None, env, opts).await
    }

    pub async fn new_with_models(
        self: &Arc<Self>,
        ctx: &Context,
        cfg: &ModelConfig,
        models: Option<&HashMap<String, ModelConfig>>,
        env: Arc<dyn environment::Provider>,
        opts: Vec<Opt>,
    ) -> Result<Arc<dyn ModelProvider>> {
        tracing::debug!(r#type = %cfg.provider, model = %cfg.model, "Creating model provider");
        if !cfg.routing.is_empty() {
            let _ = models;
            // Rule-based router (pkg/model/provider/rulebased) lands in wave 4.
            return Err(Error::Provider(format!(
                "model {}/{}: routing rules are not supported yet",
                cfg.provider, cfg.model
            )));
        }
        let mut p = self
            .create_direct_provider(ctx, cfg, env.clone(), opts)
            .await?;
        self.attach_rebuilder(p.as_mut(), env);
        Ok(Arc::from(p))
    }

    pub(crate) async fn create_direct_provider(
        &self,
        ctx: &Context,
        cfg: &ModelConfig,
        env: Arc<dyn environment::Provider>,
        mut opts: Vec<Opt>,
    ) -> Result<Box<dyn ModelProvider>> {
        let global = options::apply(&opts);
        // Explicit off is captured before defaults normalise it to nil; model settings win.
        let budget = cfg.thinking_budget.clone().or_else(|| {
            global
                .providers()
                .and_then(|p| p.get(&cfg.provider))
                .and_then(|p| p.thinking_budget.clone())
        });
        let no_thinking = global.no_thinking() || budget_is_disabled(budget.as_ref());

        let mut construction = cfg.clone();
        if global.no_thinking() {
            construction.thinking_budget = Some(ThinkingBudget::effort("none"));
        }
        if global.max_tokens_inheritable() && global.max_tokens() != 0 {
            construction.max_tokens = Some(global.max_tokens());
        }
        if no_thinking && !global.no_thinking() {
            opts.push(options::with_no_thinking());
        }

        let mut enhanced = apply_provider_defaults(&construction, global.providers());
        expand_model_config_env(&mut enhanced, env.as_ref())
            .await
            .map_err(Error::Config)?;
        // Trusted internal state; provider_opts must never spoof it.
        opts.push(options::with_openai_vendor(is_openai_vendor(&enhanced)));

        // Checked on the pre-defaults cfg so alias default base URLs don't count.
        let bypass = enhanced.bypass_models_gateway || has_custom_base_url(cfg, global.providers());
        if bypass && !global.gateway().is_empty() {
            tracing::debug!(provider = %enhanced.provider, model = %enhanced.model, "Bypassing models gateway for model");
            opts.push(options::with_gateway(""));
        }

        let provider_type = resolve_provider_type(&enhanced);
        let Some(factory) = self.factory(&provider_type) else {
            tracing::error!(r#type = %provider_type, "Unknown provider type");
            return Err(unknown_provider_error(&provider_type));
        };
        let mut p = factory(ctx.clone(), enhanced, env, opts).await?;
        p.set_dispatch_config(construction);
        // Instrumentation wrapper (instrument.go) lands in wave 4.
        Ok(p)
    }

    fn attach_rebuilder(
        self: &Arc<Self>,
        p: &mut dyn ModelProvider,
        env: Arc<dyn environment::Provider>,
    ) {
        let registry = Arc::clone(self);
        let rebuild: RebuildProviderFn = Arc::new(move |ctx, cfg, opts| {
            let registry = registry.clone();
            let env = env.clone();
            async move { registry.new_with_models(&ctx, &cfg, None, env, opts).await }.boxed()
        });
        p.set_provider_rebuilder(rebuild);
    }
}

/// Port of `ServedBy`/`ContextWindowResolver` are wave 4; `Registry::new_provider` on a
/// `None` registry is impossible in Rust, so Go's "provider registry is required" check is not needed.
#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::config::environment::MapEnvProvider;
    use crate::config::ModelConfigExt;
    use crate::config::{ProviderConfig, Providers};
    use crate::provider::contracts::Config;
    use crate::provider::options::ModelOptions;
    use ruagent_core::chat::Message;
    use ruagent_core::provider::{MessageStream, ModelId, Provider};
    use ruagent_core::tools::Tool;
    use std::sync::Mutex;

    pub(crate) struct FakeProvider {
        pub id: ModelId,
        pub config: Config,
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
            Err(Error::Provider("not implemented".into()))
        }
    }

    impl ModelProvider for FakeProvider {
        fn base_config(&self) -> &Config {
            &self.config
        }
        fn set_dispatch_config(&mut self, cfg: ModelConfig) {
            self.config.dispatch_config = Some(cfg);
        }
        fn set_provider_rebuilder(&mut self, r: RebuildProviderFn) {
            self.config.rebuild_provider = Some(r);
        }
        fn as_any(&self) -> &dyn std::any::Any {
            self
        }
    }

    type Captured = Arc<Mutex<Option<(ModelConfig, ModelOptions)>>>;

    fn capture_factory(tag: &'static str, captured: Captured) -> Factory {
        Arc::new(move |_ctx, cfg, env, opts| {
            let captured = captured.clone();
            async move {
                let m = options::apply(&opts);
                *captured.lock().unwrap() = Some((cfg.clone(), m.clone()));
                Ok(Box::new(FakeProvider {
                    id: ModelId::new("test", tag),
                    config: Config::new(cfg, m, env, ""),
                }) as Box<dyn ModelProvider>)
            }
            .boxed()
        })
    }

    fn tag_factory(tag: &'static str) -> Factory {
        capture_factory(tag, Arc::default())
    }

    fn env() -> Arc<dyn environment::Provider> {
        Arc::new(MapEnvProvider::default())
    }

    fn mc(p: &str, m: &str) -> ModelConfig {
        ModelConfig::new(p, m)
    }

    fn with_api_type(mut m: ModelConfig, t: &str) -> ModelConfig {
        m.provider_opts.insert("api_type".into(), t.into());
        m
    }

    #[tokio::test]
    async fn empty_registry_cannot_construct_providers() {
        let r = Registry::empty();
        assert!(r.types().is_empty());
        let err = r
            .new_provider(
                &Context::background(),
                &mc("openai", "gpt-5"),
                env(),
                vec![],
            )
            .await
            .err()
            .unwrap();
        assert_eq!(
            err.to_string(),
            r#"provider: unknown provider type "openai" (register it with provider.NewRegistry or use providers.NewDefaultRegistry)"#
        );
    }

    #[tokio::test]
    async fn dispatch_by_type() {
        let r = Registry::new(
            [
                "openai",
                "openai_chatcompletions",
                "openai_responses",
                "anthropic",
                "google",
                "dmr",
                "amazon-bedrock",
            ]
            .into_iter()
            .map(|t| (t.to_string(), tag_factory(t)))
            .collect(),
        );
        for (cfg, want) in [
            (mc("openai", "gpt-4o"), "openai"),
            (
                with_api_type(mc("openai", "gpt-4o"), "openai_chatcompletions"),
                "openai_chatcompletions",
            ),
            (
                with_api_type(mc("openai", "gpt-5"), "openai_responses"),
                "openai_responses",
            ),
            (mc("anthropic", "claude-sonnet-4-0"), "anthropic"),
            (mc("google", "gemini-2.5-flash"), "google"),
            (mc("dmr", "ai/llama3.2"), "dmr"),
            (
                mc("amazon-bedrock", "anthropic.claude-3-sonnet"),
                "amazon-bedrock",
            ),
            (mc("mistral", "mistral-large-latest"), "openai"),
        ] {
            let p = r
                .new_provider(&Context::background(), &cfg, env(), vec![])
                .await
                .unwrap();
            assert_eq!(p.id().model, want, "{cfg:?}");
        }
    }

    #[tokio::test]
    async fn unknown_provider_type() {
        let r = Registry::new([("openai".to_string(), tag_factory("openai"))].into());
        let err = r
            .new_provider(
                &Context::background(),
                &mc("completely-unknown", "x"),
                env(),
                vec![],
            )
            .await
            .err()
            .unwrap()
            .to_string();
        assert!(
            err.contains("unknown provider type") && err.contains("completely-unknown"),
            "{err}"
        );
    }

    #[tokio::test]
    async fn factory_error_propagates() {
        let f: Factory =
            Arc::new(|_, _, _, _| async { Err(Error::Provider("boom".into())) }.boxed());
        let r = Registry::new([("openai".to_string(), f)].into());
        let err = r
            .new_provider(
                &Context::background(),
                &mc("openai", "gpt-4o"),
                env(),
                vec![],
            )
            .await
            .err()
            .unwrap();
        assert_eq!(err.to_string(), "provider: boom");
    }

    #[tokio::test]
    async fn applies_provider_defaults() {
        let cap: Captured = Arc::default();
        let r = Registry::new(
            [(
                "openai_chatcompletions".to_string(),
                capture_factory("captured", cap.clone()),
            )]
            .into(),
        );
        let mut custom = Providers::new();
        custom.insert(
            "my_gateway".into(),
            ProviderConfig {
                api_type: "openai_chatcompletions".into(),
                base_url: "https://api.gateway.example/v1".into(),
                token_key: "GW_TOKEN".into(),
                ..Default::default()
            },
        );
        r.new_provider(
            &Context::background(),
            &mc("my_gateway", "gpt-4o"),
            env(),
            vec![options::with_providers(custom)],
        )
        .await
        .unwrap();
        let (got, _) = cap.lock().unwrap().clone().unwrap();
        assert_eq!(got.base_url, "https://api.gateway.example/v1");
        assert_eq!(got.token_key, "GW_TOKEN");
        assert_eq!(got.opt_str("api_type"), Some("openai_chatcompletions"));
    }

    #[tokio::test]
    async fn bypass_models_gateway() {
        const GW: &str = "https://gateway.example.com";
        for (bypass, want) in [(true, ""), (false, GW)] {
            let cap: Captured = Arc::default();
            let r =
                Registry::new([("openai".to_string(), capture_factory("c", cap.clone()))].into());
            let mut cfg = mc("openai", "gpt-4o");
            cfg.bypass_models_gateway = bypass;
            r.new_provider(
                &Context::background(),
                &cfg,
                env(),
                vec![options::with_gateway(GW)],
            )
            .await
            .unwrap();
            assert_eq!(cap.lock().unwrap().as_ref().unwrap().1.gateway(), want);
        }
    }

    #[tokio::test]
    async fn custom_base_url_implies_gateway_bypass() {
        const GW: &str = "https://gateway.example.com";
        let mut custom = Providers::new();
        custom.insert(
            "my_endpoint".into(),
            ProviderConfig {
                api_type: "openai".into(),
                base_url: "https://llm.internal.example.com/v1".into(),
                token_key: "MY_TOKEN".into(),
                ..Default::default()
            },
        );
        custom.insert(
            "my_anthropic".into(),
            ProviderConfig {
                provider: "anthropic".into(),
                token_key: "MY_ANTHROPIC_KEY".into(),
                ..Default::default()
            },
        );
        let mut local = mc("openai", "gpt-4o");
        local.base_url = "http://localhost:8000/v1".into();
        for (name, cfg, want) in [
            ("model base_url", local, ""),
            ("custom provider base_url", mc("my_endpoint", "llama-3"), ""),
            (
                "custom provider without base_url",
                mc("my_anthropic", "claude-sonnet-5-5"),
                GW,
            ),
            (
                "alias default base_url",
                mc("mistral", "mistral-large-latest"),
                GW,
            ),
        ] {
            let cap: Captured = Arc::default();
            let r = Registry::new(
                [
                    ("openai".to_string(), capture_factory("c", cap.clone())),
                    ("anthropic".to_string(), capture_factory("c", cap.clone())),
                ]
                .into(),
            );
            r.new_provider(
                &Context::background(),
                &cfg,
                env(),
                vec![
                    options::with_gateway(GW),
                    options::with_providers(custom.clone()),
                ],
            )
            .await
            .unwrap();
            assert_eq!(
                cap.lock().unwrap().as_ref().unwrap().1.gateway(),
                want,
                "{name}"
            );
        }
    }

    #[tokio::test]
    async fn resolves_openai_vendor_option() {
        let mut custom = Providers::new();
        custom.insert(
            "my_openai".into(),
            ProviderConfig {
                api_type: "openai_chatcompletions".into(),
                base_url: "https://x/v1".into(),
                ..Default::default()
            },
        );
        custom.insert(
            "my_xai".into(),
            ProviderConfig {
                provider: "xai".into(),
                ..Default::default()
            },
        );
        for (cfg, want) in [
            (mc("openai", "gpt-5.6"), true),
            (mc("xai", "gpt-5.6"), false),
            (mc("my_openai", "gpt-5.6"), true),
            (mc("my_xai", "grok-4"), false),
            (mc("openrouter", "openai/gpt-5.6"), true),
            (
                with_api_type(mc("mistral", "gpt-5.6"), "openai_chatcompletions"),
                false,
            ),
        ] {
            let cap: Captured = Arc::default();
            let r =
                Registry::new([("openai".to_string(), capture_factory("c", cap.clone()))].into());
            r.new_provider(
                &Context::background(),
                &cfg,
                env(),
                vec![options::with_providers(custom.clone())],
            )
            .await
            .unwrap();
            assert_eq!(
                cap.lock().unwrap().as_ref().unwrap().1.openai_vendor(),
                want,
                "{cfg:?}"
            );
        }
    }

    #[tokio::test]
    async fn openai_protocol_variants_fall_back_to_openai() {
        let r = Registry::new([("openai".to_string(), tag_factory("openai"))].into());
        assert!(
            r.has("openai_chatcompletions") && r.has("openai_responses") && !r.has("anthropic")
        );
        let p = r
            .new_provider(
                &Context::background(),
                &with_api_type(mc("custom", "m"), "openai_responses"),
                env(),
                vec![],
            )
            .await
            .unwrap();
        assert_eq!(p.id().model, "openai");
    }

    #[tokio::test]
    async fn no_thinking_and_auxiliary_max_tokens_rewrite_construction_config() {
        let cap: Captured = Arc::default();
        let r =
            Registry::new([("anthropic".to_string(), capture_factory("c", cap.clone()))].into());
        let mut cfg = mc("anthropic", "claude-sonnet-5");
        cfg.thinking_budget = Some(ThinkingBudget::tokens(4096));
        cfg.max_tokens = Some(64000);
        let p = r
            .new_provider(
                &Context::background(),
                &cfg,
                env(),
                vec![
                    options::with_no_thinking(),
                    options::with_auxiliary_max_tokens(256),
                ],
            )
            .await
            .unwrap();
        let (got, m) = cap.lock().unwrap().clone().unwrap();
        assert_eq!(got.thinking_budget, None, "none sentinel normalised away");
        assert_eq!(got.max_tokens, Some(256));
        assert!(m.no_thinking());
        let dispatch = p.base_config().dispatch_config.clone().unwrap();
        assert_eq!(
            dispatch.thinking_budget,
            Some(ThinkingBudget::effort("none"))
        );
        assert!(p.base_config().rebuild_provider.is_some());
    }

    #[tokio::test]
    async fn configured_disabled_budget_adds_no_thinking_option() {
        let cap: Captured = Arc::default();
        let r = Registry::new([("openai".to_string(), capture_factory("c", cap.clone()))].into());
        let mut cfg = mc("openai", "gpt-4o");
        cfg.thinking_budget = Some(ThinkingBudget::tokens(0));
        r.new_provider(&Context::background(), &cfg, env(), vec![])
            .await
            .unwrap();
        assert!(cap.lock().unwrap().as_ref().unwrap().1.no_thinking());
    }

    #[tokio::test]
    async fn expands_env_in_model_and_base_url() {
        let cap: Captured = Arc::default();
        let r = Registry::new([("openai".to_string(), capture_factory("c", cap.clone()))].into());
        let mut cfg = mc("openai", "${env.MODEL}");
        cfg.base_url = "${HOST}/v1".into();
        let env: Arc<dyn environment::Provider> = Arc::new(MapEnvProvider::new([
            ("MODEL", "gpt-4o"),
            ("HOST", "http://h"),
        ]));
        r.new_provider(&Context::background(), &cfg, env.clone(), vec![])
            .await
            .unwrap();
        let (got, _) = cap.lock().unwrap().clone().unwrap();
        assert_eq!(
            (got.model.as_str(), got.base_url.as_str()),
            ("gpt-4o", "http://h/v1")
        );
        cfg.model = "${MISSING}".into();
        let err = r
            .new_provider(&Context::background(), &cfg, env, vec![])
            .await
            .err()
            .unwrap();
        assert_eq!(
            err.to_string(),
            "config: environment variable \"MISSING\" not set"
        );
    }

    #[tokio::test]
    async fn rebuilder_reconstructs_through_registry() {
        let r = Registry::new([("openai".to_string(), tag_factory("openai"))].into());
        let p = r
            .new_provider(
                &Context::background(),
                &mc("openai", "gpt-4o"),
                env(),
                vec![],
            )
            .await
            .unwrap();
        let rebuild = p.base_config().rebuild_provider.clone().unwrap();
        let again = rebuild(Context::background(), mc("openai", "gpt-4o-mini"), vec![])
            .await
            .unwrap();
        assert_eq!(again.id().model, "openai");
    }
}
