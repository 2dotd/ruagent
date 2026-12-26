//! Port of `pkg/model/provider/rulebased/client.go`: a rule-based model
//! router that selects the appropriate model based on text similarity using
//! a lightweight in-memory BM25 ranker ([`super::matcher`]).
//!
//! A model becomes a rule-based router when it has routing rules configured.
//! The model's provider/model fields define the fallback model, and each
//! routing rule maps example phrases to different target models.
//!
//! # Serving attribution
//!
//! Go reports the selected endpoint through `contracts.ServingStream`
//! (a type assertion on the returned stream). The Rust core `MessageStream`
//! has no metadata seam and the runtime does not port serving-model
//! attribution yet (see `crates/runtime/src/runtime/fallback.rs`), so the
//! router exposes it through [`RoutedStream::serving_model`] and
//! [`Client::create_routed_stream`]; the Go leaf-stream override case
//! (`stream.(contracts.ServingStream)`) has no Rust counterpart. Tracked in
//! `docs/port/model.md`.

use std::any::Any;
use std::collections::HashMap;
use std::sync::Arc;

use futures::future::BoxFuture;
use futures::stream::Stream;
use futures::task::Poll;
use ruagent_core::chat::{Message, MessageStreamResponse};
use ruagent_core::provider::{MessageStream, ModelId, Provider};
use ruagent_core::tools::Tool;
use ruagent_core::{Context, Error, Result};

use crate::config::{environment, ModelConfig};
use crate::modelsdev::{self, Id};
use crate::provider::contracts::{Config, ModelProvider, RebuildProviderFn};
use crate::provider::options::{self, Opt};
use crate::provider::rulebased::matcher::Matcher;

/// Go `rulebased.ProviderFactory`: creates a provider from a model spec.
/// The `models` parameter provides access to all configured models for
/// resolving references. Arguments are owned so the factory is a `'static`
/// future, mirroring [`crate::provider::Factory`].
pub type ProviderFactory = Arc<
    dyn Fn(
            Context,
            String,
            HashMap<String, ModelConfig>,
            Arc<dyn environment::Provider>,
            Vec<Opt>,
        ) -> BoxFuture<'static, Result<Box<dyn ModelProvider>>>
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

/// Go `routedStream`: the leaf stream plus the serving endpoint the router
/// selected for it. Each stream carries its own [`ServingModel`], so one
/// router can serve many conversations without routes crossing over.
pub struct RoutedStream {
    inner: MessageStream,
    serving: Arc<ServingModel>,
}

impl Stream for RoutedStream {
    type Item = Result<MessageStreamResponse>;

    fn poll_next(
        mut self: std::pin::Pin<&mut Self>,
        cx: &mut futures::task::Context<'_>,
    ) -> Poll<Option<Self::Item>> {
        self.inner.as_mut().poll_next(cx)
    }
}

impl RoutedStream {
    /// Go `routedStream.ServingModel`: stable after the stream ends.
    pub fn serving_model(&self) -> &ServingModel {
        &self.serving
    }
}

impl std::fmt::Debug for RoutedStream {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RoutedStream")
            .field("serving", &modelsdev::id_string(&self.serving.id))
            .finish_non_exhaustive()
    }
}

/// Go `Client`: implements the Provider interface for rule-based model
/// routing.
pub struct Client {
    config: Config,
    routes: Vec<Arc<dyn ModelProvider>>,
    fallback: Option<Arc<dyn ModelProvider>>,
    matcher: Matcher,
}

/// Go `NewClient`: creates a new rule-based routing client. The `cfg`
/// parameter should have routing rules configured; the provider/model fields
/// of `cfg` define the fallback model used when no routing rule matches.
pub async fn new_client(
    ctx: &Context,
    cfg: ModelConfig,
    models: HashMap<String, ModelConfig>,
    env: Arc<dyn environment::Provider>,
    factory: ProviderFactory,
    opts: Vec<Opt>,
) -> Result<Client> {
    tracing::debug!(provider = %cfg.provider, model = %cfg.model, "Creating rule-based router");

    if cfg.routing.is_empty() {
        return Err(Error::Provider("no routing rules configured".into()));
    }

    let effective = options::apply(&opts);
    let mut route_opts = filter_out_max_tokens(&opts);
    // Ordinary router limits stay local; only the effective auxiliary cap propagates.
    if effective.max_tokens_inheritable() && effective.max_tokens() != 0 {
        route_opts.push(options::with_auxiliary_max_tokens(effective.max_tokens()));
    }

    // Create fallback provider from the model's provider/model fields.
    let fallback_spec = format!("{}/{}", cfg.provider, cfg.model);
    let mut fallback_models = models.clone();
    if !fallback_models.contains_key(&fallback_spec) {
        if let Some(context_window) = cfg.context_window {
            // Only the inline self fallback inherits the router's declaration.
            // Keep named models and routing targets independent, even at the
            // same endpoint.
            let mut fallback_cfg = ModelConfig {
                provider: cfg.provider.clone(),
                model: cfg.model.clone(),
                context_window: Some(context_window),
                display_model: cfg.display_model.clone(),
                ..Default::default()
            };
            // A DMR model-level engine size may override provider defaults.
            // Preserve it alongside the declaration so construction checks the
            // same capacity.
            if let Some(size) = cfg.provider_opts.get("context_size") {
                fallback_cfg
                    .provider_opts
                    .insert("context_size".into(), size.clone());
            }
            fallback_models.insert(fallback_spec.clone(), fallback_cfg);
        }
    }
    let fallback = factory(
        ctx.clone(),
        fallback_spec.clone(),
        fallback_models,
        env.clone(),
        route_opts.clone(),
    )
    .await
    .map_err(|e| Error::Provider(format!("creating fallback provider {fallback_spec:?}: {e}")))?;

    let mut client = Client {
        config: Config::new(cfg.clone(), options::apply(&opts), env.clone(), ""),
        routes: Vec::new(),
        fallback: Some(Arc::from(fallback)),
        matcher: Matcher::new(),
    };

    // Process routing rules. Each example is indexed under its route index so
    // a match can be mapped back to the corresponding provider.
    for (i, rule) in cfg.routing.iter().enumerate() {
        if rule.model.is_empty() {
            return Err(Error::Provider(format!(
                "routing rule {i}: 'model' field is required"
            )));
        }

        let provider = factory(
            ctx.clone(),
            rule.model.clone(),
            models.clone(),
            env.clone(),
            route_opts.clone(),
        )
        .await
        .map_err(|e| {
            Error::Provider(format!(
                "creating provider for routing rule {:?}: {e}",
                rule.model
            ))
        })?;

        let route_index = client.routes.len();
        client.routes.push(Arc::from(provider));

        for example in &rule.examples {
            client.matcher.add(route_index, example);
        }
    }

    Ok(client)
}

impl Client {
    /// Go `ResolvedProviders`: includes the actual fallback and all named or
    /// inline targets.
    pub fn resolved_providers(&self) -> Vec<Arc<dyn ModelProvider>> {
        let mut providers = Vec::with_capacity(self.routes.len() + 1);
        if let Some(fallback) = &self.fallback {
            providers.push(fallback.clone());
        }
        providers.extend(self.routes.iter().cloned());
        providers
    }

    /// Go `CreateChatCompletionStream` with the `ServingStream` seam: selects
    /// a provider based on input, delegates the call, and reports the
    /// selected provider as the serving model.
    pub async fn create_routed_stream(
        &self,
        ctx: &Context,
        messages: &[Message],
        available_tools: &[Tool],
    ) -> Result<RoutedStream> {
        let (provider, self_serve) = self.select_provider(messages);
        let Some(provider) = provider else {
            return Err(Error::Provider("no provider available for routing".into()));
        };

        let selected_id = provider.id();
        tracing::debug!(
            router = %modelsdev::id_string(&self.config.id()),
            selected_model = %modelsdev::id_string(&selected_id),
            message_count = messages.len(),
            "Rule-based router selected model"
        );

        let inner = provider
            .create_chat_completion_stream(ctx, messages, available_tools)
            .await?;
        let mut serving = ServingModel {
            id: selected_id,
            config: provider.base_config().clone(),
        };
        if self_serve {
            serving.id = self.config.id();
            // The default provider is built from provider/model alone;
            // preserve the router's accounting overrides without losing the
            // resolved endpoint.
            if serving.config.model_config.cost.is_none() {
                serving.config.model_config.cost = self.config.model_config.cost.clone();
            }
            if serving.config.model_config.base_url.is_empty() {
                serving.config.model_config.base_url = self.config.model_config.base_url.clone();
            }
        }
        // Go additionally honours a leaf stream that reports its own serving
        // model (`stream.(contracts.ServingStream)`); the Rust core has no
        // such seam (see module docs).

        Ok(RoutedStream {
            inner,
            serving: Arc::new(serving),
        })
    }

    /// Go `selectProvider`: finds the best matching provider for the
    /// messages. The bool reports whether the default (fallback) provider
    /// was selected.
    fn select_provider(&self, messages: &[Message]) -> (Option<Arc<dyn ModelProvider>>, bool) {
        let user_message = get_last_user_message(messages);
        if user_message.is_empty() {
            return (self.default_provider(), true);
        }

        let (route_idx, ok) = self.matcher.best_route(&user_message);
        if !ok || route_idx >= self.routes.len() {
            return (self.default_provider(), true);
        }

        let selected = self.routes[route_idx].clone();
        tracing::debug!(model = %modelsdev::id_string(&selected.id()), "Route matched");
        (Some(selected), false)
    }

    /// Go `defaultProvider`.
    fn default_provider(&self) -> Option<Arc<dyn ModelProvider>> {
        if let Some(fallback) = &self.fallback {
            return Some(fallback.clone());
        }
        self.routes.first().cloned()
    }
}

#[async_trait::async_trait]
impl Provider for Client {
    /// Go `Client.ID`: embedded `base.Config.ID` — provider-qualified,
    /// preferring the display model name.
    fn id(&self) -> ModelId {
        self.config.id()
    }

    async fn create_chat_completion_stream(
        &self,
        ctx: &Context,
        messages: &[Message],
        available_tools: &[Tool],
    ) -> Result<MessageStream> {
        Ok(Box::pin(
            self.create_routed_stream(ctx, messages, available_tools)
                .await?,
        ))
    }
}

impl ModelProvider for Client {
    /// Go `BaseConfig`.
    fn base_config(&self) -> &Config {
        &self.config
    }

    /// Go: the embedded `base.Config` supplies `SetProviderRebuilder`
    /// (contracts.go), so the router keeps the factory snapshot rebuilder.
    fn set_provider_rebuilder(&mut self, rebuild: RebuildProviderFn) {
        self.config.rebuild_provider = Some(rebuild);
    }

    fn as_any(&self) -> &dyn Any {
        self
    }
}

/// Go `filterOutMaxTokens`: removes max-tokens opts from the slice. Child
/// providers may have different token limits than the parent router.
fn filter_out_max_tokens(opts: &[Opt]) -> Vec<Opt> {
    opts.iter()
        .filter(|opt| {
            // Go skips nil opts; an opt setting a non-zero max_tokens is
            // dropped.
            opt.as_ref().is_some_and(|f| {
                let mut probe = options::ModelOptions::default();
                f(&mut probe);
                probe.max_tokens() == 0
            })
        })
        .cloned()
        .collect()
}

/// Go `getLastUserMessage`: the content of the most recent user message.
fn get_last_user_message(messages: &[Message]) -> String {
    messages
        .iter()
        .rev()
        .find(|m| m.role == ruagent_core::chat::MessageRole::User)
        .map(|m| m.content.clone())
        .unwrap_or_default()
}

#[cfg(test)]
pub(crate) mod tests;
