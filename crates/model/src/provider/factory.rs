//! Port of `pkg/model/provider/factory.go`: explicit factory registry.

use std::collections::HashMap;
use std::future::Future;
use std::sync::Arc;

use futures::future::BoxFuture;
use futures::FutureExt;
use ruagent_core::{Context, Error, Result};
use serde_json::Value;

use crate::config::{
    budget_is_disabled, environment, has_custom_base_url, parse_model_ref, ModelConfig,
    ThinkingBudget,
};
use crate::modelinfo;
use crate::provider::context_window::{validate_context_window, validate_context_window_cap};
use crate::provider::contracts::{ModelProvider, RebuildProviderFn};
use crate::provider::defaults::{
    apply_provider_defaults, expand_model_config_env, is_openai_vendor, resolve_provider_type,
};
use crate::provider::options::{self, Opt};
use crate::provider::rulebased::client::{new_client as new_rule_based_client, ProviderFactory};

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

/// Go hands one `environment.Provider` to every boundary. The model crate
/// keeps a local mirror trait until ru-config adopts
/// `ruagent_platform::environment`; this adapter lets the platform-typed
/// context-window cap check read the same provider.
struct PlatformEnv<'a>(&'a dyn environment::Provider);

#[async_trait::async_trait]
impl ruagent_platform::environment::Provider for PlatformEnv<'_> {
    async fn get(&self, _ctx: &Context, name: &str) -> Option<String> {
        self.0.get(name).await
    }
}

/// Go `copyRoutedModels`: snapshot only the referenced definitions; the
/// rebuilder must not capture caller-owned state. Go round-trips each
/// referenced YAML map to deep-copy it; the Rust `ModelConfig` clone is
/// already deep, so Go's copy-error path does not exist here.
fn copy_routed_models(
    cfg: &ModelConfig,
    models: Option<&HashMap<String, ModelConfig>>,
) -> HashMap<String, ModelConfig> {
    let mut names = vec![format!("{}/{}", cfg.provider, cfg.model)];
    names.extend(cfg.routing.iter().map(|rule| rule.model.clone()));
    let mut copied = HashMap::new();
    for name in names {
        if copied.contains_key(&name) {
            continue;
        }
        if let Some(model) = models.and_then(|m| m.get(&name)) {
            copied.insert(name, model.clone());
        }
    }
    copied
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
            let global = options::apply(&opts);
            // Go: declaration validation at the router boundary.
            validate_context_window(cfg, global.providers()).map_err(Error::Config)?;
            // Go: cap check when a catalogue is available; RAG and standalone
            // callers may not carry one.
            if let Some(store) = global.models_dev_store() {
                validate_context_window_cap(
                    ctx,
                    cfg,
                    global.providers(),
                    Some(store),
                    &PlatformEnv(env.as_ref()),
                )
                .await
                .map_err(Error::Config)?;
            }
            let snapshot = copy_routed_models(cfg, models);
            // The router makes no HTTP calls itself; its fallback and routed
            // targets do. Propagate a bypass to the whole routing subtree so
            // every child dials directly; named targets may still set their
            // own flag.
            let mut opts = opts;
            if cfg.bypass_models_gateway && !global.gateway().is_empty() {
                tracing::debug!(provider = %cfg.provider, model = %cfg.model, "Bypassing models gateway for routing model");
                opts.push(options::with_gateway(""));
            }
            let router = new_rule_based_client(
                ctx,
                cfg.clone(),
                snapshot.clone(),
                env.clone(),
                self.resolve_routed_model(),
                opts,
            )
            .await?;
            let mut p = Box::new(router) as Box<dyn ModelProvider>;
            self.attach_rebuilder(p.as_mut(), Some(snapshot), env);
            return Ok(Arc::from(p));
        }
        let mut p = self
            .create_direct_provider(ctx, cfg, env.clone(), opts)
            .await?;
        self.attach_rebuilder(p.as_mut(), None, env);
        Ok(Arc::from(p))
    }

    /// Go `resolveRoutedModel`: the factory the rule-based router uses to
    /// build its fallback and routed targets.
    fn resolve_routed_model(self: &Arc<Self>) -> ProviderFactory {
        let registry = Arc::clone(self);
        Arc::new(move |ctx, spec, models, env, opts| {
            let registry = Arc::clone(&registry);
            async move {
                if let Some(target) = models.get(&spec) {
                    // Recursion guard: a routing target may not itself be a router.
                    if !target.routing.is_empty() {
                        return Err(Error::Provider(format!(
                            "model {spec:?} has routing rules and cannot be used as a routing target"
                        )));
                    }
                    // Go copies the named config before constructing; the Rust
                    // clone is already deep and create_direct_provider clones
                    // internally, so the reference is passed through.
                    return registry
                        .create_direct_provider(&ctx, target, env, opts)
                        .await;
                }
                let inline = parse_model_ref(&spec).map_err(|_| {
                    Error::Provider(format!(
                        "invalid model spec {spec:?}: expected 'provider/model' format or a model reference"
                    ))
                })?;
                registry.create_direct_provider(&ctx, &inline, env, opts).await
            }
            .boxed()
        })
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
        if budget_is_disabled(budget.as_ref()) && !global.no_thinking() {
            warn_thinking_cannot_be_disabled(&provider_type, &enhanced, global.models_dev_store());
        }
        let Some(factory) = self.factory(&provider_type) else {
            tracing::error!(r#type = %provider_type, "Unknown provider type");
            return Err(unknown_provider_error(&provider_type));
        };
        let mut p = factory(ctx.clone(), enhanced, env, opts).await?;
        p.set_dispatch_config(construction);
        // Go: leaf providers are wrapped with the GenAI semconv tracer; the
        // rule-based router stays bare (its routes come through here).
        Ok(crate::provider::instrument::instrument_provider(p))
    }

    fn attach_rebuilder(
        self: &Arc<Self>,
        p: &mut dyn ModelProvider,
        models: Option<HashMap<String, ModelConfig>>,
        env: Arc<dyn environment::Provider>,
    ) {
        let registry = Arc::clone(self);
        let rebuild: RebuildProviderFn = Arc::new(move |ctx, cfg, opts| {
            let registry = registry.clone();
            let env = env.clone();
            let models = models.clone();
            async move {
                registry
                    .new_with_models(&ctx, &cfg, models.as_ref(), env, opts)
                    .await
            }
            .boxed()
        });
        p.set_provider_rebuilder(rebuild);
    }
}

/// Go `warnThinkingCannotBeDisabled`: a configured thinking_budget none or 0
/// that a native Claude or Gemini transport cannot honour. Internal
/// no-thinking calls (titles, sampling) are not user-configured and stay
/// silent.
fn warn_thinking_cannot_be_disabled(
    provider_type: &str,
    cfg: &ModelConfig,
    store: Option<&crate::modelsdev::Store>,
) {
    match provider_type {
        "anthropic" | "amazon-bedrock" => {}
        "google" => {
            let publisher = cfg
                .provider_opts
                .get("publisher")
                .and_then(Value::as_str)
                .unwrap_or("");
            if publisher.is_empty() || publisher.eq_ignore_ascii_case("google") {
                let id = crate::modelsdev::new_id(&cfg.provider, cfg.display_or_model());
                if modelinfo::uses_thinking_level(&cfg.model)
                    && modelinfo::resolve_gemini_thinking_support(store, &id, &cfg.model)
                {
                    tracing::warn!(model = %cfg.model, provider = %provider_type, "model cannot disable thinking; thinking_budget none or 0 is sent with thinkingLevel low");
                }
                return;
            }
            // Only Model Garden's Anthropic publisher reaches a Claude client.
            if !publisher.eq_ignore_ascii_case("anthropic") {
                return;
            }
        }
        _ => return,
    }
    if modelinfo::lookup_claude5(&cfg.model).is_some_and(|c| !c.can_disable_thinking) {
        tracing::warn!(model = %cfg.model, provider = %provider_type, "model cannot disable thinking; thinking_budget none or 0 is sent as adaptive thinking with low effort");
    }
}

/// Port of `ServedBy`/`ContextWindowResolver` are wave 4; `Registry::new_provider` on a
/// `None` registry is impossible in Rust, so Go's "provider registry is required" check is not needed.
#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::config::environment::MapEnvProvider;
    use crate::config::ModelConfigExt;
    use crate::config::{context_size_from_provider_opts, RoutingRule};
    use crate::config::{ProviderConfig, Providers};
    use crate::modelsdev::{new_id, Limit, Model, Store};
    use crate::provider::contracts::Config;
    use crate::provider::options::ModelOptions;
    use ruagent_core::chat::Message;
    use ruagent_core::provider::{MessageStream, ModelId, Provider};
    use ruagent_core::tools::Tool;
    use serde_json::json;
    use std::collections::HashMap;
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

    // --- rule-based router factory wiring (router_factory_test.go,
    // router_context_window_test.go, factory_test.go routing rows) ---

    type CfgLog = Arc<Mutex<Vec<ModelConfig>>>;

    /// Leaf factory that records every construction config, in call order.
    fn logging_factory(tag: &'static str, log: CfgLog) -> Factory {
        Arc::new(move |_ctx, cfg, env, opts| {
            let log = log.clone();
            async move {
                let m = options::apply(&opts);
                log.lock().unwrap().push(cfg.clone());
                Ok(Box::new(FakeProvider {
                    id: ModelId::new("test", tag),
                    config: Config::new(cfg, m, env, ""),
                }) as Box<dyn ModelProvider>)
            }
            .boxed()
        })
    }

    /// Leaf factory that records the gateway each child was built with.
    fn gateway_factory(gateways: Arc<Mutex<Vec<String>>>) -> Factory {
        Arc::new(move |_ctx, cfg, env, opts| {
            let gateways = gateways.clone();
            async move {
                let m = options::apply(&opts);
                gateways.lock().unwrap().push(m.gateway().to_string());
                Ok(Box::new(FakeProvider {
                    id: ModelId::new("test", "captured"),
                    config: Config::new(cfg, m, env, ""),
                }) as Box<dyn ModelProvider>)
            }
            .boxed()
        })
    }

    fn routing_rule(model: &str, examples: &[&str]) -> RoutingRule {
        RoutingRule {
            model: model.into(),
            examples: examples.iter().map(|e| e.to_string()).collect(),
        }
    }

    // Go TestResolveRoutedModel_NamedReference: a spec present in the models
    // map resolves to its config and is dispatched through the registry.
    #[tokio::test]
    async fn resolve_routed_model_named_reference() {
        let cap: Captured = Arc::default();
        let r = Registry::new(
            [(
                "openai".to_string(),
                capture_factory("captured", cap.clone()),
            )]
            .into(),
        );
        let mut models = HashMap::new();
        models.insert("fast".into(), mc("openai", "gpt-4o-mini"));
        let factory = r.resolve_routed_model();
        let p = factory(Context::background(), "fast".into(), models, env(), vec![])
            .await
            .unwrap();
        assert_eq!(p.id().model, "captured");
        let (got, _) = cap.lock().unwrap().clone().unwrap();
        assert_eq!(
            (got.provider.as_str(), got.model.as_str()),
            ("openai", "gpt-4o-mini")
        );
    }

    // Go TestResolveRoutedModel_InlineSpec: a "provider/model" string not in
    // the models map is parsed as an inline reference.
    #[tokio::test]
    async fn resolve_routed_model_inline_spec() {
        let cap: Captured = Arc::default();
        let r = Registry::new(
            [(
                "openai".to_string(),
                capture_factory("captured", cap.clone()),
            )]
            .into(),
        );
        let factory = r.resolve_routed_model();
        let p = factory(
            Context::background(),
            "openai/gpt-4o".into(),
            HashMap::new(),
            env(),
            vec![],
        )
        .await
        .unwrap();
        assert_eq!(p.id().model, "captured");
        let (got, _) = cap.lock().unwrap().clone().unwrap();
        assert_eq!(
            (got.provider.as_str(), got.model.as_str()),
            ("openai", "gpt-4o")
        );
    }

    // Go TestResolveRoutedModel_InvalidInlineSpec: not in the map and not
    // parseable → the ParseModelRef error branch.
    #[tokio::test]
    async fn resolve_routed_model_invalid_inline_spec() {
        let r = Registry::new([("openai".to_string(), tag_factory("openai"))].into());
        let factory = r.resolve_routed_model();
        let err = factory(
            Context::background(),
            "no-slash-here".into(),
            HashMap::new(),
            env(),
            vec![],
        )
        .await
        .err()
        .unwrap()
        .to_string();
        assert!(
            err.contains("invalid model spec") && err.contains("no-slash-here"),
            "{err}"
        );
    }

    // Go TestResolveRoutedModel_RecursiveRoutingRejected: a routing target
    // may not itself carry routing rules.
    #[tokio::test]
    async fn resolve_routed_model_recursive_routing_rejected() {
        let r = Registry::new([("openai".to_string(), tag_factory("openai"))].into());
        let mut target = mc("openai", "gpt-4o");
        target.routing.push(routing_rule("x", &["hi"]));
        let mut models = HashMap::new();
        models.insert("router-as-target".into(), target);
        let factory = r.resolve_routed_model();
        let err = factory(
            Context::background(),
            "router-as-target".into(),
            models,
            env(),
            vec![],
        )
        .await
        .err()
        .unwrap()
        .to_string();
        assert!(
            err.contains("routing rules") && err.contains("router-as-target"),
            "{err}"
        );
    }

    // Go TestResolveRoutedModel_FactoryErrorPropagated_NamedRef.
    #[tokio::test]
    async fn resolve_routed_model_factory_error_propagated_named_ref() {
        let f: Factory =
            Arc::new(|_, _, _, _| async { Err(Error::Provider("named-fail".into())) }.boxed());
        let r = Registry::new([("openai".to_string(), f)].into());
        let mut models = HashMap::new();
        models.insert("fast".into(), mc("openai", "gpt-4o-mini"));
        let factory = r.resolve_routed_model();
        let err = factory(Context::background(), "fast".into(), models, env(), vec![])
            .await
            .err()
            .unwrap()
            .to_string();
        assert!(err.contains("named-fail"), "{err}");
    }

    // Go TestResolveRoutedModel_FactoryErrorPropagated_Inline.
    #[tokio::test]
    async fn resolve_routed_model_factory_error_propagated_inline() {
        let f: Factory =
            Arc::new(|_, _, _, _| async { Err(Error::Provider("inline-fail".into())) }.boxed());
        let r = Registry::new([("openai".to_string(), f)].into());
        let factory = r.resolve_routed_model();
        let err = factory(
            Context::background(),
            "openai/gpt-4o".into(),
            HashMap::new(),
            env(),
            vec![],
        )
        .await
        .err()
        .unwrap()
        .to_string();
        assert!(err.contains("inline-fail"), "{err}");
    }

    // Go TestResolveRoutedModel_OptionsForwarded: factoryOpts reach the
    // downstream factory unchanged.
    #[tokio::test]
    async fn resolve_routed_model_options_forwarded() {
        let cap: Captured = Arc::default();
        let r = Registry::new([("openai".to_string(), capture_factory("ok", cap.clone()))].into());
        let factory = r.resolve_routed_model();
        factory(
            Context::background(),
            "openai/gpt-4o".into(),
            HashMap::new(),
            env(),
            vec![options::with_max_tokens(2048)],
        )
        .await
        .unwrap();
        let (_, m) = cap.lock().unwrap().clone().unwrap();
        assert_eq!(m.max_tokens(), 2048);
    }

    // Go TestNewWithModels_BypassModelsGatewayRouting: a router with
    // bypass_models_gateway propagates the bypass to fallback and routed
    // targets; without it the gateway reaches both children.
    #[tokio::test]
    async fn bypass_models_gateway_routing() {
        const GW: &str = "https://gateway.example.com";
        for (bypass, want) in [(true, ""), (false, GW)] {
            let gateways: Arc<Mutex<Vec<String>>> = Arc::default();
            let r =
                Registry::new([("openai".to_string(), gateway_factory(gateways.clone()))].into());
            let mut cfg = mc("openai", "gpt-4o");
            cfg.bypass_models_gateway = bypass;
            cfg.routing
                .push(routing_rule("openai/gpt-4o-mini", &["hi"]));
            r.new_with_models(
                &Context::background(),
                &cfg,
                None,
                env(),
                vec![options::with_gateway(GW)],
            )
            .await
            .unwrap();
            // One call for the fallback, one for the routed target.
            let got = gateways.lock().unwrap().clone();
            assert_eq!(got.len(), 2, "bypass={bypass}");
            for g in got {
                assert_eq!(g, want, "bypass={bypass}");
            }
        }
    }

    // Go TestRouterContextWindowClampsOnlyFallback. The Go test drives the
    // clamped max_tokens through a real OpenAI-compatible endpoint and re-runs
    // the matrix on a Clone; the Rust port asserts the wiring-level
    // declarations each child is constructed with (the -1024 clamp lives in
    // the openai client, covered by its own tests; clone.go is pending).
    #[tokio::test]
    async fn router_context_window_clamps_only_fallback() {
        for named_fallback in [false, true] {
            let log: CfgLog = Arc::default();
            let mut custom = Providers::new();
            custom.insert(
                "custom".into(),
                ProviderConfig {
                    api_type: "openai_chatcompletions".into(),
                    base_url: "https://llm.example.test/v1".into(),
                    max_tokens: Some(65536),
                    ..Default::default()
                },
            );
            let r = Registry::new(
                [(
                    "openai_chatcompletions".to_string(),
                    logging_factory("leaf", log.clone()),
                )]
                .into(),
            );
            let mut cfg = mc("custom", "fallback");
            cfg.context_window = Some(8192);
            cfg.routing.push(routing_rule("target", &["poetry"]));
            cfg.routing
                .push(routing_rule("custom/fallback", &["same endpoint"]));
            let mut models = HashMap::new();
            let mut target = mc("custom", "target");
            target.context_window = Some(16384);
            models.insert("target".into(), target);
            if named_fallback {
                let mut fb = mc("custom", "fallback");
                fb.context_window = Some(32768);
                models.insert("custom/fallback".into(), fb);
            }
            r.new_with_models(
                &Context::background(),
                &cfg,
                Some(&models),
                env(),
                vec![options::with_providers(custom)],
            )
            .await
            .unwrap();
            // Creation order: fallback first, then routes in rule order.
            let children = log.lock().unwrap().clone();
            assert_eq!(children.len(), 3, "named_fallback={named_fallback}");
            let want_fallback = if named_fallback {
                Some(32768i64)
            } else {
                Some(8192)
            };
            assert_eq!(children[0].context_window, want_fallback);
            assert_eq!(children[1].context_window, Some(16384));
            let want_same_endpoint = if named_fallback { Some(32768i64) } else { None };
            assert_eq!(children[2].context_window, want_same_endpoint);
            // The inline self fallback inherits the router declaration; the
            // caller's config and models map are never mutated (Go asserts
            // the same after the fact).
            assert_eq!(cfg.context_window, Some(8192));
            assert_eq!(models["target"].context_window, Some(16384));
            if named_fallback {
                assert_eq!(models["custom/fallback"].context_window, Some(32768));
            }
        }
    }

    // Go TestRouterFallbackContextWindowDefaults: the fallback child keeps
    // the router's declaration, engine size and display identity; a provider
    // definition's context_size only fills what the model does not declare.
    #[tokio::test]
    async fn router_fallback_context_window_defaults() {
        for (name, window, model_size, display, catalogue) in [
            ("no declaration", None, None, "", Vec::new()),
            (
                "DMR engine override",
                Some(8192i64),
                Some(8192i64),
                "",
                Vec::new(),
            ),
            (
                "catalogue display identity",
                Some(8192i64),
                Some(8192i64),
                "catalogue-name",
                vec![("catalogue-name", 8192i64)],
            ),
        ] {
            let log: CfgLog = Arc::default();
            let r = Registry::new(
                [("dmr".to_string(), logging_factory("dmr-leaf", log.clone()))].into(),
            );
            let mut cfg = mc("dmr", "runtime-name");
            cfg.display_model = display.into();
            cfg.context_window = window;
            if let Some(size) = model_size {
                cfg.provider_opts.insert("context_size".into(), json!(size));
            }
            cfg.routing.push(routing_rule("dmr/target", &["poetry"]));
            // Go: models without a display identity check against an empty
            // catalogue; the display-identity case must find its entry.
            let mut store = Store::new();
            for (model, context) in catalogue {
                store = store.with_model(
                    new_id("dmr", model),
                    Model {
                        limit: Limit {
                            context,
                            ..Default::default()
                        },
                        ..Default::default()
                    },
                );
            }
            let mut providers = Providers::new();
            providers.insert(
                "dmr".into(),
                ProviderConfig {
                    provider: "dmr".into(),
                    provider_opts: [("context_size".into(), json!(4096))].into_iter().collect(),
                    ..Default::default()
                },
            );
            r.new_with_models(
                &Context::background(),
                &cfg,
                None,
                env(),
                vec![
                    options::with_providers(providers),
                    options::with_models_dev_store(Arc::new(store)),
                ],
            )
            .await
            .unwrap();
            let children = log.lock().unwrap().clone();
            let fallback = children
                .iter()
                .find(|c| c.model == "runtime-name")
                .unwrap_or_else(|| panic!("{name}: no fallback captured"));
            assert_eq!(fallback.context_window, window, "{name}");
            assert_eq!(
                context_size_from_provider_opts(&fallback.provider_opts),
                if model_size.is_some() { 8192 } else { 4096 },
                "{name}"
            );
            if window.is_some() {
                assert_eq!(fallback.display_model, display, "{name}");
            }
        }
    }

    // Extra wiring test (no Go counterpart): the router's rebuilder replays
    // construction through the captured models snapshot, never caller state.
    #[tokio::test]
    async fn router_rebuild_uses_models_snapshot() {
        let log: CfgLog = Arc::default();
        let r =
            Registry::new([("openai".to_string(), logging_factory("leaf", log.clone()))].into());
        let mut cfg = mc("openai", "gpt-4o-router");
        cfg.routing.push(routing_rule("fast", &["hi"]));
        let mut models = HashMap::new();
        models.insert("fast".into(), mc("openai", "gpt-4o-mini"));
        let p = r
            .new_with_models(&Context::background(), &cfg, Some(&models), env(), vec![])
            .await
            .unwrap();
        // Caller-owned state added after construction must not leak into the
        // rebuilder's captured snapshot.
        models.insert("sneaky".into(), mc("openai", "sneaky-model"));
        let rebuild = p
            .base_config()
            .rebuild_provider
            .clone()
            .expect("router must carry a rebuilder");
        let _rebuilt = rebuild(Context::background(), cfg.clone(), vec![])
            .await
            .unwrap();
        let children = log.lock().unwrap().clone();
        assert_eq!(children.len(), 4);
        let rebuilt_models: Vec<&str> = children[2..].iter().map(|c| c.model.as_str()).collect();
        assert_eq!(rebuilt_models, ["gpt-4o-router", "gpt-4o-mini"]);
        assert!(
            !children.iter().any(|c| c.model == "sneaky-model"),
            "rebuild must replay the captured snapshot, not caller state"
        );
    }
}
