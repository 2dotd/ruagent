//! Port of `pkg/model/provider/clone.go`: reconstruct a provider with
//! ordered option overrides while preserving its configuration.
//!
//! Deviations from Go:
//! - `Arc<dyn ModelProvider>` is never null, so Go's nil-provider check
//!   ("cannot clone a nil provider") and the nil-rebuild guard ("rebuild
//!   returned a nil provider") have no Rust counterpart.
//! - Rust `ModelConfig`/`ModelOptions` clones are deep and infallible, so
//!   Go's `deepcopy.Value` paths and `ErrUncopyableConfig` do not exist
//!   here; [`merge_clone_options`] is infallible and returns no error.

use std::sync::Arc;

use ruagent_core::chat::Message;
use ruagent_core::provider::{MessageStream, ModelId, Provider};
use ruagent_core::tools::Tool;
use ruagent_core::{Context, Result};

use crate::config::{ModelConfig, ThinkingBudget};
use crate::modelsdev;
use crate::provider::contracts::{Config, ModelProvider};
use crate::provider::options::{self, ModelOptions, Opt};

/// Go `provider.ErrNoRebuilder`: a provider has no construction function for
/// cloning. Recoverable from the returned error's source chain by downcast.
#[derive(Debug, thiserror::Error)]
#[error("provider cannot be cloned without its rebuild function")]
pub struct ErrNoRebuilder;

/// Go `provider.CloneError`: identifies the provider whose reconstruction
/// failed. Go's `%q` on `modelsdev.ID` quotes `ID.String()`; the Rust port
/// quotes [`modelsdev::id_string`] the same way. The inner error is boxed so
/// the value stays `Clone` (Go returns the same `*CloneError` from every call
/// on a failed clone); downcast through the source chain to recover it.
#[derive(Debug, Clone)]
pub struct CloneError {
    pub id: ModelId,
    pub err: Arc<dyn std::error::Error + Send + Sync + 'static>,
}

impl CloneError {
    pub fn new(id: ModelId, err: Arc<dyn std::error::Error + Send + Sync + 'static>) -> Self {
        Self { id, err }
    }
}

impl std::fmt::Display for CloneError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "cloning provider {:?}: {}",
            modelsdev::id_string(&self.id),
            self.err
        )
    }
}

impl std::error::Error for CloneError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        Some(self.err.as_ref())
    }
}

/// Go `provider.Clone`: reconstructs a provider with ordered option overrides,
/// or returns an error. Non-zero token caps also constrain routed children,
/// subject to provider floors. The last non-zero cap wins; zero retains the
/// latest explicit cap.
pub async fn clone(
    ctx: &Context,
    p: Arc<dyn ModelProvider>,
    opts: Vec<Opt>,
) -> Result<Arc<dyn ModelProvider>> {
    let (clone, _) = clone_provider(ctx, p, opts)
        .await
        .map_err(|(_, err)| anyhow::Error::new(err))?;
    Ok(clone)
}

/// Go `provider.CloneWithOptions` (Deprecated in Go: use [`clone`] to handle
/// reconstruction errors before making a request). On failure returns an
/// error-only provider whose requests fail with the clone error.
pub async fn clone_with_options(
    ctx: &Context,
    p: Arc<dyn ModelProvider>,
    opts: Vec<Opt>,
) -> Arc<dyn ModelProvider> {
    match clone_provider(ctx, p.clone(), opts).await {
        Ok((clone, _)) => clone,
        Err((requested, err)) => {
            tracing::warn!(error = %err, "Failed to clone provider");
            Arc::new(FailedCloneProvider {
                config: requested,
                id: p.id(),
                err,
            })
        }
    }
}

/// Go `cloneProvider`, returning `(clone, requested, err)` as Go does. Both
/// error paths carry the `requested` config Go would hand back alongside the
/// error.
async fn clone_provider(
    ctx: &Context,
    p: Arc<dyn ModelProvider>,
    opts: Vec<Opt>,
) -> std::result::Result<(Arc<dyn ModelProvider>, Config), (Config, CloneError)> {
    let cfg = p.base_config();
    let (model_config, merged_opts) = merge_clone_options(cfg, &opts);
    let requested = Config {
        dispatch_config: None,
        model_config: model_config.clone(),
        model_options: options::apply(&merged_opts),
        env: cfg.env.clone(),
        rebuild_provider: None,
        base_url: cfg.base_url.clone(),
    };
    let Some(rebuild) = cfg.rebuild_provider.clone() else {
        return Err((requested, CloneError::new(p.id(), Arc::new(ErrNoRebuilder))));
    };
    match rebuild(ctx.clone(), model_config, merged_opts).await {
        Ok(clone) => Ok((clone, requested)),
        Err(err) => Err((requested, CloneError::new(p.id(), Arc::new(err)))),
    }
}

/// Go `failedCloneProvider`: stands in for a clone whose reconstruction
/// failed; requests against it fail with the clone error.
struct FailedCloneProvider {
    config: Config,
    id: ModelId,
    err: CloneError,
}

#[async_trait::async_trait]
impl Provider for FailedCloneProvider {
    fn base_config_any(&self) -> Option<&dyn std::any::Any> {
        Some(ModelProvider::base_config(self))
    }
    fn id(&self) -> ModelId {
        self.id.clone()
    }

    async fn create_chat_completion_stream(
        &self,
        _: &Context,
        _: &[Message],
        _: &[Tool],
    ) -> Result<MessageStream> {
        Err(anyhow::Error::new(self.err.clone()).into())
    }
}

impl ModelProvider for FailedCloneProvider {
    fn base_config(&self) -> &Config {
        &self.config
    }

    fn as_any(&self) -> &dyn std::any::Any {
        self
    }
}

/// Go `mergeCloneOptions`: snapshots mutable state before reconstructing a
/// provider. Infallible in Rust (see module header), unlike Go which wraps
/// `ModelOptions.Clone`/`deepcopy.Value` failures in `ErrUncopyableConfig`.
fn merge_clone_options(cfg: &Config, opts: &[Opt]) -> (ModelConfig, Vec<Opt>) {
    // Preserve existing options, then apply overrides. Later opts take precedence.
    let base_options = cfg.model_options.deep_clone();
    let mut merged_opts = options::from_model_options(&base_options);
    merged_opts.extend_from_slice(opts);

    let mut requested = ModelOptions::default();
    let mut explicit_cap: i64 = 0;
    for opt in opts {
        // Go skips nil opts.
        let Some(opt) = opt.as_ref() else {
            continue;
        };
        opt(&mut requested);
        let mt = requested.max_tokens();
        if mt != 0 {
            explicit_cap = mt;
        }
    }
    if explicit_cap != 0 {
        merged_opts.push(options::with_auxiliary_max_tokens(explicit_cap));
    } else if base_options.max_tokens_inheritable() && base_options.max_tokens() != 0 {
        merged_opts.push(options::with_auxiliary_max_tokens(
            base_options.max_tokens(),
        ));
    }
    // Tell providers the clone, not the configuration, turned thinking off.
    if requested.no_thinking() {
        merged_opts.push(options::with_auxiliary_no_thinking());
    }

    // Snapshot overrides too: option setters can carry caller-owned maps.
    let merged = options::apply(&merged_opts).deep_clone();
    let merged_opts = options::from_model_options(&merged);

    let mut model_config = cfg.clone_source().clone();
    let mt = merged.max_tokens();
    if mt != 0 {
        model_config.max_tokens = Some(mt);
    }
    if merged.no_thinking() {
        // Write the disabled sentinel instead of nil so the downstream
        // apply_provider_defaults pass cannot revive a provider-level
        // thinking_budget via its set_if_none merge.
        model_config.thinking_budget = Some(ThinkingBudget::effort("none"));
    }
    (model_config, merged_opts)
}

// 1:1 ports of the remaining `pkg/model/provider/clone*_test.go` files.
// Each file's header documents the deviations from Go.
#[cfg(test)]
mod tests_checked;
#[cfg(test)]
mod tests_matrix;
#[cfg(test)]
mod tests_merge;
#[cfg(test)]
mod tests_numeric;
#[cfg(test)]
mod tests_routed;
#[cfg(test)]
mod tests_thinking;
#[cfg(test)]
mod tests_vertex;

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::environment::{self, MapEnvProvider};
    use crate::config::{
        ModelConfigExt, OutputCapabilitiesConfig, ProviderConfig, Providers, RoutingRule,
    };
    use crate::provider::contracts::RebuildProviderFn;
    use crate::provider::openai::client::tests::CHAT_SSE;
    use crate::provider::options;
    use crate::provider::providers::new_default_registry;
    use futures::FutureExt;
    use futures::StreamExt;
    use ruagent_core::chat::Message;
    use ruagent_core::Error;
    use serde_json::json;
    use std::collections::HashMap;
    use wiremock::matchers::method;
    use wiremock::{Mock, MockServer, ResponseTemplate};

    fn sse_template() -> ResponseTemplate {
        ResponseTemplate::new(200)
            .insert_header("content-type", "text/event-stream")
            .set_body_string(CHAT_SSE.to_owned())
    }

    async fn mock_server() -> MockServer {
        let srv = MockServer::start().await;
        Mock::given(method("POST"))
            .respond_with(sse_template())
            .mount(&srv)
            .await;
        srv
    }

    fn test_env(pairs: &[(&str, &str)]) -> Arc<dyn environment::Provider> {
        Arc::new(MapEnvProvider::new(pairs.iter().map(|(k, v)| (*k, *v))))
    }

    async fn last_body(srv: &MockServer) -> serde_json::Value {
        let reqs = srv.received_requests().await.unwrap();
        serde_json::from_slice(&reqs.last().unwrap().body).unwrap()
    }

    /// Go `drainStream` (factory_js_openai_vendor_test.go).
    async fn drain(mut stream: MessageStream) {
        while let Some(item) = stream.next().await {
            item.expect("stream item must be Ok");
        }
    }

    // Go TestCloneWithOptions_RouterWithModelReferences: cloning a router with
    // model references must retain the captured model map so named routing
    // targets remain resolvable (previously CloneWithOptions failed silently
    // because it called New() instead of NewWithModels()).
    #[tokio::test]
    async fn clone_with_options_router_with_model_references() {
        let srv = mock_server().await;

        let mut models = HashMap::new();
        let mut fast = ModelConfig::new("openai", "gpt-4o-mini");
        fast.base_url = srv.uri();
        models.insert("fast".into(), fast);
        let mut capable = ModelConfig::new("openai", "gpt-4o");
        capable.base_url = srv.uri();
        models.insert("capable".into(), capable);

        let mut router_cfg = ModelConfig::new("openai", "gpt-4o-mini"); // fallback
        router_cfg.base_url = srv.uri();
        router_cfg.routing = vec![
            RoutingRule {
                model: "fast".into(),
                examples: vec!["hello".into(), "hi".into()],
            },
            RoutingRule {
                model: "capable".into(),
                examples: vec!["explain".into(), "analyze".into()],
            },
        ];

        let env = test_env(&[("OPENAI_API_KEY", "test-key")]);
        let router = new_default_registry()
            .new_with_models(
                &Context::background(),
                &router_cfg,
                Some(&models),
                env,
                vec![],
            )
            .await
            .unwrap();

        let cloned = clone_with_options(
            &Context::background(),
            router,
            vec![options::with_max_tokens(4096)],
        )
        .await;

        // The clone should have the option applied.
        assert_eq!(cloned.base_config().model_config.max_tokens, Some(4096));

        // A matched named target proves that the clone retained the router's
        // model map.
        let stream = cloned
            .create_chat_completion_stream(
                &Context::background(),
                &[Message::user("analyze this")],
                &[],
            )
            .await
            .unwrap();
        drain(stream).await;
    }

    // Go TestCloneWithOptions_DirectProvider: cloning a non-router provider
    // works correctly.
    #[tokio::test]
    async fn clone_with_options_direct_provider() {
        let srv = mock_server().await;

        let mut cfg = ModelConfig::new("openai", "gpt-4o");
        cfg.base_url = srv.uri();
        let env = test_env(&[("OPENAI_API_KEY", "test-key")]);
        let p = new_default_registry()
            .new_provider(&Context::background(), &cfg, env, vec![])
            .await
            .unwrap();

        let cloned = clone_with_options(
            &Context::background(),
            p,
            vec![options::with_max_tokens(2048)],
        )
        .await;
        assert_eq!(cloned.base_config().model_config.max_tokens, Some(2048));
    }

    // Go TestCloneWithOptions_PreservesMaxTokens: max_tokens is preserved when
    // cloning a provider with options that don't explicitly set max_tokens.
    #[tokio::test]
    async fn clone_with_options_preserves_max_tokens() {
        let srv = mock_server().await;

        let mut cfg = ModelConfig::new("openai", "gpt-4o");
        cfg.base_url = srv.uri();
        cfg.max_tokens = Some(8192);
        let env = test_env(&[("OPENAI_API_KEY", "test-key")]);
        let p = new_default_registry()
            .new_provider(
                &Context::background(),
                &cfg,
                env,
                vec![options::with_max_tokens(8192)],
            )
            .await
            .unwrap();

        // Clone with an option that doesn't affect max_tokens.
        let cloned = clone_with_options(
            &Context::background(),
            p,
            vec![options::with_generating_title()],
        )
        .await;

        // MaxTokens should be preserved, not cleared to 0 or nil.
        assert_eq!(
            cloned.base_config().model_config.max_tokens,
            Some(8192),
            "MaxTokens should be preserved after cloning with unrelated options"
        );
    }

    // Go TestCloneWithOptions_PreservesOutputCapabilities (direct
    // mergeCloneOptions call): output capabilities survive a clone.
    #[test]
    fn clone_with_options_preserves_output_capabilities() {
        let model = ModelConfig {
            output_capabilities: Some(OutputCapabilitiesConfig { image: Some(true) }),
            ..Default::default()
        };
        let cfg = Config::new(
            model,
            ModelOptions::default(),
            Arc::new(MapEnvProvider::default()),
            "",
        );

        let (cloned, _opts) = merge_clone_options(&cfg, &[options::with_generating_title()]);
        assert_eq!(cloned.output_capabilities.unwrap().image, Some(true));
    }

    // Go TestCloneWithOptions_OverridesMaxTokens: max_tokens can be explicitly
    // overridden when cloning.
    #[tokio::test]
    async fn clone_with_options_overrides_max_tokens() {
        let srv = mock_server().await;

        let mut cfg = ModelConfig::new("openai", "gpt-4o");
        cfg.base_url = srv.uri();
        cfg.max_tokens = Some(8192);
        let env = test_env(&[("OPENAI_API_KEY", "test-key")]);
        let p = new_default_registry()
            .new_provider(
                &Context::background(),
                &cfg,
                env,
                vec![options::with_max_tokens(8192)],
            )
            .await
            .unwrap();

        let cloned = clone_with_options(
            &Context::background(),
            p,
            vec![options::with_max_tokens(4096)],
        )
        .await;
        assert_eq!(
            cloned.base_config().model_config.max_tokens,
            Some(4096),
            "MaxTokens should be updated to the new value"
        );
    }

    // Go TestCloneWithOptions_PreservesOpenAIVendorBit_NamedCustomProvider:
    // the genuine-OpenAI-vendor bit resolved for a named custom OpenAI
    // provider (providers: section, no explicit `provider:` override) survives
    // CloneWithOptions(WithNoThinking()), the path used for e.g. title
    // generation and sampling clones. The clone re-enters
    // create_direct_provider, which recomputes the vendor bit from the base
    // config (preserved via options.WithProviders through
    // options.FromModelOptions) rather than trusting a stale copy, so the wire
    // behavior (reasoning_effort="none") must hold on the clone too.
    #[tokio::test]
    async fn clone_with_options_preserves_openai_vendor_bit_named_custom_provider() {
        let srv = mock_server().await;

        let mut custom = Providers::new();
        custom.insert(
            "my_openai".into(),
            ProviderConfig {
                base_url: srv.uri(),
                token_key: "MY_OPENAI_TOKEN".into(),
                api_type: "openai_chatcompletions".into(),
                ..Default::default()
            },
        );
        let model_cfg = ModelConfig::new("my_openai", "gpt-5.6");
        let env = test_env(&[("MY_OPENAI_TOKEN", "secret")]);

        let base_provider = new_default_registry()
            .new_provider(
                &Context::background(),
                &model_cfg,
                env,
                vec![options::with_providers(custom)],
            )
            .await
            .unwrap();
        assert!(
            base_provider.base_config().model_options.openai_vendor(),
            "base provider should resolve the OpenAI vendor bit"
        );

        let cloned = clone_with_options(
            &Context::background(),
            base_provider,
            vec![options::with_no_thinking()],
        )
        .await;
        assert!(
            cloned.base_config().model_options.openai_vendor(),
            "clone must preserve the OpenAI vendor bit"
        );

        let stream = cloned
            .create_chat_completion_stream(&Context::background(), &[Message::user("Hi")], &[])
            .await
            .unwrap();
        drain(stream).await;

        let body = last_body(&srv).await;
        assert_eq!(
            body["reasoning_effort"],
            json!("none"),
            "cloned NoThinking() path must still send gpt-5.6's real none effort"
        );
    }

    // Go TestCloneWithOptions_KeepsOpenAIVendorFalse_UnrelatedAlias: the
    // negative counterpart — cloning a provider built on a known non-OpenAI
    // alias (xai, mistral) must not somehow gain the OpenAI vendor bit, so the
    // clone's NoThinking() path keeps sending "low".
    #[tokio::test]
    async fn clone_with_options_keeps_openai_vendor_false_unrelated_alias() {
        let srv = mock_server().await;

        let mut model_cfg = ModelConfig::new("xai", "gpt-5.6");
        model_cfg.base_url = srv.uri();
        model_cfg
            .provider_opts
            .insert("api_type".into(), json!("openai_chatcompletions"));
        let env = test_env(&[("XAI_API_KEY", "secret")]);

        let base_provider = new_default_registry()
            .new_provider(&Context::background(), &model_cfg, env, vec![])
            .await
            .unwrap();
        assert!(!base_provider.base_config().model_options.openai_vendor());

        let cloned = clone_with_options(
            &Context::background(),
            base_provider,
            vec![options::with_no_thinking()],
        )
        .await;
        assert!(!cloned.base_config().model_options.openai_vendor());

        let stream = cloned
            .create_chat_completion_stream(&Context::background(), &[Message::user("Hi")], &[])
            .await
            .unwrap();
        drain(stream).await;

        let body = last_body(&srv).await;
        assert_eq!(body["reasoning_effort"], json!("low"));
    }

    // Extra edge case (no Go counterpart): a rebuild failure is wrapped in
    // CloneError carrying the provider ID, and clone_with_options then hands
    // back a failed-clone provider whose requests fail with that error.
    #[tokio::test]
    async fn rebuild_failure_is_wrapped_in_clone_error() {
        let fail: RebuildProviderFn = Arc::new(|_ctx, _cfg, _opts| {
            async { Err(Error::Provider("synthetic rebuild failure".into())) }.boxed()
        });
        let p: Arc<dyn ModelProvider> = Arc::new(crate::provider::factory::tests::FakeProvider {
            id: ModelId::new("test", "original"),
            config: Config {
                rebuild_provider: Some(fail),
                ..Config::new(
                    ModelConfig::new("test", "original"),
                    ModelOptions::default(),
                    Arc::new(MapEnvProvider::default()),
                    "",
                )
            },
        });

        let err = clone(&Context::background(), p.clone(), vec![])
            .await
            .err()
            .unwrap();
        // The inner error is a ruagent_core::Error, so its Display keeps the
        // "provider: " prefix Go's raw error would not have.
        assert!(
            err.to_string()
                .contains("cloning provider \"test/original\":")
                && err.to_string().contains("synthetic rebuild failure"),
            "{err}"
        );

        let failed = clone_with_options(&Context::background(), p, vec![]).await;
        assert_eq!(failed.id(), ModelId::new("test", "original"));
        let stream_err = failed
            .create_chat_completion_stream(&Context::background(), &[Message::user("hi")], &[])
            .await
            .err()
            .unwrap();
        assert!(
            stream_err.to_string().contains("synthetic rebuild failure"),
            "{stream_err}"
        );
    }

    // Extra edge case (no Go counterpart): a provider without a rebuilder
    // fails with ErrNoRebuilder, and the merged options still snapshot the
    // base model options (generating_title survives an unrelated clone).
    #[tokio::test]
    async fn missing_rebuilder_fails_with_no_rebuilder_error() {
        let p: Arc<dyn ModelProvider> = Arc::new(crate::provider::factory::tests::FakeProvider {
            id: ModelId::new("test", "no-rebuild"),
            config: Config::new(
                ModelConfig::new("test", "no-rebuild"),
                options::apply(&[options::with_generating_title()]),
                Arc::new(MapEnvProvider::default()),
                "",
            ),
        });
        // merge_clone_options keeps base options when no override applies.
        let base = p.base_config().model_options.clone();
        let base_max = base.max_tokens();
        let err = clone(&Context::background(), p, vec![])
            .await
            .err()
            .unwrap();
        assert!(
            err.to_string()
                .contains("provider cannot be cloned without its rebuild function"),
            "{err}"
        );

        let (model, merged) = merge_clone_options(
            &Config::new(
                ModelConfig::new("test", "no-rebuild"),
                base,
                Arc::new(MapEnvProvider::default()),
                "",
            ),
            &[],
        );
        // The merge snapshots the clone source; no cap was set, so max_tokens
        // stays unset while base options survive.
        assert_eq!(
            (model.provider.as_str(), model.model.as_str()),
            ("test", "no-rebuild")
        );
        assert_eq!(model.max_tokens, None);
        let applied = options::apply(&merged);
        assert!(applied.generating_title());
        assert_eq!(applied.max_tokens(), base_max);
    }
}
