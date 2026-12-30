//! Port of docker-agent `pkg/runtime/modelcatalog/catalog.go`.
//!
//! Ported: wire types, choice decoration, credential discovery, models.dev
//! choice filtering/deduplication, metadata application, and every
//! `catalog_test.go` scenario.
//!
//! `AvailableModels` covers configured models (with context-window
//! inheritance), live gateway discovery (falling back to the catalogue),
//! Docker Model Runner discovery through the injected `list_dmr`, and the
//! models.dev catalogue. The platform models.dev record has no
//! pricing fields yet, so metadata prices remain zero until that type grows
//! them; `catalog_test.go` does not exercise pricing.

use std::collections::{BTreeMap, HashSet};
use std::sync::Arc;

use async_trait::async_trait;
use ruagent_config::latest::{self, ModelConfig, ProviderConfig};
use ruagent_core::{Context, Result};
use ruagent_model::provider::dmr::dmrmodels::{Metadata as DmrMetadata, Model as DmrModel};
use ruagent_platform::environment::{DynProvider, NoEnvProvider, Provider as EnvProvider};
use ruagent_platform::modelsdev::{self, Model};
use serde::{Deserialize, Serialize};
use std::time::{Duration, Instant};

/// Go `modelcatalog.ModelChoice`.
///
/// JSON tags are part of the public wire format used by
/// `GET /api/sessions/:id/models`; renaming a tag is a breaking change.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct ModelChoice {
    /// The display name (config key).
    #[serde(default)]
    pub name: String,
    /// The model reference used internally (e.g., "my_model" or "openai/gpt-4o").
    #[serde(rename = "ref", default)]
    pub r#ref: String,
    /// The provider name (e.g., "openai", "anthropic").
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub provider: String,
    /// The specific model name (e.g., "gpt-4o", "claude-sonnet-4-0").
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub model: String,
    /// This is the agent's configured default model.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub is_default: bool,
    /// This is the currently active model for the agent.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub is_current: bool,
    /// This is a custom model from the session history (not from config).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub is_custom: bool,
    /// This is a model from the models.dev catalog.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub is_catalog: bool,

    // Local model metadata reported by Docker Model Runner.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub architecture: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub parameters: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub quantization: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub size: String,

    // The fields below are populated (best-effort) from the models.dev
    // catalog. They are optional and may all be zero/empty when no
    // catalog entry is found for the model.
    /// The model family (e.g., "claude", "gpt").
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub family: String,
    /// The price (in USD) per 1M input tokens.
    #[serde(default, skip_serializing_if = "is_zero_f")]
    pub input_cost: f64,
    /// The price (in USD) per 1M output tokens.
    #[serde(default, skip_serializing_if = "is_zero_f")]
    pub output_cost: f64,
    /// The price (in USD) per 1M cached input tokens.
    #[serde(default, skip_serializing_if = "is_zero_f")]
    pub cache_read_cost: f64,
    /// The price (in USD) per 1M cache-write tokens.
    #[serde(default, skip_serializing_if = "is_zero_f")]
    pub cache_write_cost: f64,
    /// The maximum context window size in tokens.
    #[serde(default, skip_serializing_if = "is_zero_i")]
    pub context_limit: i64,
    /// The maximum number of tokens the model can produce in a single
    /// response.
    #[serde(default, skip_serializing_if = "is_zero_i")]
    pub output_limit: i64,
    /// The input modalities supported by the model (e.g., "text", "image",
    /// "audio").
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub input_modalities: Vec<String>,
    /// The output modalities the model can produce.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub output_modalities: Vec<String>,
}

fn is_zero_f(v: &f64) -> bool {
    *v == 0.0
}

fn is_zero_i(v: &i64) -> bool {
    *v == 0
}

/// Go `modelcatalog.SessionModelsResponse`. `current_model_ref` is the active
/// override for the named agent (empty when the agent is using its configured
/// default).
///
/// Deviation: Go serializes a nil `Models` slice as `null`; the Rust port
/// always emits `[]`.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct SessionModelsResponse {
    #[serde(default)]
    pub agent: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub current_model_ref: String,
    #[serde(default)]
    pub models: Vec<ModelChoice>,
}

/// Go `modelcatalog.Config`, narrowed to the fields used by `catalog.go` and
/// its tests. Discovery backends (gateway/DMR) remain separate slices.
#[derive(Clone)]
pub struct Config {
    /// Go `AgentDefaultModels`: agent name → configured default model ref.
    pub agent_default_models: BTreeMap<String, String>,
    pub models: BTreeMap<String, ModelConfig>,
    pub providers: BTreeMap<String, ProviderConfig>,
    pub models_gateway: String,
    pub env_provider: DynProvider,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            agent_default_models: BTreeMap::new(),
            models: BTreeMap::new(),
            providers: BTreeMap::new(),
            models_gateway: String::new(),
            env_provider: Arc::new(NoEnvProvider),
        }
    }
}

/// Go `modelcatalog.Store`: catalog tests need model lookup plus a complete
/// database walk. The platform store is flat, so `all_models` is the database
/// view without introducing a second model representation.
#[async_trait]
pub trait Store: Send + Sync {
    async fn get_model(&self, ctx: &Context, id: &modelsdev::Id) -> Result<Model>;
    async fn all_models(&self, ctx: &Context) -> Result<Vec<(String, String, Model)>>;
}

#[async_trait]
impl Store for modelsdev::Store {
    async fn get_model(&self, _ctx: &Context, id: &modelsdev::Id) -> Result<Model> {
        modelsdev::Store::get_model(self, id).map_err(|e| anyhow::anyhow!(e).into())
    }

    async fn all_models(&self, _ctx: &Context) -> Result<Vec<(String, String, Model)>> {
        Ok(modelsdev::Store::all_models(self)
            .into_iter()
            .map(|(provider, id, model)| (provider.to_string(), id.to_string(), model.clone()))
            .collect())
    }
}

/// Go `modelcatalog.Catalog` fields used by credential filtering and the
/// models.dev choice builder.
#[derive(Clone, Default)]
pub struct Catalog {
    pub config: Option<Config>,
    pub store: Option<Arc<dyn Store>>,
}

/// Go `Catalog.ListDMR` plus the `gatewayModels` / `dmrModels` discovery
/// caches. Deviation: kept beside the [`Catalog`] (whose literal shape
/// tests pin) and passed to [`Catalog::available_models_with`]; keep one per
/// catalogue so results are reused for their TTL.
#[derive(Clone, Default)]
pub struct Discovery {
    /// Lists the models pulled in Docker Model Runner; `None` skips DMR
    /// discovery (Go's nil).
    pub list_dmr: Option<ListDmr>,
    gateway_models: Arc<DiscoveryCache<Vec<String>>>,
    dmr_models: Arc<DiscoveryCache<Vec<DmrModel>>>,
}

/// Go `Catalog.ListDMR`.
pub type ListDmr = Arc<
    dyn Fn(Context) -> futures::future::BoxFuture<'static, Result<Vec<DmrModel>>> + Send + Sync,
>;

/// Go `gatewayModelsTTL`.
const GATEWAY_MODELS_TTL: Duration = Duration::from_secs(5 * 60);
/// Go `dmrModelsTTL`.
const DMR_MODELS_TTL: Duration = Duration::from_secs(60);

/// Go `discoveryCache`: caches results and failures, never a caller's
/// cancellation. Concurrent misses are serialised, like Go's singleflight.
struct DiscoveryCache<T> {
    state: tokio::sync::Mutex<Option<(Instant, std::result::Result<T, String>)>>,
}

impl<T> Default for DiscoveryCache<T> {
    fn default() -> Self {
        Self {
            state: tokio::sync::Mutex::new(None),
        }
    }
}

impl<T: Clone> DiscoveryCache<T> {
    async fn get<F>(&self, ctx: &Context, ttl: Duration, fetch: F) -> std::result::Result<T, String>
    where
        F: std::future::Future<Output = std::result::Result<T, String>>,
    {
        let mut state = self.state.lock().await;
        if let Some((at, value)) = state.as_ref() {
            if at.elapsed() < ttl {
                return value.clone();
            }
        }
        let value = fetch.await;
        if value.is_ok() || !ctx.is_cancelled() {
            *state = Some((Instant::now(), value.clone()));
        }
        value
    }
}

/// Go `DecorateModelChoices`: marks the active selection with `is_current`
/// and appends any custom (provider/model) refs from the session history that
/// the runtime does not already expose. It is used by every consumer that
/// wants to render a model picker (the TUI App, the HTTP
/// `/sessions/:id/models` endpoint, …) so they all agree on which entry is
/// current and what the final list looks like.
///
/// `current_ref` is the model override active for the agent ("" when none),
/// and `custom_refs` is the session's CustomModelsUsed history.
///
/// The input slice is never mutated (taken by shared reference): callers can
/// safely pass a slice that is shared with or backed by an internal cache.
pub fn decorate_model_choices(
    models: &[ModelChoice],
    current_ref: &str,
    custom_refs: &[String],
) -> Vec<ModelChoice> {
    // Defensive copy: AvailableModels implementations may return a slice
    // backed by an internal cache. Mutating its is_current flag in place
    // would leak picker state across sessions/agents.
    let mut result = Vec::with_capacity(models.len() + custom_refs.len() + 1);
    result.extend_from_slice(models);

    let mut existing_refs: HashSet<String> = HashSet::new();
    for m in &result {
        existing_refs.insert(m.r#ref.clone());
    }

    let mut current_found = current_ref.is_empty();
    for m in &mut result {
        if !current_ref.is_empty() {
            if m.r#ref == current_ref {
                m.is_current = true;
                current_found = true;
            }
        } else {
            m.is_current = m.is_default;
        }
    }

    for r in custom_refs {
        if !existing_refs.insert(r.clone()) {
            continue;
        }
        let (prov, name) = cut_ref(r);
        let is_current = r == current_ref;
        if is_current {
            current_found = true;
        }
        result.push(ModelChoice {
            name: r.clone(),
            r#ref: r.clone(),
            provider: prov.into(),
            model: name.into(),
            is_current,
            is_custom: true,
            ..Default::default()
        });
    }

    // If the override points at an inline provider/model not in the
    // runtime's list nor in the session's history, fabricate a synthetic
    // choice so the picker can still highlight the active selection.
    if !current_found && current_ref.contains('/') {
        let (prov, name) = cut_ref(current_ref);
        result.push(ModelChoice {
            name: current_ref.into(),
            r#ref: current_ref.into(),
            provider: prov.into(),
            model: name.into(),
            is_current: true,
            is_custom: true,
            ..Default::default()
        });
    }

    result
}

/// Go `strings.Cut(ref, "/")`: split at the first slash; a ref without one
/// keeps the whole string as the provider and an empty model.
fn cut_ref(r: &str) -> (&str, &str) {
    match r.split_once('/') {
        Some((prov, name)) => (prov, name),
        None => (r, ""),
    }
}

/// Go `isEmbeddingModel`: embedding models are not suitable for chat, keyed
/// off the family or name fields from models.dev.
pub fn is_embedding_model(family: &str, name: &str) -> bool {
    family.to_lowercase().contains("embed") || name.to_lowercase().contains("embed")
}

/// Go `mapModelsDevProvider`: maps a models.dev provider ID to a docker
/// agent provider name; returns the name and whether it's supported. Uses
/// catalog metadata to include providers that need no endpoint configuration.
pub fn map_models_dev_provider(provider_id: &str) -> (String, bool) {
    if ruagent_platform::catalog::is_catalog_provider(provider_id) {
        (provider_id.to_string(), true)
    } else {
        (String::new(), false)
    }
}

/// Go `deliverableInputModalities`: a copy of the models.dev input modalities
/// without those the provider's catalog entry marks unsupported, so the
/// picker never advertises an attachment the request would drop.
///
/// Deviation: Go compares with `strings.EqualFold` (Unicode); modalities are
/// ASCII, so the port uses `eq_ignore_ascii_case`.
pub fn deliverable_input_modalities(provider_id: &str, input: &[String]) -> Vec<String> {
    let unsupported = &ruagent_platform::catalog::lookup(provider_id).unsupported_input_modalities;
    input
        .iter()
        .filter(|m| !unsupported.iter().any(|u| u.eq_ignore_ascii_case(m)))
        .cloned()
        .collect()
}

const BEDROCK_CREDENTIAL_INDICATORS: &[&str] = &[
    "AWS_ACCESS_KEY_ID",
    "AWS_PROFILE",
    "AWS_DEFAULT_PROFILE",
    "AWS_WEB_IDENTITY_TOKEN_FILE",
    "AWS_CONTAINER_CREDENTIALS_RELATIVE_URI",
    "AWS_ROLE_ARN",
];

fn api_credential_indicators(api_type: &str) -> &'static [&'static str] {
    match api_type {
        "google" => &["GOOGLE_GENAI_USE_VERTEXAI"],
        "amazon-bedrock" => BEDROCK_CREDENTIAL_INDICATORS,
        _ => &[],
    }
}

fn credential_configured(name: &str, value: &str) -> bool {
    if name == "GOOGLE_GENAI_USE_VERTEXAI" {
        return matches!(value.to_ascii_lowercase().as_str(), "1" | "t" | "true");
    }
    !value.is_empty()
}

impl Catalog {
    /// Go `getAvailableProviders`: direct credential discovery, independent
    /// of a configured models gateway, plus local providers and Anthropic WIF.
    pub async fn get_available_providers(&self, ctx: &Context) -> HashSet<String> {
        let Some(config) = &self.config else {
            return HashSet::new();
        };
        let mut available = HashSet::new();
        for alias in ruagent_platform::catalog::ordered() {
            let mut configured = false;
            for key in alias
                .token_env_vars
                .iter()
                .map(String::as_str)
                .chain(api_credential_indicators(&alias.api_type).iter().copied())
            {
                let value = config.env_provider.get(ctx, key).await.unwrap_or_default();
                if credential_configured(key, &value) {
                    configured = true;
                    break;
                }
            }
            if !configured {
                continue;
            }
            let mut resolved = true;
            for key in ruagent_platform::environment::refs(&alias.base_url) {
                if config
                    .env_provider
                    .get(ctx, &key)
                    .await
                    .unwrap_or_default()
                    .is_empty()
                {
                    resolved = false;
                    break;
                }
            }
            if resolved {
                available.insert(alias.name.clone());
            }
        }

        if config
            .models
            .values()
            .any(|m| model_has_anthropic_auth(m, &config.providers))
        {
            available.insert("anthropic".to_string());
        }
        available.insert("dmr".to_string());
        available.insert("ollama".to_string());
        available
    }

    /// Go `buildCatalogChoices`: filters the models.dev database by provider
    /// availability, chat suitability, exclusions, and configured duplicates.
    pub async fn build_catalog_choices(&self, ctx: &Context) -> Vec<ModelChoice> {
        let (Some(config), Some(store)) = (&self.config, &self.store) else {
            return Vec::new();
        };
        let Ok(models) = store.all_models(ctx).await else {
            return Vec::new();
        };

        let mut existing_refs = HashSet::new();
        for (name, model) in &config.models {
            existing_refs.insert(name.clone());
            if !model.provider.is_empty() && !model.model.is_empty() {
                let provider = if config.providers.contains_key(&model.provider) {
                    model.provider.as_str()
                } else {
                    modelsdev::canonical_provider_id(&model.provider)
                };
                existing_refs.insert(format!("{provider}/{}", model.model));
            }
        }

        let available = self.get_available_providers(ctx).await;
        if available.is_empty() {
            return Vec::new();
        }

        let mut choices = Vec::new();
        for (provider_id, model_id, model) in models {
            let (provider, supported) = map_models_dev_provider(&provider_id);
            if !supported || !available.contains(&provider) {
                continue;
            }
            if ruagent_platform::catalog::is_catalog_model_excluded(&provider, &model_id)
                || !model.modalities.output.iter().any(|m| m == "text")
                || is_embedding_model(&model.family, &model.name)
            {
                continue;
            }
            let model_ref = format!("{provider}/{model_id}");
            if !existing_refs.insert(model_ref.clone()) {
                continue;
            }
            let mut choice = ModelChoice {
                name: model.name.clone(),
                r#ref: model_ref,
                provider,
                model: model_id,
                is_catalog: true,
                ..Default::default()
            };
            apply_catalog_metadata(&mut choice, &model);
            choices.push(choice);
        }
        choices
    }

    /// Go `populateCatalogMetadata`: best-effort metadata lookup.
    pub async fn populate_catalog_metadata(
        &self,
        ctx: &Context,
        choice: &mut ModelChoice,
        provider: &str,
        model: &str,
    ) {
        let Some(store) = &self.store else { return };
        if let Ok(metadata) = store
            .get_model(ctx, &modelsdev::new_id(provider, model))
            .await
        {
            apply_catalog_metadata(choice, &metadata);
        }
    }
}

impl Catalog {
    /// Go `AvailableModels`: the configured models (the agent's default
    /// marked), then models.dev entries filtered by available credentials.
    /// Live gateway and Docker Model Runner discovery are not ported, so a
    /// configured models gateway falls back to the catalogue like Go does
    /// when the gateway exposes no `/v1/models`.
    pub async fn available_models(&self, ctx: &Context, agent_name: &str) -> Vec<ModelChoice> {
        self.available_models_with(ctx, agent_name, &Discovery::default())
            .await
    }

    /// [`Catalog::available_models`] with gateway and DMR discovery state.
    pub async fn available_models_with(
        &self,
        ctx: &Context,
        agent_name: &str,
        discovery: &Discovery,
    ) -> Vec<ModelChoice> {
        let Some(config) = &self.config else {
            tracing::debug!("Runtime available models skipped; model switching not configured");
            return Vec::new();
        };
        let current_default = config
            .agent_default_models
            .get(agent_name)
            .map(String::as_str)
            .unwrap_or_default();
        let mut choices = Vec::with_capacity(config.models.len());
        for (name, cfg) in &config.models {
            let mut choice = ModelChoice {
                name: name.clone(),
                r#ref: name.clone(),
                provider: cfg.provider.clone(),
                model: cfg.display_or_model().to_string(),
                is_default: name == current_default,
                ..Default::default()
            };
            if !cfg.provider.is_empty() && !cfg.model.is_empty() {
                self.populate_catalog_metadata(ctx, &mut choice, &cfg.provider, &cfg.model)
                    .await;
            }
            // A config-declared price table overrides the catalogue's.
            if let Some(cost) = &cfg.cost {
                choice.input_cost = cost.input;
                choice.output_cost = cost.output;
                choice.cache_read_cost = cost.cache_read;
                choice.cache_write_cost = cost.cache_write;
            }
            self.apply_configured_context_window(&mut choice, cfg);
            choices.push(choice);
        }
        // Prefer live gateway discovery: the picker then shows only what the
        // gateway serves. Without `/v1/models`, fall back to the catalogue.
        if !config.models_gateway.is_empty() {
            if let Some(gateway) = self.build_gateway_choices(ctx, discovery).await {
                choices.extend(gateway);
                return choices;
            }
        }
        // Models pulled in Docker Model Runner are not in models.dev.
        let dmr = self.build_dmr_choices(ctx, discovery).await;
        self.populate_dmr_choices(ctx, discovery, &mut choices)
            .await;
        choices.extend(dmr);
        choices.extend(self.build_catalog_choices(ctx).await);
        choices
    }

    /// Go `listGatewayModels`: the gateway's `/v1/models`, cached.
    async fn list_gateway_models(
        &self,
        ctx: &Context,
        discovery: &Discovery,
    ) -> std::result::Result<Vec<String>, String> {
        let Some(config) = &self.config else {
            return Ok(Vec::new());
        };
        let env: Arc<dyn ruagent_model::config::environment::Provider> =
            Arc::new(super::model_switcher::ModelEnvBridge {
                ctx: ctx.clone(),
                inner: config.env_provider.clone(),
            });
        let started = Instant::now();
        let models = discovery
            .gateway_models
            .get(ctx, GATEWAY_MODELS_TTL, async {
                ruagent_model::provider::modelsgateway::discovery::list_models(
                    ctx,
                    &config.models_gateway,
                    Some(env),
                )
                .await
                .map_err(|e| e.to_string())
            })
            .await;
        tracing::debug!(duration = ?started.elapsed(), models = models.as_ref().map_or(0, Vec::len), error = ?models.as_ref().err(), "Gateway model discovery completed");
        models
    }

    /// Go `buildGatewayChoices`: the gateway's models, deduplicated against
    /// the configured ones. `None` (unreachable, unsupported or empty)
    /// means fall back to the models.dev catalogue.
    async fn build_gateway_choices(
        &self,
        ctx: &Context,
        discovery: &Discovery,
    ) -> Option<Vec<ModelChoice>> {
        use ruagent_model::provider::modelsgateway::normalize::{
            Metadata, MetadataFunc, normalize_ids,
        };
        let config = self.config.as_ref()?;
        let ids = match self.list_gateway_models(ctx, discovery).await {
            Ok(ids) => ids,
            Err(e) => {
                tracing::debug!(error = %e, "Gateway model discovery failed, falling back to catalog");
                return None;
            }
        };
        if ids.is_empty() {
            tracing::debug!("Gateway returned no models, falling back to catalog");
            return None;
        }
        // The normaliser's lookup is synchronous: resolve catalogue entries
        // first, splitting IDs the way it does.
        let mut metas: std::collections::HashMap<String, Model> = std::collections::HashMap::new();
        if let Some(store) = &self.store {
            for id in &ids {
                let (prov, model) = id.split_once('/').unwrap_or(("openai", id));
                let key = format!("{}/{model}", prov.to_lowercase());
                if metas.contains_key(&key) {
                    continue;
                }
                if let Ok(m) = store
                    .get_model(ctx, &modelsdev::new_id(&prov.to_lowercase(), model))
                    .await
                {
                    metas.insert(key, m);
                }
            }
        }
        let snapshot = Arc::new(metas);
        let lookup_metas = snapshot.clone();
        let lookup: MetadataFunc = Arc::new(move |_: &Context, prov: &str, model: &str| {
            lookup_metas
                .get(&format!("{prov}/{model}"))
                .map(|m| Metadata {
                    family: m.family.clone(),
                    output_modalities: m.modalities.output.clone(),
                })
        });
        let lookup = self.store.as_ref().map(|_| lookup);
        let refs = normalize_ids(ctx, &ids, lookup.as_ref());
        let mut existing = configured_model_refs(&config.models);
        let mut choices = Vec::with_capacity(refs.len());
        for r in refs {
            let model_ref = r.to_string();
            if !existing.insert(model_ref.clone()) {
                continue;
            }
            let mut choice = ModelChoice {
                name: r.model.clone(),
                r#ref: model_ref.clone(),
                provider: r.provider,
                model: r.model,
                is_catalog: true,
                ..Default::default()
            };
            if let Some(meta) = snapshot.get(&model_ref) {
                if !meta.name.is_empty() {
                    choice.name = meta.name.clone();
                }
                apply_catalog_metadata(&mut choice, meta);
            }
            choices.push(choice);
        }
        tracing::debug!(count = choices.len(), "Built gateway model choices");
        Some(choices)
    }

    /// Go `listDMRModels`: the models pulled in Docker Model Runner, cached.
    async fn list_dmr_models(
        &self,
        ctx: &Context,
        discovery: &Discovery,
    ) -> std::result::Result<Vec<DmrModel>, String> {
        let Some(list) = &discovery.list_dmr else {
            return Ok(Vec::new());
        };
        let started = Instant::now();
        let models = discovery
            .dmr_models
            .get(ctx, DMR_MODELS_TTL, async {
                list(ctx.clone()).await.map_err(|e| e.to_string())
            })
            .await;
        tracing::debug!(duration = ?started.elapsed(), models = models.as_ref().map_or(0, Vec::len), error = ?models.as_ref().err(), "DMR model discovery completed");
        models
    }

    /// Go `buildDMRChoices`: one choice per pulled DMR model not already
    /// configured; empty when DMR is not installed or unreachable.
    async fn build_dmr_choices(&self, ctx: &Context, discovery: &Discovery) -> Vec<ModelChoice> {
        let Some(config) = &self.config else {
            return Vec::new();
        };
        let models = match self.list_dmr_models(ctx, discovery).await {
            Ok(m) => m,
            Err(e) => {
                tracing::debug!(error = %e, "DMR model discovery failed, skipping DMR picker entries");
                return Vec::new();
            }
        };
        let mut existing = configured_model_refs(&config.models);
        let mut choices = Vec::with_capacity(models.len());
        for model in models {
            let id = model.id.clone();
            // DMR IDs ("ai/qwen3:latest") contain slashes; the ref cuts on
            // the first one, so it round-trips to provider dmr.
            let model_ref = format!("dmr/{id}");
            // Resolve metadata first so a catalogue embedding family is
            // filtered even when the ID does not say "embed".
            let meta = match &self.store {
                Some(store) => store
                    .get_model(ctx, &modelsdev::new_id("dmr", &id))
                    .await
                    .ok(),
                None => None,
            };
            let family = meta.as_ref().map_or("", |m| m.family.as_str());
            if is_embedding_model(family, &id) || !existing.insert(model_ref.clone()) {
                continue;
            }
            let mut choice = ModelChoice {
                name: id.clone(),
                r#ref: model_ref,
                provider: "dmr".into(),
                model: id,
                // Discovered, so it groups with gateway/catalogue entries.
                is_catalog: true,
                ..Default::default()
            };
            if let Some(meta) = &meta {
                if !meta.name.is_empty() {
                    choice.name = meta.name.clone();
                }
                apply_catalog_metadata(&mut choice, meta);
            }
            apply_dmr_metadata(&mut choice, model.metadata.as_ref());
            choices.push(choice);
        }
        tracing::debug!(count = choices.len(), "Built DMR model choices");
        choices
    }

    /// Go `populateDMRChoices`: configured dmr models at the default
    /// endpoint take the runner's metadata; explicit endpoints never
    /// inherit another runner's.
    async fn populate_dmr_choices(
        &self,
        ctx: &Context,
        discovery: &Discovery,
        choices: &mut [ModelChoice],
    ) {
        let Some(config) = &self.config else { return };
        if !config.models_gateway.is_empty() {
            return;
        }
        let Ok(models) = self.list_dmr_models(ctx, discovery).await else {
            return;
        };
        let metadata: std::collections::HashMap<&str, Option<&DmrMetadata>> = models
            .iter()
            .map(|m| (m.id.as_str(), m.metadata.as_ref()))
            .collect();
        for choice in choices.iter_mut() {
            let Some(cfg) = config.models.get(&choice.r#ref) else {
                continue;
            };
            if cfg.provider != "dmr" || !cfg.base_url.is_empty() {
                continue;
            }
            let meta = metadata
                .get(cfg.model.as_str())
                .copied()
                .flatten()
                .or_else(|| {
                    metadata
                        .get(format!("{}:latest", cfg.model).as_str())
                        .copied()
                        .flatten()
                });
            apply_dmr_metadata(choice, meta);
            self.apply_configured_context_window(choice, cfg);
        }
    }

    /// Go `applyConfiguredContextWindow`: a declared context window (or a
    /// dmr `context_size`, inherited from the custom provider when the model
    /// does not set it) wins over the catalogue's limit.
    fn apply_configured_context_window(&self, choice: &mut ModelChoice, cfg: &ModelConfig) {
        let Some(config) = &self.config else { return };
        let mut resolved = cfg.clone();
        resolved.provider =
            ruagent_model::provider::defaults::resolve_type(cfg, Some(&config.providers));
        if !resolved.provider_opts.contains_key("context_size") {
            if let Some(size) = config
                .providers
                .get(&cfg.provider)
                .and_then(|p| p.provider_opts.get("context_size"))
            {
                resolved
                    .provider_opts
                    .insert("context_size".into(), size.clone());
            }
        }
        let n = resolved.effective_context_window();
        if n > 0 {
            choice.context_limit = n;
        }
    }
}

/// Go `applyDMRMetadata`: the runner's packaging details; a declared
/// context window wins over the catalogue's.
fn apply_dmr_metadata(choice: &mut ModelChoice, metadata: Option<&DmrMetadata>) {
    let Some(m) = metadata else { return };
    if m.context_window > 0 {
        choice.context_limit = i64::from(m.context_window);
    }
    choice.architecture = m.architecture.clone();
    choice.parameters = m.parameters.clone();
    choice.quantization = m.quantization.clone();
    choice.size = m.size.clone();
}

/// Go `configuredModelRefs`: configured names and their literal
/// `provider/model` refs, which gateway and DMR discovery compare against.
pub fn configured_model_refs(models: &BTreeMap<String, ModelConfig>) -> HashSet<String> {
    let mut refs = HashSet::with_capacity(models.len() * 2);
    for (name, cfg) in models {
        refs.insert(name.clone());
        if !cfg.provider.is_empty() && !cfg.model.is_empty() {
            refs.insert(format!("{}/{}", cfg.provider, cfg.model));
        }
    }
    refs
}

/// Go `modelHasAnthropicAuth`: the model (or its provider) is Anthropic and
/// carries workload-identity auth.
fn model_has_anthropic_auth(m: &ModelConfig, providers: &BTreeMap<String, ProviderConfig>) -> bool {
    latest::effective_provider_type(m, providers) == "anthropic"
        && latest::effective_auth(m, providers).is_some()
}

/// Go `applyCatalogMetadata`: a model without a price table leaves the
/// cost fields untouched.
fn apply_catalog_metadata(choice: &mut ModelChoice, model: &Model) {
    choice.family = model.family.clone();
    if let Some(cost) = &model.cost {
        choice.input_cost = cost.input;
        choice.output_cost = cost.output;
        choice.cache_read_cost = cost.cache_read;
        choice.cache_write_cost = cost.cache_write;
    }
    choice.context_limit = model.limit.context;
    choice.output_limit = model.limit.output;
    choice.input_modalities =
        deliverable_input_modalities(&choice.provider, &model.modalities.input);
    choice.output_modalities = model.modalities.output.clone();
}

#[cfg(test)]
mod tests {
    use super::*;

    // Edge extra: Go copies `Model.Cost` into the choice (catalog.go:454);
    // no catalog_test.go case supplies pricing.
    #[test]
    fn apply_catalog_metadata_copies_cost() {
        let m = Model {
            cost: Some(modelsdev::Cost {
                input: 3.0,
                output: 15.0,
                cache_read: 0.3,
                cache_write: 3.75,
                ..Default::default()
            }),
            ..Default::default()
        };
        let mut c = choice("m", "p/m");
        apply_catalog_metadata(&mut c, &m);
        assert_eq!(
            (
                c.input_cost,
                c.output_cost,
                c.cache_read_cost,
                c.cache_write_cost
            ),
            (3.0, 15.0, 0.3, 3.75)
        );

        let mut c = choice("m", "p/m");
        c.input_cost = 1.0;
        apply_catalog_metadata(&mut c, &Model::default());
        assert_eq!(c.input_cost, 1.0, "no price table leaves costs untouched");
    }

    fn choice(name: &str, r#ref: &str) -> ModelChoice {
        ModelChoice {
            name: name.into(),
            r#ref: r#ref.into(),
            ..Default::default()
        }
    }

    // Go TestDecorateModelChoices/"default marked current when no override is set".
    #[test]
    fn decorate_default_marked_current_when_no_override_is_set() {
        let got = decorate_model_choices(
            &[
                ModelChoice {
                    name: "default".into(),
                    r#ref: "openai/gpt-4o-mini".into(),
                    is_default: true,
                    ..Default::default()
                },
                choice("other", "openai/gpt-4o"),
            ],
            "",
            &[],
        );
        assert_eq!(got.len(), 2);
        assert!(
            got[0].is_current,
            "the IsDefault model must be marked IsCurrent when no override is set"
        );
        assert!(!got[1].is_current);
    }

    // Go TestDecorateModelChoices/"override matching a known choice marks it current".
    #[test]
    fn decorate_override_matching_a_known_choice_marks_it_current() {
        let got = decorate_model_choices(
            &[
                ModelChoice {
                    name: "default".into(),
                    r#ref: "openai/gpt-4o-mini".into(),
                    is_default: true,
                    ..Default::default()
                },
                choice("other", "openai/gpt-4o"),
            ],
            "openai/gpt-4o",
            &[],
        );
        assert_eq!(got.len(), 2);
        assert!(
            !got[0].is_current,
            "default must not be marked current when an override is active"
        );
        assert!(got[1].is_current);
    }

    // Go TestDecorateModelChoices/"synthesizes choice for inline override not in list".
    #[test]
    fn decorate_synthesizes_choice_for_inline_override_not_in_list() {
        let got = decorate_model_choices(
            &[ModelChoice {
                name: "default".into(),
                r#ref: "openai/gpt-4o-mini".into(),
                is_default: true,
                ..Default::default()
            }],
            "anthropic/claude-sonnet-4-0",
            &[],
        );
        assert_eq!(got.len(), 2);
        assert_eq!(got[1].r#ref, "anthropic/claude-sonnet-4-0");
        assert_eq!(got[1].provider, "anthropic");
        assert_eq!(got[1].model, "claude-sonnet-4-0");
        assert!(got[1].is_current);
        assert!(got[1].is_custom);
    }

    // Go TestDecorateModelChoices/"appends custom refs from session history".
    #[test]
    fn decorate_appends_custom_refs_from_session_history() {
        let got = decorate_model_choices(
            &[ModelChoice {
                name: "default".into(),
                r#ref: "openai/gpt-4o-mini".into(),
                is_default: true,
                ..Default::default()
            }],
            "",
            &[
                "openai/gpt-4o".to_string(),
                "anthropic/claude-sonnet-4-0".to_string(),
            ],
        );
        assert_eq!(got.len(), 3);
        assert_eq!(got[0].r#ref, "openai/gpt-4o-mini");
        assert_eq!(got[1].r#ref, "openai/gpt-4o");
        assert!(got[1].is_custom);
        assert_eq!(got[2].r#ref, "anthropic/claude-sonnet-4-0");
        assert!(got[2].is_custom);
    }

    // Go TestDecorateModelChoices/"does not duplicate custom ref already in list".
    #[test]
    fn decorate_does_not_duplicate_custom_ref_already_in_list() {
        let got = decorate_model_choices(
            &[ModelChoice {
                name: "default".into(),
                r#ref: "openai/gpt-4o".into(),
                is_default: true,
                ..Default::default()
            }],
            "",
            &["openai/gpt-4o".to_string()],
        );
        assert_eq!(got.len(), 1);
        assert_eq!(got[0].r#ref, "openai/gpt-4o");
    }

    // Go TestDecorateModelChoices/"non-provider override does not synthesize
    // a fabricated choice": "my_model" is a config key (no slash); when not
    // in the runtime's list we should NOT fabricate a choice for it because
    // we have no provider/model breakdown to display.
    #[test]
    fn decorate_non_provider_override_does_not_synthesize_a_fabricated_choice() {
        let got = decorate_model_choices(
            &[ModelChoice {
                name: "default".into(),
                r#ref: "default".into(),
                is_default: true,
                ..Default::default()
            }],
            "my_model",
            &[],
        );
        assert_eq!(got.len(), 1);
        assert!(
            !got[0].is_current,
            "default must not be marked current when override is unknown"
        );
    }

    // Go TestDecorateModelChoices/"custom ref matching the active override is marked current".
    #[test]
    fn decorate_custom_ref_matching_the_active_override_is_marked_current() {
        let got = decorate_model_choices(
            &[ModelChoice {
                name: "default".into(),
                r#ref: "default".into(),
                is_default: true,
                ..Default::default()
            }],
            "openai/gpt-4o",
            &["openai/gpt-4o".to_string()],
        );
        assert_eq!(got.len(), 2);
        assert!(!got[0].is_current);
        assert_eq!(got[1].r#ref, "openai/gpt-4o");
        assert!(got[1].is_current);
        assert!(got[1].is_custom);
    }

    // Go TestDecorateModelChoices/"does not mutate the input slice":
    // AvailableModels implementations may return a slice backed by an
    // internal cache; mutating its IsCurrent flag in place would leak
    // state across sessions. The function must therefore never modify
    // the input slice or its underlying array.
    #[test]
    fn decorate_does_not_mutate_the_input_slice() {
        let input = vec![
            ModelChoice {
                name: "default".into(),
                r#ref: "openai/gpt-4o-mini".into(),
                is_default: true,
                ..Default::default()
            },
            choice("other", "openai/gpt-4o"),
        ];
        let orig = input.clone();

        let _ = decorate_model_choices(
            &input,
            "openai/gpt-4o",
            &["anthropic/claude-sonnet-4-0".to_string()],
        );

        assert_eq!(
            orig, input,
            "decorate_model_choices must not modify the input slice"
        );
    }

    // Edge cases beyond the Go suite:

    // Duplicate refs within the custom history are appended once (Go's
    // existingRefs gate covers both list membership and intra-list repeats).
    #[test]
    fn decorate_dedupes_repeated_custom_refs() {
        let got = decorate_model_choices(
            &[choice("default", "openai/gpt-4o-mini")],
            "",
            &["openai/gpt-4o".to_string(), "openai/gpt-4o".to_string()],
        );
        assert_eq!(got.len(), 2);
        assert_eq!(got[1].r#ref, "openai/gpt-4o");
    }

    // A stale is_current on a non-default input entry is cleared when no
    // override is set (the decoration rewrites every entry's flag).
    #[test]
    fn decorate_rewrites_stale_is_current_flags() {
        let got = decorate_model_choices(
            &[
                ModelChoice {
                    name: "default".into(),
                    r#ref: "openai/gpt-4o-mini".into(),
                    is_default: true,
                    ..Default::default()
                },
                ModelChoice {
                    name: "other".into(),
                    r#ref: "openai/gpt-4o".into(),
                    is_current: true, // stale from another agent/session
                    ..Default::default()
                },
            ],
            "",
            &[],
        );
        assert!(
            got[0].is_current,
            "the default follows the empty-override rule"
        );
        assert!(
            !got[1].is_current,
            "stale current must not survive the rewrite"
        );
    }

    // Refs with multiple slashes cut at the first slash (Go strings.Cut).
    #[test]
    fn decorate_multi_slash_ref_cuts_at_first_slash() {
        let got = decorate_model_choices(&[], "infer/acp/anthropic/claude", &[]);
        assert_eq!(got.len(), 1);
        assert_eq!(got[0].provider, "infer");
        assert_eq!(got[0].model, "acp/anthropic/claude");
        assert!(got[0].is_current);
        assert!(got[0].is_custom);
    }

    // Ref matching is exact (Go `==`), never case-insensitive.
    #[test]
    fn decorate_ref_matching_is_case_sensitive() {
        let got = decorate_model_choices(&[choice("other", "openai/gpt-4o")], "OpenAI/GPT-4o", &[]);
        assert_eq!(got.len(), 2);
        assert!(!got[0].is_current, "case-different override must not match");
        assert!(
            got[1].is_current,
            "the synthesized exact-match entry is current"
        );
        assert_eq!(got[1].provider, "OpenAI");
    }

    // Go TestIsEmbeddingModel.
    #[test]
    fn is_embedding_model_table() {
        let cases = [
            // Family-based detection
            ("text-embedding", "Text Embedding 3 Large", true),
            ("cohere-embed", "Embed v4.0", true),
            ("mistral-embed", "Mistral Embed", true),
            ("gemini-embedding", "Gemini Embedding", true),
            // Name-based fallback (empty family)
            ("", "Text Embedding 3 Large", true),
            ("", "Mistral Embed", true),
            // Non-embedding models
            ("gpt", "GPT-4o", false),
            ("claude-sonnet", "Claude Sonnet 4", false),
            ("llama", "Llama 3.1 70B", false),
            ("", "GPT-4o", false),
        ];
        for (family, model, want) in cases {
            assert_eq!(
                is_embedding_model(family, model),
                want,
                "{family:?}/{model:?}"
            );
        }
    }

    // Go TestMapModelsDevProvider.
    #[test]
    fn map_models_dev_provider_table() {
        let cases = [
            ("openai", "openai", true),
            ("anthropic", "anthropic", true),
            ("google", "google", true),
            ("mistral", "mistral", true),
            ("xai", "xai", true),
            ("amazon-bedrock", "amazon-bedrock", true),
            ("unsupported-provider", "", false),
            ("cohere", "", false),
        ];
        for (provider_id, want_provider, want_support) in cases {
            let (got_provider, got_support) = map_models_dev_provider(provider_id);
            assert_eq!(got_provider, want_provider, "{provider_id}");
            assert_eq!(got_support, want_support, "{provider_id}");
        }
    }

    fn env(vars: &[(&str, &str)]) -> DynProvider {
        Arc::new(ruagent_platform::environment::MapEnvProvider::new(
            vars.iter().copied(),
        ))
    }

    fn store(entries: Vec<(&str, &str, Model)>) -> Arc<dyn Store> {
        let mut store = modelsdev::Store::new();
        for (provider, id, model) in entries {
            store = store.with_model(modelsdev::new_id(provider, id), model);
        }
        Arc::new(store)
    }

    fn text_model(name: &str) -> Model {
        Model {
            name: name.to_string(),
            modalities: modelsdev::Modalities {
                output: vec!["text".to_string()],
                ..Default::default()
            },
            ..Default::default()
        }
    }

    // Go TestGetAvailableProviders (8 subcases).
    #[tokio::test]
    async fn get_available_providers_table() {
        let cases = vec![
            (
                "only openai key",
                vec![("OPENAI_API_KEY", "sk-test")],
                "",
                vec!["openai", "dmr", "ollama"],
            ),
            (
                "openai and anthropic keys",
                vec![
                    ("OPENAI_API_KEY", "sk-test"),
                    ("ANTHROPIC_API_KEY", "sk-ant-test"),
                ],
                "",
                vec!["openai", "anthropic", "dmr", "ollama"],
            ),
            (
                "with gateway - direct credentials still count",
                vec![
                    ("DOCKER_TOKEN", "test-token"),
                    ("OPENAI_API_KEY", "sk-test"),
                ],
                "https://gateway.example.com",
                vec!["openai", "dmr", "ollama"],
            ),
            (
                "with gateway but no token",
                vec![("OPENAI_API_KEY", "sk-test")],
                "https://gateway.example.com",
                vec!["openai", "dmr", "ollama"],
            ),
            (
                "aws access key for bedrock",
                vec![("AWS_ACCESS_KEY_ID", "AKIA...")],
                "",
                vec!["amazon-bedrock", "dmr", "ollama"],
            ),
            (
                "aws profile for bedrock",
                vec![("AWS_PROFILE", "my-profile")],
                "",
                vec!["amazon-bedrock", "dmr", "ollama"],
            ),
            (
                "aws web identity for bedrock (EKS/IRSA)",
                vec![("AWS_WEB_IDENTITY_TOKEN_FILE", "/var/run/secrets/token")],
                "",
                vec!["amazon-bedrock", "dmr", "ollama"],
            ),
            (
                "aws container credentials for bedrock (ECS)",
                vec![(
                    "AWS_CONTAINER_CREDENTIALS_RELATIVE_URI",
                    "/v2/credentials/...",
                )],
                "",
                vec!["amazon-bedrock", "dmr", "ollama"],
            ),
        ];
        for (name, vars, gateway, expected) in cases {
            let catalog = Catalog {
                config: Some(Config {
                    env_provider: env(&vars),
                    models_gateway: gateway.to_string(),
                    ..Default::default()
                }),
                ..Default::default()
            };
            let got = catalog
                .get_available_providers(&Context::background())
                .await;
            for provider in expected {
                assert!(got.contains(provider), "{name}: missing {provider}");
            }
        }
    }

    // Go TestGetAvailableProviders_GatewayDoesNotHardcodeProviders.
    #[tokio::test]
    async fn gateway_does_not_hardcode_providers() {
        let catalog = Catalog {
            config: Some(Config {
                env_provider: env(&[("DOCKER_TOKEN", "test-token")]),
                models_gateway: "https://gateway.example.com".to_string(),
                ..Default::default()
            }),
            ..Default::default()
        };
        let got = catalog
            .get_available_providers(&Context::background())
            .await;
        for provider in ["openai", "anthropic", "google", "mistral", "xai"] {
            assert!(!got.contains(provider), "{provider}");
        }
        assert!(got.contains("dmr"));
        assert!(got.contains("ollama"));
    }

    // Go TestGetAvailableProviders_TemplatedAlias (4 subcases).
    #[tokio::test]
    async fn templated_alias_requires_every_url_variable() {
        let cases = vec![
            (
                "token alone does not advertise Cloudflare",
                vec![("CLOUDFLARE_API_TOKEN", "cf-test")],
                vec![],
                vec!["cloudflare-workers-ai", "cloudflare-ai-gateway"],
            ),
            (
                "token and account id advertise workers-ai but not the gateway",
                vec![
                    ("CLOUDFLARE_API_TOKEN", "cf-test"),
                    ("CLOUDFLARE_ACCOUNT_ID", "acc-123"),
                ],
                vec!["cloudflare-workers-ai"],
                vec!["cloudflare-ai-gateway"],
            ),
            (
                "token, account and gateway ids advertise both",
                vec![
                    ("CLOUDFLARE_API_TOKEN", "cf-test"),
                    ("CLOUDFLARE_ACCOUNT_ID", "acc-123"),
                    ("CLOUDFLARE_GATEWAY_ID", "gw-9"),
                ],
                vec!["cloudflare-workers-ai", "cloudflare-ai-gateway"],
                vec![],
            ),
            (
                "static-URL alias is still advertised on its token alone",
                vec![("AI_GATEWAY_API_KEY", "vck-test")],
                vec!["vercel"],
                vec![],
            ),
        ];
        for (name, vars, present, absent) in cases {
            let catalog = Catalog {
                config: Some(Config {
                    env_provider: env(&vars),
                    ..Default::default()
                }),
                ..Default::default()
            };
            let got = catalog
                .get_available_providers(&Context::background())
                .await;
            for provider in present {
                assert!(got.contains(provider), "{name}: missing {provider}");
            }
            for provider in absent {
                assert!(!got.contains(provider), "{name}: unexpected {provider}");
            }
        }
    }

    fn wif_auth() -> latest::AuthConfig {
        latest::AuthConfig {
            r#type: latest::AUTH_TYPE_WORKLOAD_IDENTITY_FEDERATION.to_string(),
            federation: Some(latest::FederationAuthConfig {
                federation_rule_id: "fdrl_x".to_string(),
                organization_id: "org".to_string(),
                identity_token: Some(latest::IdentityTokenSourceConfig {
                    file: "/t".to_string(),
                    ..Default::default()
                }),
                ..Default::default()
            }),
        }
    }

    // Go TestGetAvailableProviders_AnthropicWIF (3 subcases).
    #[tokio::test]
    async fn anthropic_wif_marks_provider_available() {
        let mut model_level = Config {
            env_provider: env(&[]),
            ..Default::default()
        };
        model_level.models.insert(
            "claude".to_string(),
            ModelConfig {
                provider: "anthropic".to_string(),
                model: "claude-x".to_string(),
                auth: Some(wif_auth()),
                ..Default::default()
            },
        );
        let got = Catalog {
            config: Some(model_level),
            ..Default::default()
        }
        .get_available_providers(&Context::background())
        .await;
        assert!(got.contains("anthropic"), "model-level auth");

        let mut provider_level = Config {
            env_provider: env(&[]),
            ..Default::default()
        };
        provider_level.providers.insert(
            "claude".to_string(),
            ProviderConfig {
                provider: "anthropic".to_string(),
                auth: Some(wif_auth()),
                ..Default::default()
            },
        );
        provider_level.models.insert(
            "claude".to_string(),
            ModelConfig {
                provider: "claude".to_string(),
                model: "claude-x".to_string(),
                ..Default::default()
            },
        );
        let got = Catalog {
            config: Some(provider_level),
            ..Default::default()
        }
        .get_available_providers(&Context::background())
        .await;
        assert!(got.contains("anthropic"), "provider-level auth");

        let mut no_auth = Config {
            env_provider: env(&[]),
            ..Default::default()
        };
        no_auth.models.insert(
            "claude".to_string(),
            ModelConfig {
                provider: "anthropic".to_string(),
                model: "claude-x".to_string(),
                ..Default::default()
            },
        );
        let got = Catalog {
            config: Some(no_auth),
            ..Default::default()
        }
        .get_available_providers(&Context::background())
        .await;
        assert!(!got.contains("anthropic"), "no auth and no API key");
    }

    // Go TestBuildCatalogChoices.
    #[tokio::test]
    async fn build_catalog_choices_filters_and_marks_catalog_models() {
        let catalog = Catalog {
            store: Some(store(vec![
                ("openai", "gpt-4o", text_model("GPT-4o")),
                (
                    "openai",
                    "dall-e-3",
                    Model {
                        name: "DALL-E 3".to_string(),
                        modalities: modelsdev::Modalities {
                            output: vec!["image".to_string()],
                            ..Default::default()
                        },
                        ..Default::default()
                    },
                ),
                (
                    "openai",
                    "text-embedding-3-large",
                    Model {
                        name: "Text Embedding 3 Large".to_string(),
                        family: "text-embedding".to_string(),
                        modalities: modelsdev::Modalities {
                            output: vec!["text".to_string()],
                            ..Default::default()
                        },
                        ..Default::default()
                    },
                ),
                (
                    "anthropic",
                    "claude-sonnet-4-0",
                    text_model("Claude Sonnet 4"),
                ),
                ("unsupported", "some-model", text_model("Some Model")),
            ])),
            config: Some(Config {
                env_provider: env(&[
                    ("OPENAI_API_KEY", "sk-test"),
                    ("ANTHROPIC_API_KEY", "sk-ant-test"),
                ]),
                models: BTreeMap::from([(
                    "my_model".to_string(),
                    ModelConfig {
                        provider: "openai".to_string(),
                        model: "gpt-4o".to_string(),
                        ..Default::default()
                    },
                )]),
                ..Default::default()
            }),
        };
        let choices = catalog.build_catalog_choices(&Context::background()).await;
        let claude = choices
            .iter()
            .find(|choice| choice.r#ref == "anthropic/claude-sonnet-4-0")
            .expect("Claude Sonnet should be included");
        assert!(claude.is_catalog);
        assert_eq!(claude.name, "Claude Sonnet 4");
        assert!(!choices.iter().any(|c| c.r#ref == "openai/dall-e-3"));
        assert!(
            !choices
                .iter()
                .any(|c| c.r#ref == "openai/text-embedding-3-large")
        );
        assert!(!choices.iter().any(|c| c.provider == "unsupported"));
    }

    // Go TestBuildCatalogChoicesWithDuplicates.
    #[tokio::test]
    async fn build_catalog_choices_omits_configured_duplicates() {
        let catalog = Catalog {
            store: Some(store(vec![("openai", "gpt-4o", text_model("GPT-4o"))])),
            config: Some(Config {
                env_provider: env(&[("OPENAI_API_KEY", "sk-test")]),
                models: BTreeMap::from([(
                    "my_gpt4o".to_string(),
                    ModelConfig {
                        provider: "openai".to_string(),
                        model: "gpt-4o".to_string(),
                        ..Default::default()
                    },
                )]),
                ..Default::default()
            }),
        };
        let choices = catalog.build_catalog_choices(&Context::background()).await;
        assert!(!choices.iter().any(|c| c.r#ref == "openai/gpt-4o"));
    }

    // Go TestBuildCatalogChoices_CanonicalProviders (8 subcases).
    #[tokio::test]
    async fn build_catalog_choices_canonical_provider_aliases() {
        for legacy in ["fireworks", "together", "moonshot", "opencode-zen"] {
            for custom in [false, true] {
                let canonical = modelsdev::canonical_provider_id(legacy);
                let alias = ruagent_platform::catalog::find(canonical).unwrap();
                let token = alias.token_env_vars.first().unwrap().as_str();
                let mut config = Config {
                    env_provider: env(&[(token, "test-key")]),
                    models: BTreeMap::from([(
                        "mine".to_string(),
                        ModelConfig {
                            provider: legacy.to_string(),
                            model: "configured".to_string(),
                            ..Default::default()
                        },
                    )]),
                    ..Default::default()
                };
                if custom {
                    config.providers.insert(
                        legacy.to_string(),
                        ProviderConfig {
                            base_url: "https://custom.invalid/v1".to_string(),
                            ..Default::default()
                        },
                    );
                }
                let catalog = Catalog {
                    store: Some(store(vec![
                        (canonical, "configured", text_model("Configured")),
                        (canonical, "available", text_model("Available")),
                    ])),
                    config: Some(config),
                };
                let choices = catalog.build_catalog_choices(&Context::background()).await;
                assert_eq!(
                    choices.len(),
                    if custom { 2 } else { 1 },
                    "{legacy}/{custom}"
                );
                for choice in choices {
                    assert_eq!(choice.provider, canonical, "{legacy}/{custom}");
                    if !custom {
                        assert_eq!(choice.r#ref, format!("{canonical}/available"));
                    }
                }
            }
        }
    }

    // Go TestBuildCatalogChoices_OmitsExcludedCatalogModels (2 subcases).
    #[tokio::test]
    async fn build_catalog_choices_omits_excluded_models() {
        let env_config = || {
            Some(Config {
                env_provider: env(&[("INFERENCE_API_KEY", "test-key")]),
                ..Default::default()
            })
        };

        // embedded snapshot
        let snapshot = modelsdev::embedded::snapshot();
        let entries: Vec<(&str, &str, Model)> = snapshot
            .providers
            .iter()
            .flat_map(|(p, prov)| {
                prov.models.iter().map(move |(id, m)| {
                    // The flat platform store has its own `Model`; carry
                    // the fields the catalog reads.
                    let model = Model {
                        id: id.clone(),
                        name: m.name.clone(),
                        family: m.family.clone(),
                        reasoning: m.reasoning,
                        tool_call: m.tool_call,
                        cost: m.cost.clone(),
                        limit: modelsdev::Limit {
                            context: m.limit.context,
                            output: m.limit.output,
                        },
                        modalities: modelsdev::Modalities {
                            input: m.modalities.input.clone(),
                            output: m.modalities.output.clone(),
                        },
                    };
                    (p.as_str(), id.as_str(), model)
                })
            })
            .collect();
        let r = Catalog {
            store: Some(store(entries)),
            config: env_config(),
        };
        for choice in r.build_catalog_choices(&Context::background()).await {
            if choice.provider == "inference" {
                assert!(
                    !ruagent_platform::catalog::is_catalog_model_excluded(
                        "inference",
                        &choice.model
                    ),
                    "stale excluded model {:?} must not surface in runtime picker",
                    choice.r#ref
                );
            }
        }

        // mixed stale and valid models
        let entries = [
            "google/gemma-3",
            "meta/llama-3.2-1b-instruct",
            "meta/llama-3.2-3b-instruct",
            "glm-5.3",
        ]
        .into_iter()
        .map(|id| ("inference", id, text_model("Test Model")))
        .collect();
        let r = Catalog {
            store: Some(store(entries)),
            config: env_config(),
        };
        let mixed = r.build_catalog_choices(&Context::background()).await;
        assert_eq!(mixed.len(), 1);
        assert_eq!(mixed[0].r#ref, "inference/glm-5.3");
    }

    // Go TestCatalogMetadata_OmitsUnsupportedInputModalities.
    #[tokio::test]
    async fn catalog_metadata_omits_unsupported_input_modalities() {
        let all_inputs: Vec<String> = ["text", "image", "video", "audio", "pdf"]
            .iter()
            .map(|s| s.to_string())
            .collect();
        let gemini = Model {
            name: "Gemini 3.1 Pro Preview".to_string(),
            modalities: modelsdev::Modalities {
                input: all_inputs.clone(),
                output: vec!["text".to_string()],
            },
            ..Default::default()
        };
        let catalog = Catalog {
            store: Some(store(vec![
                (
                    "infer",
                    "infer/gemini-3.1-pro-preview:official",
                    gemini.clone(),
                ),
                ("google", "gemini-3.1-pro-preview", gemini.clone()),
            ])),
            config: Some(Config {
                env_provider: env(&[
                    ("INFER_API_KEY", "test-key"),
                    ("GOOGLE_API_KEY", "test-key"),
                ]),
                ..Default::default()
            }),
        };

        let inputs: BTreeMap<String, Vec<String>> = catalog
            .build_catalog_choices(&Context::background())
            .await
            .into_iter()
            .map(|choice| (choice.r#ref, choice.input_modalities))
            .collect();
        assert_eq!(
            inputs["infer/infer/gemini-3.1-pro-preview:official"],
            vec!["text", "image", "audio", "pdf"]
        );
        assert_eq!(inputs["google/gemini-3.1-pro-preview"], all_inputs);

        let mut configured = ModelChoice {
            provider: "infer".to_string(),
            ..Default::default()
        };
        catalog
            .populate_catalog_metadata(
                &Context::background(),
                &mut configured,
                "infer",
                "infer/gemini-3.1-pro-preview:official",
            )
            .await;
        assert_eq!(
            configured.input_modalities,
            vec!["text", "image", "audio", "pdf"]
        );
        assert_eq!(gemini.modalities.input, all_inputs);
    }

    // Wire format: Go json tags are the public API of
    // GET /api/sessions/:id/models.
    #[test]
    fn model_choice_wire_format_matches_go_json_tags() {
        let c = ModelChoice {
            name: "gpt".into(),
            r#ref: "openai/gpt-4o".into(),
            provider: "openai".into(),
            model: "gpt-4o".into(),
            is_default: true,
            is_current: true,
            context_limit: 128_000,
            input_modalities: vec!["text".into()],
            ..Default::default()
        };
        let v = serde_json::to_value(&c).unwrap();
        assert_eq!(v["name"], "gpt");
        assert_eq!(v["ref"], "openai/gpt-4o", "r#ref must serialize as \"ref\"");
        assert_eq!(v["provider"], "openai");
        assert_eq!(v["model"], "gpt-4o");
        assert_eq!(v["is_default"], true);
        assert_eq!(v["is_current"], true);
        assert_eq!(v["context_limit"], 128_000);
        assert_eq!(v["input_modalities"], serde_json::json!(["text"]));
        // omitempty: unset optional fields are absent.
        assert!(v.get("is_custom").is_none());
        assert!(v.get("is_catalog").is_none());
        assert!(v.get("input_cost").is_none());
        assert!(v.get("output_limit").is_none());
        assert!(v.get("family").is_none());
        assert!(v.get("architecture").is_none());
    }

    #[test]
    fn model_choice_roundtrips_go_shaped_json() {
        // JSON as produced by the Go endpoint.
        let json = r#"{"name":"default","ref":"openai/gpt-4o-mini","provider":"openai","model":"gpt-4o-mini","is_default":true,"is_current":true}"#;
        let c: ModelChoice = serde_json::from_str(json).unwrap();
        assert_eq!(c.name, "default");
        assert_eq!(c.r#ref, "openai/gpt-4o-mini");
        assert!(c.is_default && c.is_current);
        assert!(!c.is_custom && !c.is_catalog);
        assert!(c.input_modalities.is_empty());
        // Missing optional fields default to zero values, as Go unmarshal.
        let c2: ModelChoice = serde_json::from_str(r#"{"name":"x","ref":"y"}"#).unwrap();
        assert_eq!(c2.context_limit, 0);
        assert_eq!(c2.output_limit, 0);
        assert_eq!(c2.input_cost, 0.0);
        assert_eq!(c2.output_modalities, Vec::<String>::new());
    }

    #[test]
    fn session_models_response_wire_format() {
        let r = SessionModelsResponse {
            agent: "root".into(),
            ..Default::default()
        };
        let v = serde_json::to_value(&r).unwrap();
        assert_eq!(v["agent"], "root");
        assert!(v.get("current_model_ref").is_none(), "omitempty when empty");
        // Go emits null for a nil slice; the port emits [] (documented deviation).
        assert_eq!(v["models"], serde_json::json!([]));

        let back: SessionModelsResponse = serde_json::from_str(
            r#"{"agent":"root","current_model_ref":"openai/gpt-4o","models":[{"name":"a","ref":"b","is_custom":true}]}"#,
        )
        .unwrap();
        assert_eq!(back.current_model_ref, "openai/gpt-4o");
        assert_eq!(back.models.len(), 1);
        assert!(back.models[0].is_custom);
    }
}
