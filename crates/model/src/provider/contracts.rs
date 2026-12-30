//! Port of `pkg/model/provider/contracts`.

use std::any::Any;
use std::sync::Arc;

use futures::future::BoxFuture;
use ruagent_core::provider::Provider;
use ruagent_core::Context;

use crate::config::{environment, ModelConfig, ModelConfigExt};
use crate::modelsdev::{self, Id};
use crate::provider::catalog;
use crate::provider::options::{ModelOptions, Opt};
use crate::provider::providerutil;

/// `RebuildProviderFunc`: reconstructs a provider with adjusted options.
pub type RebuildProviderFn = Arc<
    dyn Fn(
            Context,
            ModelConfig,
            Vec<Opt>,
        ) -> BoxFuture<'static, ruagent_core::Result<Arc<dyn ModelProvider>>>
        + Send
        + Sync,
>;

/// Go `contracts.ServingModel`: identifies the endpoint that produced a
/// completion stream.
#[derive(Debug, Clone)]
pub struct ServingModel {
    pub id: Id,
    pub config: Config,
}

/// Common configuration embedded by provider clients (Go `contracts.Config`).
#[derive(Clone)]
pub struct Config {
    /// Construction identity, kept apart from catalogue identity.
    pub dispatch_config: Option<ModelConfig>,
    pub model_config: ModelConfig,
    pub model_options: ModelOptions,
    pub env: Arc<dyn environment::Provider>,
    pub rebuild_provider: Option<RebuildProviderFn>,
    /// Resolved endpoint (unlike `model_config.base_url`, the user value).
    pub base_url: String,
}

impl std::fmt::Debug for Config {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Config")
            .field("model_config", &self.model_config)
            .field("base_url", &self.base_url)
            .finish_non_exhaustive()
    }
}

impl Config {
    pub fn new(
        model_config: ModelConfig,
        model_options: ModelOptions,
        env: Arc<dyn environment::Provider>,
        base_url: impl Into<String>,
    ) -> Self {
        Self {
            dispatch_config: None,
            model_config,
            model_options,
            env,
            rebuild_provider: None,
            base_url: base_url.into(),
        }
    }

    pub fn endpoint(&self) -> &str {
        if self.model_config.base_url.is_empty() {
            &self.base_url
        } else {
            &self.model_config.base_url
        }
    }

    pub fn clone_source(&self) -> &ModelConfig {
        self.dispatch_config.as_ref().unwrap_or(&self.model_config)
    }

    /// Prefers the display model name over a resolved/pinned one.
    pub fn id(&self) -> Id {
        modelsdev::new_id(
            &self.model_config.provider,
            self.model_config.display_or_model(),
        )
    }

    pub fn track_usage_enabled(&self) -> bool {
        self.model_config.track_usage.unwrap_or(true)
    }

    /// Go `Config.CapsOverride`: user-declared `capabilities` win over models.dev.
    pub fn caps_override(&self) -> Option<crate::modelinfo::CapsOverride> {
        self.model_config
            .capabilities
            .as_ref()
            .map(|c| crate::modelinfo::CapsOverride {
                image: c.image,
                pdf: c.pdf,
                audio: c.audio,
                video: c.video,
            })
    }

    /// Go `Config.ResolveCaps` (attachment capabilities for this model).
    pub fn resolve_caps(&self) -> crate::modelinfo::ModelCapabilities {
        crate::modelinfo::resolve_caps(
            self.model_options.models_dev_store(),
            &self.id(),
            self.caps_override().as_ref(),
        )
    }

    /// Go `contracts.Config.ToolCallSupport` (contracts.go:91; `base.go`
    /// aliases `base.Config` to it): the model's tool-call capability from
    /// the models.dev store. Go threads a ctx for lookup cancellation; RU's
    /// store lookup is synchronous and in-memory.
    pub fn tool_call_support(&self) -> crate::modelinfo::ToolCallSupport {
        crate::modelinfo::resolve_tool_call_support(
            self.model_options.models_dev_store(),
            &self.id(),
        )
    }

    /// Go `contracts.Config.ImageOutputEnabled` (contracts.go:96): an
    /// explicit `output_capabilities.image` wins; an omitted flag (including
    /// an empty block) defers to the models.dev catalogue.
    pub fn image_output_enabled(&self) -> bool {
        let over = self
            .model_config
            .output_capabilities
            .as_ref()
            .and_then(|c| c.image);
        crate::modelinfo::resolve_output_image(
            self.model_options.models_dev_store(),
            &self.id(),
            over,
        )
    }

    /// `NativeToolSearchEnabled`: opt-in and gated to the default endpoint.
    pub fn native_tool_search_enabled(&self) -> bool {
        if !catalog::is_default_endpoint(&self.model_config.provider, self.endpoint())
            || self.model_config.opt_str("api_type") == Some("openai_chatcompletions")
        {
            return false;
        }
        let enabled = providerutil::get_provider_opt_bool(
            &self.model_config.provider_opts,
            "native_tool_search",
        )
        .unwrap_or(false);
        enabled
            && crate::modelinfo::supports_hosted_tool_search(
                &self.model_config.provider,
                &self.model_config.model,
            )
    }
}

/// Go `contracts.Provider`: the core `Provider` plus `BaseConfig()` and the
/// optional setters the registry probes with type assertions in Go.
pub trait ModelProvider: Provider + Any {
    fn base_config(&self) -> &Config;

    /// `SetDispatchConfig`; called before the provider is shared.
    fn set_dispatch_config(&mut self, _cfg: ModelConfig) {}

    /// `SetProviderRebuilder`; called before the provider is shared.
    fn set_provider_rebuilder(&mut self, _rebuild: RebuildProviderFn) {}

    fn as_any(&self) -> &dyn Any;
}

/// Go `p.BaseConfig()` on a provider held as a core
/// [`Provider`] (agents keep `Arc<dyn Provider>`): `None` for providers that
/// are not model providers.
pub fn base_config_of(p: &dyn Provider) -> Option<&Config> {
    p.base_config_any()?.downcast_ref::<Config>()
}

/// Embedding result (`contracts.EmbeddingResult`).
#[derive(Debug, Clone, PartialEq, Default)]
pub struct EmbeddingResult {
    pub embedding: Vec<f64>,
    pub input_tokens: i64,
    pub total_tokens: i64,
    pub cost: f64,
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct BatchEmbeddingResult {
    pub embeddings: Vec<Vec<f64>>,
    pub input_tokens: i64,
    pub total_tokens: i64,
    pub cost: f64,
}

#[async_trait::async_trait]
pub trait EmbeddingProvider: ModelProvider {
    async fn create_embedding(
        &self,
        ctx: &Context,
        text: &str,
    ) -> ruagent_core::Result<EmbeddingResult>;
}

#[cfg(test)]
mod tests;
