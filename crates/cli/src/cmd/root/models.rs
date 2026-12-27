//! Port of `cmd/root/models.go`: the `models list` command.
//!
//! Deviations from Go (tracked in docs/port/cli.md):
//! - `telemetry.TrackCommand` is a no-op in this port.
//! - Go's `RuntimeConfig.ModelsDevStore()` fetches (and disk-caches) the
//!   models.dev catalogue over HTTP; the Rust `modelsdev::Store` is an
//!   in-memory stand-in with the fetching catalogue deferred, so production
//!   listing falls back to per-provider defaults plus custom providers. The
//!   catalog walk, the gateway metadata lookup and the embedded-snapshot
//!   tests are driven through the `modelsdev_store` seam.
//! - Go's userconfig parses `providers` into typed configs at load time; the
//!   Rust userconfig keeps raw YAML values, so the port converts them here
//!   (invalid entries are skipped with a warning, doctor.rs precedent).
//! - Go mutates `catalog.Providers[alias].BaseURL` to point the live alias
//!   fetches at a test server; the Rust catalog is a static OnceLock, so the
//!   tests use the `alias_base_url_overrides` seam instead.
//! - Go's `strings.EqualFold` is applied as ASCII case folding (provider names
//!   are ASCII); the row-filter precedence is unchanged.

use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::io::Write;
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use clap::{Args, Subcommand};
use ruagent_config::latest::{self, ProviderConfig};
use ruagent_configload::config::{auto_model_config, default_models, discovery_available_providers};
use ruagent_core::Context;
use ruagent_model::config::environment as mirror_env;
use ruagent_model::provider::modelsgateway::discovery::list_models;
use ruagent_model::provider::modelsgateway::normalize::{normalize_ids, Metadata, MetadataFunc};
use ruagent_platform::catalog;
use ruagent_platform::environment::{
    self, default_sources_with, expand, source_providers, DynProvider, EnvFilesProvider,
    PrefixedProvider, Source,
};
use ruagent_platform::httpclient::{HttpClient, RetryPolicy};
use ruagent_platform::modelsdev::{canonical_provider_id, new_id, Store};

use super::doctor::typed_providers;
use super::flags::{gateway_pre_run, GatewayFlags, RuntimeConfig};
use super::Ctx;
use crate::error::{CliError, Result};
use crate::userconfig;

/// Go `listTimeout`: bounds the live /v1/models request so a slow or
/// unreachable provider endpoint cannot stall an interactive listing. Matches
/// the 5-second budget used by DMR and models-gateway discovery.
const LIST_TIMEOUT: Duration = Duration::from_secs(5);

/// Go `liveFetchProviders`: the allow-list of catalog aliases that may be
/// queried directly at their own /v1/models endpoint when models.dev does not
/// yet include usable models for them. Scoping the fetch (rather than firing
/// for every alias absent from the snapshot) prevents surprising side effects
/// like `ruagent models --provider ollama` issuing a real GET against localhost.
const LIVE_FETCH_PROVIDERS: [&str; 4] = ["inference", "lunaroute", "opencode", "opencode-go"];

/// Go `modelRow`: a single model entry for display or serialization.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct ModelRow {
    pub provider: String,
    pub model: String,
    /// Go `json:"default,omitempty"`.
    #[serde(default, skip_serializing_if = "is_false")]
    pub default: bool,
}

fn is_false(b: &bool) -> bool {
    !*b
}

/// Go `modelsListFlags` plus the test seams. The seams live on this struct
/// (doctor.rs precedent) rather than the shared compat `RuntimeConfig`: Go's
/// `modelsCmdOption`s mutate `RuntimeConfig` (`EnvProviderForTests`,
/// `ModelsDevStoreOverride`, `Providers`), and the Rust compat struct only
/// carries `env_provider_for_tests` plus raw-YAML providers.
#[derive(Default)]
pub struct ModelsFlags {
    pub provider_filter: String,
    pub format: String,
    pub all: bool,
    pub run_config: RuntimeConfig,

    // Test seams: `sources_for_tests` replaces the env-file + default
    // secret-source chain with a hermetic map source, `modelsdev_store`
    // replaces the models.dev catalogue, `providers_for_tests` replaces the
    // user-config custom providers with typed ones, and
    // `alias_base_url_overrides` redirects a catalog alias's live-fetch
    // endpoint (Go mutates `catalog.Providers` in-place instead), so tests
    // never exec credential helpers, read the developer's real configuration,
    // or reach the real catalog endpoints.
    pub sources_for_tests: Option<Vec<Source>>,
    pub modelsdev_store: Option<Store>,
    pub providers_for_tests: Option<BTreeMap<String, ProviderConfig>>,
    pub alias_base_url_overrides: Option<BTreeMap<String, String>>,
}

/// Adapts the platform env chain (async, ctx-carrying) to the models-gateway
/// mirror trait (async, no ctx). The captured ctx keeps caller cancellation
/// reaching the gateway-auth lookups.
struct GatewayEnvBridge {
    ctx: Context,
    inner: DynProvider,
}

#[async_trait::async_trait]
impl mirror_env::Provider for GatewayEnvBridge {
    async fn get(&self, name: &str) -> Option<String> {
        self.inner.get(&self.ctx, name).await
    }
}

impl ModelsFlags {
    /// Go `runModelsListCommand` behind the sync command shell: builds the
    /// tokio runtime and blocks on the async body (doctor.rs precedent).
    pub fn run(&self, out: &mut dyn Write) -> Result<()> {
        let tokio_rt = tokio::runtime::Builder::new_multi_thread()
            .enable_all()
            .build()
            .map_err(CliError::Io)?;
        tokio_rt.block_on(async {
            let ctx = Context::background();
            self.run_list(&ctx, out).await
        })
    }

    /// Go `runModelsListCommand`.
    pub async fn run_list(&self, ctx: &Context, out: &mut dyn Write) -> Result<()> {
        let sources = self.secret_sources()?;
        let env: DynProvider = Arc::new(PrefixedProvider::new(source_providers(sources)));
        let gateway_env: Arc<dyn mirror_env::Provider> = Arc::new(GatewayEnvBridge {
            ctx: ctx.clone(),
            inner: env.clone(),
        });

        // Custom names take precedence over built-in aliases, regardless of case.
        let custom_filter = self.is_custom_provider(&self.provider_filter);
        let mut provider_filter = self.provider_filter.clone();
        if !provider_filter.is_empty() {
            provider_filter = provider_filter.to_lowercase();
            if !custom_filter {
                provider_filter = canonical_provider_id(&provider_filter).to_string();
            }
        }

        // Determine which model auto-selection would pick. DMR discovery is
        // left out here (nil lister) so listing models stays a pure,
        // side-effect-free operation; the default marker therefore reflects the
        // static per-provider default rather than a locally-pulled DMR model.
        let auto_model = auto_model_config(
            ctx,
            &self.run_config.models_gateway,
            &env,
            self.default_model_config().as_ref(),
            None,
        )
        .await;

        // When a models gateway is configured, the models it actually serves
        // are authoritative. Discovery failures (or an unusable list) fall back
        // to the non-gateway sources below.
        let mut rows: Option<Vec<ModelRow>> = None;
        if !self.run_config.models_gateway.is_empty() {
            rows = self
                .collect_gateway_models(ctx, &env, &gateway_env, &auto_model)
                .await;
        }
        let mut rows = match rows {
            Some(rows) => rows,
            None => {
                let mut available = discovery_available_providers(ctx, &env).await;
                // DMR needs no credentials.
                available.insert("dmr".to_string());
                available.extend(self.custom_provider_availability(ctx, &env).await);
                self.collect_models(ctx, &env, &available, &auto_model, &provider_filter)
                    .await
            }
        };

        if !provider_filter.is_empty() {
            // Go `slices.DeleteFunc`: keep EqualFold matches; drop custom
            // names unless they are the filter; otherwise keep only rows
            // whose canonical provider equals the filter.
            rows.retain(|r| {
                if equal_fold(&r.provider, &provider_filter) {
                    return true;
                }
                if custom_filter || self.is_custom_provider(&r.provider) {
                    return false;
                }
                canonical_provider_id(&r.provider.to_lowercase()) == provider_filter
            });
        }

        // Sort: default first, then by provider, then by model (byte compare).
        rows.sort_by(|a, b| {
            if a.default != b.default {
                if a.default {
                    std::cmp::Ordering::Less
                } else {
                    std::cmp::Ordering::Greater
                }
            } else {
                a.provider
                    .cmp(&b.provider)
                    .then_with(|| a.model.cmp(&b.model))
            }
        });

        if rows.is_empty() {
            let _ = writeln!(out, "No models available.");
            let _ = writeln!(
                out,
                "\nConfigure a provider API key or install Docker Model Runner."
            );
            return Ok(());
        }

        if is_json_format(&self.format) {
            // Go `encodeJSON`: MarshalIndent with two spaces plus a newline.
            let s = serde_json::to_string_pretty(&rows).map_err(|e| CliError::Other(e.into()))?;
            let _ = writeln!(out, "{s}");
        } else {
            self.render_table(out, &rows);
        }
        Ok(())
    }

    /// Go `secretSources` (doctor.rs): the labeled secret sources in the same
    /// precedence order as the run-time env provider chain: --env-from-file
    /// first, then the default chain. Env files were already made absolute and
    /// validated by the gateway-flags pre-run.
    fn secret_sources(&self) -> std::result::Result<Vec<Source>, CliError> {
        if let Some(sources) = &self.sources_for_tests {
            return Ok(sources.clone());
        }

        let mut sources = Vec::new();
        if !self.run_config.env_files.is_empty() {
            let abs = environment::absolute_paths(
                Path::new(&self.run_config.working_dir),
                &self.run_config.env_files,
            )
            .map_err(|e| CliError::usage(format!("--env-from-file: {e}")))?;
            let provider = EnvFilesProvider::new(&abs)
                .map_err(|e| CliError::usage(format!("--env-from-file: {e}")))?;
            sources.push(Source {
                name: "env-file".to_string(),
                provider: Arc::new(provider),
            });
        }

        // Go's DefaultSources reads the credential helper from userconfig
        // itself; the Rust port takes it as an argument.
        let helper = userconfig::load()
            .ok()
            .and_then(|c| c.credential_helper.map(|h| (h.command, h.args)));
        sources.extend(default_sources_with(helper));
        Ok(sources)
    }

    /// Go `f.runConfig.Providers` (typed): the test seam injects typed
    /// configs directly; production converts the userconfig's raw YAML, the
    /// same way doctor.rs does (invalid entries are skipped with a warning).
    fn providers(&self) -> BTreeMap<String, ProviderConfig> {
        match &self.providers_for_tests {
            Some(p) => p.clone(),
            None => typed_providers(self.run_config.providers.as_ref()),
        }
    }

    /// The compat `RuntimeConfig.default_model` pair as a bare `ModelConfig`
    /// (the auto-selection consumer only reads provider/model).
    fn default_model_config(&self) -> Option<latest::ModelConfig> {
        let (provider, model) = self.run_config.default_model.as_ref()?;
        Some(latest::ModelConfig {
            provider: provider.clone(),
            model: model.clone(),
            ..Default::default()
        })
    }

    /// Go `isCustomProvider`: case-insensitive match against the custom
    /// provider names.
    fn is_custom_provider(&self, name: &str) -> bool {
        self.providers()
            .keys()
            .any(|custom_name| equal_fold(custom_name, name))
    }

    /// Go `collectGatewayModels`: queries the configured models gateway for
    /// the models it actually serves and returns them as rows, plus any usable
    /// user-defined custom providers (which serve their models from their own
    /// endpoints, not through the gateway). Returns `None` when discovery
    /// fails (endpoint unsupported, unreachable, invalid response, missing
    /// Docker token, …) or when normalization leaves no usable model, so the
    /// caller falls back to the non-gateway sources.
    ///
    /// The gateway list replaces the static per-provider defaults and the
    /// models.dev catalog: it must neither hide providers the gateway really
    /// exposes nor invent models the gateway does not serve. The default
    /// marker is only set when the auto-selected model's ref is genuinely in
    /// the list.
    async fn collect_gateway_models(
        &self,
        ctx: &Context,
        env: &DynProvider,
        gateway_env: &Arc<dyn mirror_env::Provider>,
        auto_model: &latest::ModelConfig,
    ) -> Option<Vec<ModelRow>> {
        let ids = match list_models(
            ctx,
            &self.run_config.models_gateway,
            Some(Arc::clone(gateway_env)),
        )
        .await
        {
            Ok(ids) => ids,
            Err(e) => {
                tracing::warn!(
                    gateway = %self.run_config.models_gateway,
                    error = %e,
                    "models gateway discovery failed, falling back to directly configured providers"
                );
                return None;
            }
        };

        let lookup = self.catalog_metadata_lookup();
        let refs = normalize_ids(ctx, &ids, lookup.as_ref());
        if refs.is_empty() {
            tracing::warn!(
                gateway = %self.run_config.models_gateway,
                "models gateway served no usable model, falling back to directly configured providers"
            );
            return None;
        }

        let mut seen: HashSet<String> = HashSet::with_capacity(refs.len());
        let mut rows = Vec::with_capacity(refs.len());
        for r in &refs {
            seen.insert(r.to_string());
            rows.push(ModelRow {
                provider: r.provider.clone(),
                model: r.model.clone(),
                default: r.provider == auto_model.provider && r.model == auto_model.model,
            });
        }

        let availability = self.custom_provider_availability(ctx, env).await;
        rows.extend(
            self.collect_custom_provider_models(ctx, env, &availability, &mut seen)
                .await,
        );
        Some(rows)
    }

    /// Go `catalogMetadataLookup`: adapts the models.dev store into the
    /// metadata callback NormalizeIDs uses to filter embedding and non-text
    /// models. Returns `None` (no metadata filtering) when the store is
    /// unavailable.
    fn catalog_metadata_lookup(&self) -> Option<MetadataFunc> {
        let store = self.modelsdev_store.clone()?;
        Some(Arc::new(move |_ctx: &Context, provider_id: &str, model_id: &str| {
            store
                .get_model(&new_id(provider_id, model_id))
                .ok()
                .map(|m| Metadata {
                    family: m.family.clone(),
                    output_modalities: m.modalities.output.clone(),
                })
        }))
    }

    /// Go `customProviderAvailability`: reports which user-defined custom
    /// providers are usable: those that need no API key or whose token
    /// variable is set. Go returns a bool map that only ever stores `true`;
    /// the port returns the equivalent set.
    async fn custom_provider_availability(
        &self,
        ctx: &Context,
        env: &DynProvider,
    ) -> BTreeSet<String> {
        let mut available = BTreeSet::new();
        for (name, p) in self.providers() {
            if p.token_key.is_empty() {
                available.insert(name.to_lowercase());
                continue;
            }
            if !env
                .get(ctx, &p.token_key)
                .await
                .unwrap_or_default()
                .is_empty()
            {
                available.insert(name.to_lowercase());
            }
        }
        available
    }

    /// Go `collectModels`: returns all models from the catalog, filtered by
    /// credential availability unless --all is set. Default models for each
    /// available provider are always included even if the catalog fetch fails.
    async fn collect_models(
        &self,
        ctx: &Context,
        env: &DynProvider,
        available: &BTreeSet<String>,
        auto_model: &latest::ModelConfig,
        provider_filter: &str,
    ) -> Vec<ModelRow> {
        let mut seen: HashSet<String> = HashSet::new();
        let mut rows = Vec::new();

        // Always include the per-provider defaults so we have something even
        // if the catalog is unreachable.
        for (prov, model) in default_models() {
            if !self.all && !available.contains(prov.as_str()) {
                continue;
            }
            seen.insert(format!("{prov}/{model}"));
            rows.push(ModelRow {
                provider: prov.clone(),
                model: model.clone(),
                default: *prov == auto_model.provider && *model == auto_model.model,
            });
        }

        // User-defined custom providers are queried before the models.dev
        // catalog so they still list in internet-restricted environments where
        // the catalog fetch below fails and returns early.
        rows.extend(
            self.collect_custom_provider_models(ctx, env, available, &mut seen)
                .await,
        );

        // Fetch catalog and add all text-capable models.
        let Some(store) = &self.modelsdev_store else {
            return rows;
        };

        let mut catalog_models_added: BTreeMap<String, usize> = BTreeMap::new();
        for (provider_id, model_id, model) in store.all_models() {
            if !catalog::is_catalog_provider(provider_id) {
                continue;
            }
            if !self.all && !available.contains(provider_id) {
                continue;
            }
            if catalog::is_catalog_model_excluded(provider_id, model_id) {
                continue;
            }
            if !model.modalities.output.iter().any(|m| m == "text") {
                continue;
            }
            if is_embedding_model(&model.family, &model.name) {
                continue;
            }

            *catalog_models_added
                .entry(provider_id.to_string())
                .or_default() += 1;
            let r = format!("{provider_id}/{model_id}");
            if seen.contains(&r) {
                continue;
            }
            seen.insert(r);

            rows.push(ModelRow {
                provider: provider_id.to_string(),
                model: model_id.to_string(),
                default: false,
            });
        }

        // When the user explicitly filters by provider (--provider) and that
        // provider is one of the catalog aliases that publishes a live
        // /v1/models endpoint without usable models in models.dev, fetch the
        // catalog directly. Scoping the query to liveFetchProviders keeps the
        // listing side-effect-free for every other alias (e.g. ollama),
        // skipping configured custom providers preserves custom-provider
        // precedence, and the `available` guard (or `--all`) prevents a
        // network call when the user has not configured credentials for the
        // alias.
        if !provider_filter.is_empty()
            && !self.is_custom_provider(provider_filter)
            && (self.all || available.contains(provider_filter))
            && LIVE_FETCH_PROVIDERS.contains(&provider_filter)
            && catalog_models_added.get(provider_filter).copied().unwrap_or(0) == 0
        {
            let models = self.fetch_provider_models(ctx, env, provider_filter).await;
            append_live_model_rows(&mut rows, &mut seen, provider_filter, models);
        }

        rows
    }

    /// Go `collectCustomProviderModels`: queries each usable user-defined
    /// provider's own /models endpoint, since custom providers have no
    /// models.dev catalog entry. Unlike built-in aliases, a custom provider's
    /// endpoint was explicitly registered by the user for this purpose, so the
    /// live fetch is not gated on --provider. Unavailable providers (token
    /// variable unset) are skipped unless --all is given; endpoints that
    /// cannot be reached degrade to an empty list.
    async fn collect_custom_provider_models(
        &self,
        ctx: &Context,
        env: &DynProvider,
        available: &BTreeSet<String>,
        seen: &mut HashSet<String>,
    ) -> Vec<ModelRow> {
        let mut rows = Vec::new();
        for (name, prov_cfg) in self.providers() {
            if prov_cfg.base_url.is_empty() {
                // Native-provider defaults (e.g. a providers entry that only
                // sets temperature on anthropic) have no endpoint of their own
                // to query.
                continue;
            }
            if !self.provider_filter.is_empty()
                && !equal_fold(&name, &self.provider_filter)
            {
                continue;
            }
            if !self.all && !available.contains(&name.to_lowercase()) {
                continue;
            }

            let mut token = String::new();
            if !prov_cfg.token_key.is_empty() {
                token = env.get(ctx, &prov_cfg.token_key).await.unwrap_or_default();
            }
            let base_url = match expand(ctx, &prov_cfg.base_url, env.as_ref()).await {
                Ok(u) => u,
                Err(e) => {
                    tracing::warn!(
                        provider = %name,
                        error = %e,
                        "failed to expand custom provider base_url"
                    );
                    continue;
                }
            };

            let models = fetch_openai_compatible_models(ctx, &base_url, &token).await;
            append_live_model_rows(&mut rows, seen, &name, models);
        }
        rows
    }

    /// Go `fetchProviderModels`: fetches the model list from a provider's own
    /// /v1/models endpoint. Only works for alias providers with a predefined
    /// BaseURL.
    ///
    /// The request carries the alias's declared TokenEnvVar so an
    /// authenticated user does not silently receive an empty list from a
    /// provider that requires the API key on /v1/models, and is bounded by
    /// LIST_TIMEOUT. `alias_base_url_overrides` is the test seam standing in
    /// for Go's in-place `catalog.Providers[alias].BaseURL` mutation.
    async fn fetch_provider_models(
        &self,
        ctx: &Context,
        env: &DynProvider,
        provider_name: &str,
    ) -> Vec<String> {
        let Some(alias) = catalog::find(provider_name) else {
            return Vec::new();
        };
        let base_url = self
            .alias_base_url_overrides
            .as_ref()
            .and_then(|m| m.get(provider_name))
            .cloned()
            .unwrap_or_else(|| alias.base_url.clone());
        if base_url.is_empty() || alias.api_type != "openai" {
            return Vec::new();
        }

        // Send the alias's declared API key so providers that require it on
        // /v1/models authenticate the request instead of returning 401/403.
        let mut token = String::new();
        for key in &alias.token_env_vars {
            token = env.get(ctx, key).await.unwrap_or_default();
            if !token.is_empty() {
                break;
            }
        }

        fetch_openai_compatible_models(ctx, &base_url, &token).await
    }
}

/// Go `strings.EqualFold` for ASCII provider names (see module deviations).
fn equal_fold(a: &str, b: &str) -> bool {
    a.eq_ignore_ascii_case(b)
}

/// Go `appendLiveModelRows`.
fn append_live_model_rows(
    rows: &mut Vec<ModelRow>,
    seen: &mut HashSet<String>,
    provider: &str,
    models: Vec<String>,
) {
    for model in models {
        if is_embedding_model(&model, &model) {
            continue;
        }
        let r = format!("{provider}/{model}");
        if seen.contains(&r) {
            continue;
        }
        seen.insert(r);
        rows.push(ModelRow {
            provider: provider.to_string(),
            model,
            default: false,
        });
    }
}

/// Go `openAIModelsResponse`: the standard OpenAI-compatible models list
/// format.
#[derive(serde::Deserialize)]
struct OpenAIModelsResponse {
    #[serde(default)]
    data: Vec<OpenAIModelEntry>,
}

#[derive(serde::Deserialize)]
struct OpenAIModelEntry {
    #[serde(default)]
    id: String,
}

/// Go `fetchOpenAICompatibleModels`: fetches the model list from an
/// OpenAI-compatible endpoint's /models route, sending Bearer auth when token
/// is non-empty. It backs both alias live-fetches and user-defined custom
/// providers (which have no models.dev catalog entry to read from). Bounded by
/// LIST_TIMEOUT; returns an empty list on any failure.
async fn fetch_openai_compatible_models(
    ctx: &Context,
    base_url: &str,
    token: &str,
) -> Vec<String> {
    let models_url = format!("{}{}", base_url.trim_end_matches('/'), "/models");
    dispatch_models_request(ctx, &models_url, token).await
}

/// Go `dispatchModelsRequest`: sends the GET and parses the OpenAI-style model
/// list returned. Empty IDs are skipped; duplicates are preserved (the caller
/// deduplicates by ref). Any failure logs and yields an empty list so the
/// listing command degrades gracefully.
async fn dispatch_models_request(ctx: &Context, url: &str, token: &str) -> Vec<String> {
    let client = HttpClient::new();
    let mut builder = client.inner().get(url);
    if !token.is_empty() {
        builder = builder.bearer_auth(token);
    }
    let req = match builder.build() {
        Ok(req) => req,
        Err(e) => {
            tracing::warn!(url, error = %e, "failed to create request for provider models");
            return Vec::new();
        }
    };

    // Go wraps the request in context.WithTimeout(listTimeout); the caller's
    // own deadline still wins because send() selects on ctx cancellation.
    let resp =
        match tokio::time::timeout(LIST_TIMEOUT, client.send(ctx, req, RetryPolicy::none())).await
        {
            Ok(Ok(resp)) => resp,
            Ok(Err(e)) => {
                tracing::warn!(url, error = %e, "failed to fetch provider models");
                return Vec::new();
            }
            Err(_) => {
                tracing::warn!(
                    url,
                    "provider models endpoint timed out after {}s",
                    LIST_TIMEOUT.as_secs()
                );
                return Vec::new();
            }
        };

    if resp.status() != reqwest::StatusCode::OK {
        tracing::warn!(url, status = %resp.status(), "provider models endpoint returned non-200");
        return Vec::new();
    }

    let body = match resp.text().await {
        Ok(body) => body,
        Err(e) => {
            tracing::warn!(url, error = %e, "failed to read provider models response");
            return Vec::new();
        }
    };

    let parsed: OpenAIModelsResponse = match serde_json::from_str(&body) {
        Ok(parsed) => parsed,
        Err(e) => {
            tracing::warn!(url, error = %e, "failed to parse provider models response");
            return Vec::new();
        }
    };

    parsed
        .data
        .into_iter()
        .map(|m| m.id)
        .filter(|id| !id.is_empty())
        .collect()
}

/// Go `isEmbeddingModel`.
fn is_embedding_model(family: &str, name: &str) -> bool {
    family.to_lowercase().contains("embed") || name.to_lowercase().contains("embed")
}

impl ModelsFlags {
    fn render_table(&self, out: &mut dyn Write, rows: &[ModelRow]) {
        // Go `tabwriter.NewWriter(out, 0, 2, 3, ' ', 0)`.
        let mut w = TabWriter::new(0, 3);
        w.write("PROVIDER\tMODEL\tDEFAULT\n");
        for r in rows {
            let def = if r.default { "*" } else { "" };
            w.write(&format!("{}\t{}\t{}\n", r.provider, r.model, def));
        }
        let _ = out.write_all(w.flush().as_bytes());
    }
}

/// Minimal port of Go `text/tabwriter` (space padding, no flags): enough for
/// the models table, which must align like Go. (The eval crate carries its own
/// pub(crate) copy; this one is local to keep the cli crate self-contained.)
struct TabWriter {
    minwidth: usize,
    padding: usize,
    buf: String,
}

impl TabWriter {
    /// Go `tabwriter.NewWriter(out, minwidth, tabwidth, padding, ' ', 0)`.
    fn new(minwidth: usize, padding: usize) -> Self {
        Self {
            minwidth,
            padding,
            buf: String::new(),
        }
    }

    fn write(&mut self, s: &str) {
        self.buf.push_str(s);
    }

    /// Go `Flush`: returns the aligned text.
    fn flush(mut self) -> String {
        let text = std::mem::take(&mut self.buf);
        let mut lines: Vec<Vec<&str>> = text
            .split('\n')
            .map(|l| l.split('\t').collect())
            .collect();
        // The text after the final newline is an unterminated (usually empty) line.
        let tail = lines.pop().unwrap_or_default().concat();
        let mut out = String::new();
        // A line without tabs ends a column block (Go flushes there).
        let mut start = 0;
        for (i, line) in lines.iter().enumerate() {
            if line.len() == 1 {
                self.format(&mut out, &lines, start, i, &mut Vec::new());
                out.push_str(line[0]);
                out.push('\n');
                start = i + 1;
            }
        }
        self.format(&mut out, &lines, start, lines.len(), &mut Vec::new());
        out.push_str(&tail);
        out
    }

    /// Go `Writer.format`: column blocks are maximal runs of lines that have
    /// a tab-terminated cell in the current column.
    fn format(
        &self,
        out: &mut String,
        lines: &[Vec<&str>],
        mut line0: usize,
        line1: usize,
        widths: &mut Vec<usize>,
    ) {
        let column = widths.len();
        let mut this = line0;
        while this < line1 {
            if column + 1 >= lines[this].len() {
                this += 1;
                continue;
            }
            self.write_lines(out, &lines[line0..this], widths);
            line0 = this;
            let mut width = self.minwidth;
            while this < line1 && column + 1 < lines[this].len() {
                width = width.max(lines[this][column].chars().count() + self.padding);
                this += 1;
            }
            widths.push(width);
            self.format(out, lines, line0, this, widths);
            widths.pop();
            line0 = this;
        }
        self.write_lines(out, &lines[line0..line1], widths);
    }

    fn write_lines(&self, out: &mut String, lines: &[Vec<&str>], widths: &[usize]) {
        for line in lines {
            for (j, cell) in line.iter().enumerate() {
                out.push_str(cell);
                if j < widths.len() {
                    let pad = widths[j].saturating_sub(cell.chars().count());
                    out.push_str(&" ".repeat(pad));
                }
            }
            out.push('\n');
        }
    }
}

#[derive(Args, Debug, Clone, Default)]
pub struct ModelsListFlags {
    /// Filter by provider name
    #[arg(
        short = 'p',
        long,
        value_name = "string",
        default_value = "",
        hide_default_value = true
    )]
    pub provider: String,
    /// Output format: table, json
    #[arg(long, value_name = "string", default_value = "table")]
    pub format: String,
    /// Include models from all providers, not just those with credentials
    #[arg(short = 'a', long)]
    pub all: bool,
}

#[derive(Args, Debug)]
#[command(
    about = "List available models",
    long_about = "List models available for use with --model flag.

Shows models that can be passed to 'ruagent run --model' or
'ruagent new --model'. By default shows models from providers
you have credentials for. Use --all to include all providers.",
    args_conflicts_with_subcommands = true
)]
pub struct ModelsCmd {
    #[command(subcommand)]
    pub command: Option<ModelsSubcommand>,
    // Go copies the list flags onto the parent for the bare `models` form.
    #[command(flatten)]
    pub list: ModelsListFlags,
    #[command(flatten)]
    pub gateway: GatewayFlags,
}

#[derive(Subcommand, Debug)]
pub enum ModelsSubcommand {
    #[command(
        visible_alias = "ls",
        about = "List available models",
        after_help = "Examples:\n  ruagent models\n  ruagent models list --provider openai\n  ruagent models ls --all\n  ruagent models --format json"
    )]
    List(ModelsListFlags),
}

impl ModelsCmd {
    pub fn effective_flags(&self) -> &ModelsListFlags {
        match &self.command {
            Some(ModelsSubcommand::List(f)) => f,
            None => &self.list,
        }
    }

    pub fn run(self, ctx: &mut Ctx<'_, '_>) -> Result<()> {
        let mut rc = RuntimeConfig::from(&self.gateway);
        // Go telemetry.TrackCommand(ctx, "models", args) is a no-op in this
        // port (docs/port/cli.md).
        gateway_pre_run(&mut rc, &userconfig::load)?;
        let list = self.effective_flags();
        let flags = ModelsFlags {
            provider_filter: list.provider.clone(),
            format: list.format.clone(),
            all: list.all,
            run_config: rc,
            ..Default::default()
        };
        flags.run(ctx.out())
    }
}

/// Go `switch f.format`: anything other than "json" renders the table.
pub fn is_json_format(format: &str) -> bool {
    format == "json"
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cmd::root::build_command;
    use crate::cmd::root::flags::canonize;
    use clap::FromArgMatches;
    use ruagent_platform::environment::MapEnvProvider;
    use ruagent_platform::modelsdev::{Model, Modalities};
    use wiremock::matchers::{method, path};
    use wiremock::{Mock, MockServer, ResponseTemplate};

    fn models(args: &[&str]) -> std::result::Result<ModelsCmd, clap::Error> {
        let m = build_command().try_get_matches_from(["ruagent", "models"].iter().chain(args))?;
        ModelsCmd::from_arg_matches(m.subcommand_matches("models").unwrap())
    }

    #[test]
    fn bare_form_accepts_list_flags() {
        let c = models(&["--provider", "openai", "--format", "json", "-a"]).unwrap();
        assert_eq!(c.effective_flags().provider, "openai");
        assert!(c.effective_flags().all);
        let c = models(&["ls", "-p", "anthropic"]).unwrap();
        assert_eq!(c.effective_flags().provider, "anthropic");
        assert_eq!(c.effective_flags().format, "table");
        assert!(models(&["list", "extra"]).is_err(), "NoArgs");
    }

    #[test]
    fn unknown_format_falls_back_to_table() {
        assert!(is_json_format("json"));
        assert!(!is_json_format("table"));
        assert!(!is_json_format("yaml"));
    }

    // ------------------------------------------------------------------
    // Test fixtures (Go models_test.go helpers)
    // ------------------------------------------------------------------

    /// Go `catalogOnlyModel`: a text model present only in the in-memory test
    /// catalog (not in config.DefaultModels). Asserting it surfaces proves the
    /// command actually reads the injected models.dev store rather than
    /// relying solely on the per-provider defaults.
    const CATALOG_ONLY_MODEL: &str = "claude-catalog-only";

    /// Go `testCatalog`: a tiny in-memory models.dev database used by the
    /// models-list tests so they never fetch the real catalog over the network
    /// or read the developer's on-disk cache.
    fn test_catalog() -> Store {
        let text = || Modalities {
            output: vec!["text".to_string()],
            ..Default::default()
        };
        Store::new()
            .with_model(
                new_id("anthropic", "claude-sonnet-5"),
                Model {
                    name: "Claude Sonnet 5".into(),
                    modalities: text(),
                    ..Default::default()
                },
            )
            .with_model(
                new_id("anthropic", CATALOG_ONLY_MODEL),
                Model {
                    name: "Claude Catalog Only".into(),
                    modalities: text(),
                    ..Default::default()
                },
            )
            .with_model(
                new_id("openai", "gpt-5"),
                Model {
                    name: "GPT-5".into(),
                    modalities: text(),
                    ..Default::default()
                },
            )
    }

    /// Go `modelsCmdOption`.
    type ModelsFlagOption = Box<dyn FnOnce(&mut ModelsFlags)>;

    fn env_map(pairs: impl IntoIterator<Item = (&'static str, &'static str)>) -> BTreeMap<String, String> {
        pairs
            .into_iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect()
    }

    /// Go `withTestConfig`: injects a hermetic env provider and an in-memory
    /// models.dev store into the models command. It keeps listing
    /// side-effect-free: without it the real env provider chain consults
    /// Docker Desktop / 1Password for every missing API key and the store
    /// fetches https://models.dev, making the tests slow and
    /// non-parallelizable.
    fn with_test_config(env: BTreeMap<String, String>) -> ModelsFlagOption {
        Box::new(move |f: &mut ModelsFlags| {
            let map_provider: DynProvider = Arc::new(MapEnvProvider::new(env));
            f.sources_for_tests = Some(vec![Source {
                name: "environment".to_string(),
                provider: map_provider,
            }]);
            f.modelsdev_store = Some(test_catalog());
        })
    }

    /// Go `withProviders`: seeds user-defined custom providers into the models
    /// command, standing in for the user-config providers the gateway pre-run
    /// would load.
    fn with_providers(providers: BTreeMap<String, ProviderConfig>) -> ModelsFlagOption {
        Box::new(move |f: &mut ModelsFlags| {
            f.providers_for_tests = Some(providers);
        })
    }

    /// Go `withCatalog`: overrides the in-memory models.dev catalog injected
    /// by withTestConfig; it must come after withTestConfig in the options
    /// list.
    fn with_catalog(store: Store) -> ModelsFlagOption {
        Box::new(move |f: &mut ModelsFlags| {
            f.modelsdev_store = Some(store);
        })
    }

    /// Go `newGatewayServer`: serves the given OpenAI-style body on
    /// /v1/models.
    async fn new_gateway_server(body: &str) -> MockServer {
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/v1/models"))
            .respond_with(ResponseTemplate::new(200).set_body_string(body))
            .mount(&server)
            .await;
        server
    }

    /// Go `newCustomProviderServer`: serves an OpenAI-style /models listing.
    /// (The recorded Authorization header is read back via
    /// `MockServer::received_requests`.)
    async fn new_custom_provider_server(models: &[&str]) -> MockServer {
        let server = MockServer::start().await;
        let data: Vec<String> = models
            .iter()
            .map(|m| format!("{{\"id\":\"{m}\"}}"))
            .collect();
        let body = format!("{{\"data\":[{}]}}", data.join(","));
        Mock::given(method("GET"))
            .and(path("/models"))
            .respond_with(ResponseTemplate::new(200).set_body_string(body))
            .mount(&server)
            .await;
        server
    }

    /// The test seam standing in for Go's in-place
    /// `catalog.Providers[alias].BaseURL = server` mutation: redirects the
    /// alias's live-fetch endpoint (Go appends "/models" to it).
    fn alias_override(name: &str, uri: String) -> ModelsFlagOption {
        let name = name.to_string();
        Box::new(move |f: &mut ModelsFlags| {
            f.alias_base_url_overrides
                .get_or_insert_with(BTreeMap::new)
                .insert(name, format!("{uri}/v1"));
        })
    }

    /// Go `gatewayTestEnv`: loopback gateways are trusted to receive an
    /// available Docker token but do not require one.
    fn gateway_test_env(extra: BTreeMap<String, String>) -> BTreeMap<String, String> {
        let mut env = env_map([(
            ruagent_platform::environment::DOCKER_DESKTOP_TOKEN_ENV,
            "test-docker-token",
        )]);
        env.extend(extra);
        env
    }

    /// The Authorization header of the last request the server received.
    async fn last_authorization(server: &MockServer) -> Option<String> {
        let reqs = server.received_requests().await.unwrap_or_default();
        reqs.last().and_then(|r| {
            r.headers
                .get("Authorization")
                .and_then(|v| v.to_str().ok())
                .map(str::to_string)
        })
    }

    /// Go's cobra `cmd.Execute()` harness: parses the args like cobra would,
    /// applies the test options and runs the command against a buffer.
    /// DEVIATION (doctor.rs precedent): the cobra gateway pre-run is skipped
    /// (it reads the OS env); tests set the resolved `run_config` fields
    /// directly, exactly like the Go options do.
    async fn execute_models(args: &[&str], opts: Vec<ModelsFlagOption>) -> (String, Result<()>) {
        execute_models_with_ctx(args, opts, Context::background()).await
    }

    async fn execute_models_with_ctx(
        args: &[&str],
        opts: Vec<ModelsFlagOption>,
        ctx: Context,
    ) -> (String, Result<()>) {
        let _guard = crate::test_lock::lock().await;
        let m = build_command()
            .try_get_matches_from(["ruagent", "models"].iter().chain(args.iter()))
            .unwrap();
        let cmd = ModelsCmd::from_arg_matches(m.subcommand_matches("models").unwrap()).unwrap();
        let list = cmd.effective_flags();
        let mut flags = ModelsFlags {
            provider_filter: list.provider.clone(),
            format: list.format.clone(),
            all: list.all,
            run_config: RuntimeConfig::from(&cmd.gateway),
            ..Default::default()
        };
        flags.run_config.models_gateway = canonize(&flags.run_config.models_gateway);
        for opt in opts {
            opt(&mut flags);
        }
        let mut buf: Vec<u8> = Vec::new();
        let result = flags.run_list(&ctx, &mut buf).await;
        (String::from_utf8(buf).unwrap(), result)
    }

    /// Go `fetchModelsFromURL`: hits an exact URL with the standard client;
    /// the dispatch logic under test is shared with the production path.
    async fn fetch_models_from_url(ctx: &Context, url: &str) -> Vec<String> {
        dispatch_models_request(ctx, url, "").await
    }

    fn assert_contains(output: &str, needle: &str, why: &str) {
        assert!(
            output.contains(needle),
            "output missing {needle:?} ({why}):\n{output}"
        );
    }

    fn assert_not_contains(output: &str, needle: &str, why: &str) {
        assert!(
            !output.contains(needle),
            "output must not contain {needle:?} ({why}):\n{output}"
        );
    }

    // ------------------------------------------------------------------
    // Go TestModelsListCommand_*
    // ------------------------------------------------------------------

    #[tokio::test]
    async fn models_list_command_default_output() {
        let (output, result) = execute_models(
            &[],
            vec![with_test_config(env_map([(
                "ANTHROPIC_API_KEY",
                "test-key",
            )]))],
        )
        .await;
        assert!(result.is_ok(), "{result:?}");

        assert_contains(&output, "PROVIDER", "table header");
        assert_contains(&output, "MODEL", "table header");
        assert_contains(&output, "anthropic", "the configured provider appears");
        // A catalog-only model must appear, proving the injected store was read.
        assert_contains(&output, CATALOG_ONLY_MODEL, "the injected store was read");
    }

    #[tokio::test]
    async fn models_list_command_provider_filter() {
        let (output, result) = execute_models(
            &["--provider", "anthropic"],
            vec![with_test_config(env_map([
                ("ANTHROPIC_API_KEY", "test-key"),
                ("OPENAI_API_KEY", "test-key"),
            ]))],
        )
        .await;
        assert!(result.is_ok(), "{result:?}");

        // Every non-header line should be anthropic
        for line in output.split('\n') {
            let line = line.trim();
            if line.is_empty() || line.starts_with("PROVIDER") {
                continue;
            }
            assert!(
                line.starts_with("anthropic"),
                "expected anthropic provider, got: {line}"
            );
        }
    }

    #[tokio::test]
    async fn models_list_command_json_format() {
        let (output, result) = execute_models(
            &["--format", "json"],
            vec![with_test_config(env_map([(
                "ANTHROPIC_API_KEY",
                "test-key",
            )]))],
        )
        .await;
        assert!(result.is_ok(), "{result:?}");

        let rows: Vec<ModelRow> = serde_json::from_str(&output).unwrap();
        assert!(!rows.is_empty());
        let want = serde_json::to_string_pretty(&rows).unwrap();
        assert_eq!(format!("{want}\n"), output);

        // At least one should be the default
        assert!(
            rows.iter().any(|r| r.default),
            "expected at least one default model"
        );
    }

    #[tokio::test]
    async fn models_list_command_default_marker() {
        let env = env_map([("ANTHROPIC_API_KEY", "test-key")]);

        let (output, result) = execute_models(
            &["--format", "json"],
            vec![with_test_config(env.clone())],
        )
        .await;
        assert!(result.is_ok(), "{result:?}");

        let rows: Vec<ModelRow> = serde_json::from_str(&output).unwrap();

        // Exactly one row should be marked default, and it must be the
        // auto-selected model for this environment.
        let test_env: DynProvider = Arc::new(MapEnvProvider::new(env));
        let auto_model = auto_model_config(&Context::background(), "", &test_env, None, None).await;
        let defaults: Vec<&ModelRow> = rows.iter().filter(|r| r.default).collect();
        assert_eq!(defaults.len(), 1, "expected exactly one default model");
        assert_eq!(auto_model.provider, defaults[0].provider);
        assert_eq!(auto_model.model, defaults[0].model);
    }

    #[tokio::test]
    async fn models_list_command_no_credentials() {
        // No provider keys — only DMR should remain as fallback.
        let (output, result) = execute_models(&[], vec![with_test_config(BTreeMap::new())]).await;
        assert!(result.is_ok(), "{result:?}");

        // DMR is always available as fallback
        assert_contains(&output, "dmr", "DMR needs no credentials");
    }

    #[tokio::test]
    async fn models_list_command_custom_provider_lists_endpoint_models() {
        let server = new_custom_provider_server(&["corp-model-a", "corp-embeddings"]).await;

        let (output, result) = execute_models(
            &[],
            vec![
                with_test_config(env_map([("MYPROVIDER_API_KEY", "custom-key")])),
                with_providers(BTreeMap::from([(
                    "myprovider".to_string(),
                    ProviderConfig {
                        base_url: server.uri(),
                        token_key: "MYPROVIDER_API_KEY".to_string(),
                        ..Default::default()
                    },
                )])),
            ],
        )
        .await;
        assert!(result.is_ok(), "{result:?}");

        assert_contains(&output, "myprovider", "the custom provider is listed");
        assert_contains(&output, "corp-model-a", "the endpoint models are listed");
        assert_not_contains(&output, "corp-embeddings", "embedding models are filtered");
        assert_eq!(
            last_authorization(&server).await.as_deref(),
            Some("Bearer custom-key"),
            "the token variable must authenticate the listing request"
        );
    }

    #[tokio::test]
    async fn models_list_command_custom_provider_filter() {
        let server = new_custom_provider_server(&["corp-model-a"]).await;

        let (output, result) = execute_models(
            &["--provider", "myprovider"],
            vec![
                // No token variable: the provider is intentionally
                // unauthenticated.
                with_test_config(env_map([("ANTHROPIC_API_KEY", "test-key")])),
                with_providers(BTreeMap::from([(
                    "myprovider".to_string(),
                    ProviderConfig {
                        base_url: server.uri(),
                        ..Default::default()
                    },
                )])),
            ],
        )
        .await;
        assert!(result.is_ok(), "{result:?}");

        assert_contains(&output, "corp-model-a", "the filtered custom provider is listed");
        assert_not_contains(&output, "anthropic", "the filter drops other providers");
    }

    #[tokio::test]
    async fn models_list_command_custom_provider_without_credentials() {
        let server = new_custom_provider_server(&["corp-model-a"]).await;
        let providers = BTreeMap::from([(
            "myprovider".to_string(),
            ProviderConfig {
                base_url: server.uri(),
                token_key: "MYPROVIDER_API_KEY".to_string(),
                ..Default::default()
            },
        )]);

        // Token variable unset: the provider is not available, so its endpoint
        // is not queried.
        let (output, result) = execute_models(
            &[],
            vec![with_test_config(BTreeMap::new()), with_providers(providers.clone())],
        )
        .await;
        assert!(result.is_ok(), "{result:?}");
        assert_not_contains(&output, "corp-model-a", "an unavailable provider is skipped");

        // --all includes it anyway.
        let (output, result) = execute_models(
            &["--all"],
            vec![with_test_config(BTreeMap::new()), with_providers(providers)],
        )
        .await;
        assert!(result.is_ok(), "{result:?}");
        assert_contains(
            &output,
            "corp-model-a",
            "--all includes the unavailable provider",
        );
    }

    #[tokio::test]
    async fn models_list_command_gateway_lists_served_models() {
        // Pins the models-gateway regression: with --models-gateway set,
        // `ruagent models` must query the gateway's /v1/models endpoint and
        // list the models it serves, instead of showing only the static
        // anthropic defaults.
        let gateway = new_gateway_server(
            r#"{"object":"list","data":[
                {"id":"anthropic/mock-claude"},
                {"id":"google/mock-gemini"},
                {"id":"openai/mock-gpt"}
            ]}"#,
        )
        .await;

        let (output, result) = execute_models(
            &["--models-gateway", &gateway.uri(), "--format", "json"],
            vec![
                // wiremock binds to 127.0.0.1, which IsTrustedDockerURL
                // treats as trusted, so gateway discovery authenticates with
                // the Docker Desktop token; provide it through the hermetic
                // env provider.
                with_test_config(env_map([(
                    ruagent_platform::environment::DOCKER_DESKTOP_TOKEN_ENV,
                    "test-docker-token",
                )])),
                // An empty providers map keeps the listing hermetic (Go: the
                // gateway pre-run would otherwise load the developer's real
                // user config).
                with_providers(BTreeMap::new()),
            ],
        )
        .await;
        assert!(result.is_ok(), "{result:?}");

        let rows: Vec<ModelRow> = serde_json::from_str(&output).unwrap();
        let refs: Vec<String> = rows
            .iter()
            .map(|r| format!("{}/{}", r.provider, r.model))
            .collect();

        assert!(
            !gateway.received_requests().await.unwrap().is_empty(),
            "the command must query the gateway's /v1/models endpoint"
        );
        assert!(refs.contains(&"anthropic/mock-claude".to_string()));
        assert!(refs.contains(&"google/mock-gemini".to_string()));
        assert!(refs.contains(&"openai/mock-gpt".to_string()));
    }

    #[tokio::test]
    async fn models_list_command_gateway_provider_filter() {
        let gateway = new_gateway_server(
            r#"{"object":"list","data":[
                {"id":"anthropic/mock-claude"},
                {"id":"google/mock-gemini"},
                {"id":"openai/mock-gpt"}
            ]}"#,
        )
        .await;

        let (output, result) = execute_models(
            &[
                "--models-gateway",
                &gateway.uri(),
                "--provider",
                "google",
                "--format",
                "json",
            ],
            vec![
                with_test_config(gateway_test_env(BTreeMap::new())),
                with_providers(BTreeMap::new()),
            ],
        )
        .await;
        assert!(result.is_ok(), "{result:?}");

        let rows: Vec<ModelRow> = serde_json::from_str(&output).unwrap();

        assert_eq!(rows.len(), 1, "--provider must filter the live gateway results");
        assert_eq!(rows[0].provider, "google");
        assert_eq!(rows[0].model, "mock-gemini");
        assert_eq!(
            last_authorization(&gateway).await.as_deref(),
            Some("Bearer test-docker-token"),
            "a trusted loopback gateway may receive the Docker token"
        );
    }

    #[tokio::test]
    async fn models_list_command_gateway_normalizes_and_sorts() {
        // Covers the full live normalization matrix in one deterministic
        // listing: dedup, bare-ID routing, embedding filtering (by ID and by
        // catalog family), non-text filtering by catalog modalities, the
        // default marker on a genuinely served ref, and the deterministic
        // JSON order.
        let gateway = new_gateway_server(
            r#"{"object":"list","data":[
                {"id":"openai/mock-b"},
                {"id":"openai/mock-b"},
                {"id":"anthropic/claude-sonnet-5"},
                {"id":"openai/text-embedding-3"},
                {"id":"google/vector-model"},
                {"id":"openai/image-only"},
                {"id":"bare-model"},
                {"id":"openai/mock-a"}
            ]}"#,
        )
        .await;

        let (output, result) = execute_models(
            &["--models-gateway", &gateway.uri(), "--format", "json"],
            vec![
                with_test_config(gateway_test_env(BTreeMap::new())),
                with_providers(BTreeMap::new()),
                with_catalog(
                    Store::new()
                        // vector-model has no "embed" in its ID; only the
                        // catalog family identifies it. image-only is excluded
                        // by output modalities.
                        .with_model(
                            new_id("google", "vector-model"),
                            Model {
                                name: "Vector".into(),
                                family: "text-embedding".into(),
                                ..Default::default()
                            },
                        )
                        .with_model(
                            new_id("openai", "image-only"),
                            Model {
                                name: "Image Only".into(),
                                modalities: Modalities {
                                    output: vec!["image".to_string()],
                                    ..Default::default()
                                },
                                ..Default::default()
                            },
                        ),
                ),
            ],
        )
        .await;
        assert!(result.is_ok(), "{result:?}");

        let rows: Vec<ModelRow> = serde_json::from_str(&output).unwrap();

        // anthropic/claude-sonnet-5 is the gateway auto-selection default and
        // is genuinely served, so it is marked and sorted first.
        assert_eq!(
            rows,
            vec![
                ModelRow {
                    provider: "anthropic".into(),
                    model: "claude-sonnet-5".into(),
                    default: true
                },
                ModelRow {
                    provider: "openai".into(),
                    model: "bare-model".into(),
                    default: false
                },
                ModelRow {
                    provider: "openai".into(),
                    model: "mock-a".into(),
                    default: false
                },
                ModelRow {
                    provider: "openai".into(),
                    model: "mock-b".into(),
                    default: false
                },
            ]
        );
    }

    #[tokio::test]
    async fn models_list_command_gateway_no_fake_default() {
        let gateway =
            new_gateway_server(r#"{"object":"list","data":[{"id":"openai/mock-gpt"}]}"#).await;

        let (output, result) = execute_models(
            &["--models-gateway", &gateway.uri(), "--format", "json"],
            vec![
                with_test_config(gateway_test_env(BTreeMap::new())),
                with_providers(BTreeMap::new()),
            ],
        )
        .await;
        assert!(result.is_ok(), "{result:?}");

        let rows: Vec<ModelRow> = serde_json::from_str(&output).unwrap();

        assert_eq!(
            rows,
            vec![ModelRow {
                provider: "openai".into(),
                model: "mock-gpt".into(),
                default: false
            }],
            "no fake gateway model may be added just to mark the default"
        );
    }

    #[tokio::test]
    async fn models_list_command_gateway_keeps_custom_providers() {
        let gateway =
            new_gateway_server(r#"{"object":"list","data":[{"id":"openai/mock-gpt"}]}"#).await;
        let custom = new_custom_provider_server(&["corp-model-a"]).await;

        let (output, result) = execute_models(
            &["--models-gateway", &gateway.uri(), "--format", "json"],
            vec![
                // The direct anthropic credential must not re-introduce the
                // static defaults/catalog: the live gateway list replaces them.
                with_test_config(gateway_test_env(env_map([(
                    "ANTHROPIC_API_KEY",
                    "test-key",
                )]))),
                with_providers(BTreeMap::from([(
                    "myprovider".to_string(),
                    ProviderConfig {
                        base_url: custom.uri(),
                        ..Default::default()
                    },
                )])),
            ],
        )
        .await;
        assert!(result.is_ok(), "{result:?}");

        let rows: Vec<ModelRow> = serde_json::from_str(&output).unwrap();
        let refs: Vec<String> = rows
            .iter()
            .map(|r| format!("{}/{}", r.provider, r.model))
            .collect();

        assert!(refs.contains(&"openai/mock-gpt".to_string()));
        assert!(
            refs.contains(&"myprovider/corp-model-a".to_string()),
            "custom providers serve their own endpoints and stay listed"
        );
        assert_not_contains(
            &output,
            "anthropic/claude-sonnet-5",
            "the gateway list replaces the static defaults",
        );
        assert_not_contains(
            &output,
            "anthropic/claude-catalog-only",
            "the gateway list replaces the catalog",
        );
    }

    #[tokio::test]
    async fn models_list_command_gateway_fallback() {
        // Verifies that every gateway discovery failure mode falls back to
        // the directly configured sources: the anthropic default (direct API
        // key), the injected catalog, and a usable custom provider all remain
        // listed, so one failing source never empties the others.
        struct Case {
            name: &'static str,
            status: u16,
            body: &'static str,
            with_docker_token: bool,
        }
        let cases = [
            Case {
                name: "endpoint not found",
                status: 404,
                body: "",
                with_docker_token: true,
            },
            Case {
                name: "empty list",
                status: 200,
                body: r#"{"object":"list","data":[]}"#,
                with_docker_token: true,
            },
            Case {
                name: "invalid JSON",
                status: 200,
                body: "<html>not json</html>",
                with_docker_token: true,
            },
            // Go: handler 503s and the env carries no Docker token.
            Case {
                name: "missing Docker token",
                status: 503,
                body: "",
                with_docker_token: false,
            },
        ];

        for case in cases {
            let gateway = MockServer::start().await;
            Mock::given(method("GET"))
                .and(path("/v1/models"))
                .respond_with(
                    ResponseTemplate::new(case.status).set_body_string(case.body),
                )
                .mount(&gateway)
                .await;

            let custom = new_custom_provider_server(&["corp-model-a"]).await;

            let mut env = env_map([("ANTHROPIC_API_KEY", "test-key")]);
            if case.with_docker_token {
                env.extend(gateway_test_env(BTreeMap::new()));
            }

            let (output, result) = execute_models(
                &["--models-gateway", &gateway.uri()],
                vec![
                    with_test_config(env),
                    with_providers(BTreeMap::from([(
                        "myprovider".to_string(),
                        ProviderConfig {
                            base_url: custom.uri(),
                            ..Default::default()
                        },
                    )])),
                ],
            )
            .await;
            assert!(result.is_ok(), "{}/{}", case.name, "{result:?}");

            assert_contains(
                &output,
                "claude-sonnet-5",
                "the direct anthropic provider must survive the gateway failure",
            );
            assert_contains(&output, CATALOG_ONLY_MODEL, "the catalog fallback must be read");
            assert_contains(
                &output,
                "corp-model-a",
                "a usable custom provider must survive the gateway failure",
            );
        }
    }

    #[tokio::test]
    async fn models_list_command_gateway_timeout_falls_back() {
        let gateway = MockServer::start().await;
        // Hold the response until the client gives up so the caller's short
        // deadline, not the 5s discovery budget, decides the wait.
        Mock::given(method("GET"))
            .and(path("/v1/models"))
            .respond_with(ResponseTemplate::new(200).set_delay(Duration::from_secs(30)))
            .mount(&gateway)
            .await;

        let ctx = Context::background();
        let cancel = ctx.cancel.clone();
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(100)).await;
            cancel.cancel();
        });

        let start = std::time::Instant::now();
        let (output, result) = execute_models_with_ctx(
            &["--models-gateway", &gateway.uri()],
            vec![
                with_test_config(gateway_test_env(env_map([(
                    "ANTHROPIC_API_KEY",
                    "test-key",
                )]))),
                with_providers(BTreeMap::new()),
            ],
            ctx,
        )
        .await;
        assert!(result.is_ok(), "{result:?}");

        assert!(
            start.elapsed() < Duration::from_secs(3),
            "the caller deadline must win over the 5s discovery budget"
        );
        assert_contains(
            &output,
            "claude-sonnet-5",
            "the direct anthropic provider must survive the gateway timeout",
        );
        assert_contains(&output, CATALOG_ONLY_MODEL, "the in-memory catalog fallback must be read");
    }

    #[tokio::test]
    async fn models_list_command_alias_credentials_list_alias_models() {
        let (output, result) = execute_models(
            &[],
            vec![
                with_test_config(env_map([("XAI_API_KEY", "xai-test")])),
                with_providers(BTreeMap::new()),
                with_catalog(
                    Store::new().with_model(
                        new_id("xai", "grok-4"),
                        Model {
                            name: "Grok 4".into(),
                            modalities: Modalities {
                                output: vec!["text".to_string()],
                                ..Default::default()
                            },
                            ..Default::default()
                        },
                    ),
                ),
            ],
        )
        .await;
        assert!(result.is_ok(), "{result:?}");

        assert_contains(
            &output,
            "grok-4",
            "an alias credential must surface the alias's catalog models without --all",
        );
    }

    #[tokio::test]
    async fn models_list_command_legacy_provider_filter() {
        for legacy in ["fireworks", "together", "moonshot", "opencode-zen"] {
            let canonical = canonical_provider_id(legacy).to_string();
            let alias = catalog::find(&canonical)
                .unwrap_or_else(|| panic!("catalog entry for {canonical}"));
            // find() returns a &'static Provider, so the token var is &'static str.
            let token_key: &'static str = alias
                .token_env_vars
                .first()
                .unwrap_or_else(|| panic!("token env var for {canonical}"))
                .as_str();
            let (output, result) = execute_models(
                &["--provider", legacy, "--format", "json"],
                vec![
                    with_test_config(env_map([(token_key, "test-key")])),
                    with_providers(BTreeMap::new()),
                    with_catalog(Store::new().with_model(
                        new_id(&canonical, "catalog-only"),
                        Model {
                            modalities: Modalities {
                                output: vec!["text".to_string()],
                                ..Default::default()
                            },
                            ..Default::default()
                        },
                    )),
                ],
            )
            .await;
            assert!(result.is_ok(), "{legacy}: {result:?}");
            let rows: Vec<ModelRow> = serde_json::from_str(&output).unwrap();
            assert!(!rows.is_empty(), "{legacy}: {output}");
            let mut catalog_found = false;
            for row in &rows {
                assert_eq!(row.provider, canonical, "{legacy}");
                catalog_found |= row.model == "catalog-only";
            }
            assert!(catalog_found, "{legacy}: catalog-only model missing");
        }
    }

    #[tokio::test]
    async fn models_list_command_legacy_named_custom_provider_filter() {
        for legacy in ["fireworks", "together", "moonshot", "opencode-zen"] {
            let capital = format!("{}{}", &legacy[..1].to_uppercase(), &legacy[1..]);
            for name in [legacy.to_string(), capital.clone()] {
                let server = new_custom_provider_server(&["custom-model"]).await;
                for filter in [
                    legacy.to_string(),
                    capital.clone(),
                    legacy.to_uppercase(),
                ] {
                    let (output, result) = execute_models(
                        &["--provider", &filter, "--format", "json"],
                        vec![
                            with_test_config(env_map([(
                                "MYPROVIDER_API_KEY",
                                "custom-key",
                            )])),
                            with_providers(BTreeMap::from([(
                                name.clone(),
                                ProviderConfig {
                                    base_url: server.uri(),
                                    token_key: "MYPROVIDER_API_KEY".to_string(),
                                    ..Default::default()
                                },
                            )])),
                        ],
                    )
                    .await;
                    assert!(result.is_ok(), "{name}/{filter}: {result:?}");
                    let rows: Vec<ModelRow> = serde_json::from_str(&output).unwrap();
                    assert_eq!(rows.len(), 1, "{name}/{filter}:\n{output}");
                    assert_eq!(rows[0].provider, name, "{name}/{filter}");
                    assert_eq!(rows[0].model, "custom-model");
                }
            }
        }
    }

    #[tokio::test]
    async fn models_list_command_gateway_legacy_provider_filter() {
        for legacy in ["fireworks", "together", "moonshot", "opencode-zen"] {
            let canonical = canonical_provider_id(legacy);
            for served_provider in [legacy, canonical] {
                let served_id = format!("{served_provider}/served-model");
                let gateway = new_gateway_server(&format!(
                    r#"{{"object":"list","data":[{{"id":"{}"}},{{"id":"openai/other-model"}}]}}"#,
                    served_id
                ))
                .await;
                for filter in [legacy, canonical] {
                    let (output, result) = execute_models(
                        &[
                            "--models-gateway",
                            &gateway.uri(),
                            "--provider",
                            filter,
                            "--format",
                            "json",
                        ],
                        vec![
                            with_test_config(gateway_test_env(BTreeMap::new())),
                            with_providers(BTreeMap::new()),
                            with_catalog(Store::new()),
                        ],
                    )
                    .await;
                    assert!(
                        result.is_ok(),
                        "{served_provider}/{filter}: {result:?}"
                    );
                    let rows: Vec<ModelRow> = serde_json::from_str(&output).unwrap();
                    assert_eq!(rows.len(), 1, "{served_provider}/{filter}:\n{output}");
                    assert_eq!(rows[0].provider, served_provider);
                    assert_eq!(rows[0].model, "served-model");
                    assert_eq!(
                        format!("{}/{}", rows[0].provider, rows[0].model),
                        served_id
                    );
                }
            }
        }
    }

    #[tokio::test]
    async fn models_list_command_legacy_custom_provider_precedence() {
        for legacy in ["fireworks", "together", "moonshot", "opencode-zen"] {
            let canonical = canonical_provider_id(legacy);
            let name = format!("{}{}", &legacy[..1].to_uppercase(), &legacy[1..]);
            let custom = new_custom_provider_server(&["custom-model"]).await;
            let gateway_model = format!("{canonical}/gateway-model");
            let legacy_gateway_model = format!("{legacy}/legacy-gateway-model");
            let gateway = new_gateway_server(&format!(
                r#"{{"object":"list","data":[{{"id":"{}"}},{{"id":"{}"}}]}}"#,
                gateway_model, legacy_gateway_model
            ))
            .await;
            let cases = [
                (
                    legacy,
                    vec![
                        ModelRow {
                            provider: name.clone(),
                            model: "custom-model".into(),
                            default: false,
                        },
                        ModelRow {
                            provider: legacy.to_string(),
                            model: "legacy-gateway-model".into(),
                            default: false,
                        },
                    ],
                ),
                (
                    canonical,
                    vec![ModelRow {
                        provider: canonical.to_string(),
                        model: "gateway-model".into(),
                        default: false,
                    }],
                ),
            ];
            for (filter, want) in cases {
                let env = gateway_test_env(env_map([("MYPROVIDER_API_KEY", "custom-key")]));
                let (output, result) = execute_models(
                    &[
                        "--models-gateway",
                        &gateway.uri(),
                        "--provider",
                        filter,
                        "--format",
                        "json",
                    ],
                    vec![
                        with_test_config(env),
                        with_catalog(Store::new()),
                        with_providers(BTreeMap::from([(
                            name.clone(),
                            ProviderConfig {
                                base_url: custom.uri(),
                                token_key: "MYPROVIDER_API_KEY".to_string(),
                                ..Default::default()
                            },
                        )])),
                    ],
                )
                .await;
                assert!(result.is_ok(), "{legacy}/{filter}: {result:?}");
                let rows: Vec<ModelRow> = serde_json::from_str(&output).unwrap();
                assert_eq!(rows, want, "{legacy}/{filter}");
            }
        }
    }

    #[tokio::test]
    async fn models_list_command_case_duplicate_custom_provider_filter() {
        let upper = new_custom_provider_server(&["upper-model"]).await;
        let lower = new_custom_provider_server(&["lower-model"]).await;
        let (output, result) = execute_models(
            &["--provider", "FiReWoRkS", "--format", "json"],
            vec![
                with_test_config(env_map([("MYPROVIDER_API_KEY", "custom-key")])),
                with_providers(BTreeMap::from([
                    (
                        "Fireworks".to_string(),
                        ProviderConfig {
                            base_url: upper.uri(),
                            token_key: "MYPROVIDER_API_KEY".to_string(),
                            ..Default::default()
                        },
                    ),
                    (
                        "fireworks".to_string(),
                        ProviderConfig {
                            base_url: lower.uri(),
                            token_key: "MYPROVIDER_API_KEY".to_string(),
                            ..Default::default()
                        },
                    ),
                ])),
            ],
        )
        .await;
        assert!(result.is_ok(), "{result:?}");
        let rows: Vec<ModelRow> = serde_json::from_str(&output).unwrap();
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0].provider, "Fireworks");
        assert_eq!(rows[0].model, "upper-model");
        assert_eq!(rows[1].provider, "fireworks");
        assert_eq!(rows[1].model, "lower-model");
    }

    // ------------------------------------------------------------------
    // Go TestModelsListCommand_LunarouteLiveDiscovery and
    // TestModelsListCommand_InferenceFiltersStaleCatalogModels
    // ------------------------------------------------------------------

    #[tokio::test]
    async fn models_list_command_lunaroute_live_discovery() {
        struct Case {
            name: &'static str,
            env: BTreeMap<String, String>,
            args: Vec<&'static str>,
            want_requests: usize,
            want_live: bool,
        }
        let cases = [
            Case {
                name: "filtered with key",
                env: env_map([("LUNAROUTE_API_KEY", "lr_test")]),
                args: vec!["--provider", "lunaroute"],
                want_requests: 1,
                want_live: true,
            },
            Case {
                name: "no key",
                env: BTreeMap::new(),
                args: vec![],
                want_requests: 0,
                want_live: false,
            },
            Case {
                name: "unfiltered",
                env: env_map([("LUNAROUTE_API_KEY", "lr_test")]),
                args: vec![],
                want_requests: 0,
                want_live: false,
            },
        ];
        for case in cases {
            let server = MockServer::start().await;
            Mock::given(method("GET"))
                .and(path("/v1/models"))
                .respond_with(ResponseTemplate::new(200).set_body_string(
                    r#"{"data":[{"id":"glm-live-only"},{"id":"glm-live-only"},{"id":"text-embedding-test"}]}"#,
                ))
                .mount(&server)
                .await;

            let (output, result) = execute_models(
                &case.args,
                vec![
                    with_test_config(case.env),
                    // Go mutates catalog.Providers["lunaroute"].BaseURL to the
                    // test server; the seam replaces that mutation.
                    alias_override("lunaroute", server.uri()),
                ],
            )
            .await;
            assert!(result.is_ok(), "{}: {result:?}", case.name);

            let reqs = server.received_requests().await.unwrap();
            assert_eq!(reqs.len(), case.want_requests, "{}", case.name);
            if case.want_live {
                assert_eq!(
                    reqs[0]
                        .headers
                        .get("Authorization")
                        .and_then(|v| v.to_str().ok()),
                    Some("Bearer lr_test"),
                    "{}",
                    case.name
                );
                assert_eq!(output.matches("glm-live-only").count(), 1, "{}", case.name);
                assert_contains(&output, "glm-5.3", case.name);
                assert_not_contains(&output, "text-embedding-test", case.name);
            } else {
                assert_not_contains(&output, "glm-live-only", case.name);
            }
        }
    }

    /// Go's embedded snapshot carries exactly these stale Inference.net IDs
    /// in its inference provider (all text-output); the catalog's
    /// `excluded_catalog_models` for inference is what keeps them out of the
    /// listing and forces the live-discovery fallback.
    fn inference_snapshot_store() -> Store {
        let text = || Modalities {
            output: vec!["text".to_string()],
            ..Default::default()
        };
        Store::new()
            .with_model(
                new_id("inference", "google/gemma-3"),
                Model {
                    name: "Google Gemma 3".into(),
                    family: "gemma".into(),
                    modalities: text(),
                    ..Default::default()
                },
            )
            .with_model(
                new_id("inference", "meta/llama-3.2-1b-instruct"),
                Model {
                    name: "Llama 3.2 1B Instruct".into(),
                    family: "llama".into(),
                    modalities: text(),
                    ..Default::default()
                },
            )
            .with_model(
                new_id("inference", "meta/llama-3.2-3b-instruct"),
                Model {
                    name: "Llama 3.2 3B Instruct".into(),
                    family: "llama".into(),
                    modalities: text(),
                    ..Default::default()
                },
            )
    }

    async fn inference_mock_server(models: &[&str]) -> MockServer {
        let server = MockServer::start().await;
        let data: Vec<String> = models
            .iter()
            .map(|m| format!("{{\"id\":\"{m}\"}}"))
            .collect();
        let body = format!(r#"{{"object":"list","data":[{}]}}"#, data.join(","));
        Mock::given(method("GET"))
            .and(path("/v1/models"))
            .respond_with(ResponseTemplate::new(200).set_body_string(body))
            .mount(&server)
            .await;
        server
    }

    /// Regression test for stale Inference.net IDs in models.dev that return
    /// 404 model_not_found from Inference.net's API. Both filtered and
    /// unfiltered listings must omit those stale IDs; explicit
    /// --provider inference falls back to live /v1/models discovery when
    /// models.dev has no usable entries left.
    #[tokio::test]
    async fn models_list_command_inference_snapshot_filtered_with_key_uses_live_discovery() {
        let server = inference_mock_server(&[
            "glm-5.3",
            "deepseek-v4.1-flash",
            "moonshotai/kimi-k3.1-pro",
        ])
        .await;

        let (output, result) = execute_models(
            &["--provider", "inference", "--format", "json"],
            vec![
                with_test_config(env_map([("INFERENCE_API_KEY", "inf_test")])),
                with_catalog(inference_snapshot_store()),
                alias_override("inference", server.uri()),
            ],
        )
        .await;
        assert!(result.is_ok(), "{result:?}");

        assert_eq!(server.received_requests().await.unwrap().len(), 1);

        let rows: Vec<ModelRow> = serde_json::from_str(&output).unwrap();
        let mut got_models = Vec::new();
        for row in &rows {
            assert_eq!(row.provider, "inference");
            got_models.push(row.model.clone());
        }
        assert!(got_models.contains(&"glm-5.3".to_string()));
        assert!(got_models.contains(&"deepseek-v4.1-flash".to_string()));
        assert!(got_models.contains(&"moonshotai/kimi-k3.1-pro".to_string()));
        for stale in [
            "google/gemma-3",
            "meta/llama-3.2-1b-instruct",
            "meta/llama-3.2-3b-instruct",
        ] {
            assert!(!got_models.contains(&stale.to_string()), "stale {stale}");
        }
    }

    #[tokio::test]
    async fn models_list_command_inference_snapshot_unfiltered_omits_stale_models() {
        let server = inference_mock_server(&["glm-5.3"]).await;

        let (output, result) = execute_models(
            &["--format", "json"],
            vec![
                with_test_config(env_map([("INFERENCE_API_KEY", "inf_test")])),
                with_catalog(inference_snapshot_store()),
                alias_override("inference", server.uri()),
            ],
        )
        .await;
        assert!(result.is_ok(), "{result:?}");

        assert_eq!(server.received_requests().await.unwrap().len(), 0);

        let rows: Vec<ModelRow> = serde_json::from_str(&output).unwrap();
        let got_inference: Vec<&str> = rows
            .iter()
            .filter(|r| r.provider == "inference")
            .map(|r| r.model.as_str())
            .collect();
        assert_eq!(got_inference, vec!["glm-5.3"]);
    }

    #[tokio::test]
    async fn models_list_command_inference_valid_entry_skips_live_fetch() {
        // models.dev entry with a valid model skips live fetch and still
        // omits the stale IDs.
        let server = inference_mock_server(&[
            "glm-5.3",
            "deepseek-v4.1-flash",
            "moonshotai/kimi-k3.1-pro",
        ])
        .await;

        let (output, result) = execute_models(
            &["--provider", "inference", "--format", "json"],
            vec![
                with_test_config(env_map([("INFERENCE_API_KEY", "inf_test")])),
                with_catalog(
                    Store::new()
                        .with_model(
                            new_id("inference", "google/gemma-3"),
                            Model {
                                name: "Google Gemma 3".into(),
                                modalities: Modalities {
                                    output: vec!["text".to_string()],
                                    ..Default::default()
                                },
                                ..Default::default()
                            },
                        )
                        .with_model(
                            new_id("inference", "meta/llama-3.2-1b-instruct"),
                            Model {
                                name: "Llama 3.2 1B".into(),
                                modalities: Modalities {
                                    output: vec!["text".to_string()],
                                    ..Default::default()
                                },
                                ..Default::default()
                            },
                        )
                        .with_model(
                            new_id("inference", "deepseek-v4.1-flash"),
                            Model {
                                name: "DeepSeek V4.1 Flash".into(),
                                modalities: Modalities {
                                    output: vec!["text".to_string()],
                                    ..Default::default()
                                },
                                ..Default::default()
                            },
                        ),
                ),
                alias_override("inference", server.uri()),
            ],
        )
        .await;
        assert!(result.is_ok(), "{result:?}");

        assert_eq!(server.received_requests().await.unwrap().len(), 0);

        let rows: Vec<ModelRow> = serde_json::from_str(&output).unwrap();
        let mut got_models = Vec::new();
        for row in &rows {
            assert_eq!(row.provider, "inference");
            got_models.push(row.model.clone());
        }
        let mut want = vec!["glm-5.3".to_string(), "deepseek-v4.1-flash".to_string()];
        want.sort();
        got_models.sort();
        assert_eq!(got_models, want);
    }

    #[tokio::test]
    async fn models_list_command_inference_custom_provider_skips_live_discovery() {
        let server = inference_mock_server(&["unused"]).await;
        let custom_server = new_custom_provider_server(&["local-custom-model"]).await;

        for custom_name in ["inference", "Inference"] {
            for filter in ["inference", "Inference"] {
                let (output, result) = execute_models(
                    &["--provider", filter, "--format", "json"],
                    vec![
                        with_test_config(BTreeMap::new()),
                        with_catalog(inference_snapshot_store()),
                        with_providers(BTreeMap::from([(
                            custom_name.to_string(),
                            ProviderConfig {
                                base_url: custom_server.uri(),
                                ..Default::default()
                            },
                        )])),
                        alias_override("inference", server.uri()),
                    ],
                )
                .await;
                assert!(result.is_ok(), "{custom_name}/{filter}: {result:?}");

                assert_eq!(
                    server.received_requests().await.unwrap().len(),
                    0,
                    "built-in Inference.net discovery must be skipped when a custom provider matches"
                );

                let rows: Vec<ModelRow> = serde_json::from_str(&output).unwrap();
                let got_models: Vec<&str> = rows.iter().map(|r| r.model.as_str()).collect();
                assert!(got_models.contains(&"local-custom-model"));
                assert!(!got_models.contains(&"deepseek-v4.1-flash"));
                assert!(!got_models.contains(&"moonshotai/kimi-k3.1-pro"));
            }
        }
    }

    // ------------------------------------------------------------------
    // Go TestFetchModelsFromURL_*
    // ------------------------------------------------------------------

    #[tokio::test]
    async fn fetch_models_from_url_success() {
        let server = new_gateway_server(
            r#"{"object":"list","data":[
                {"id":"model-a","object":"model"},
                {"id":"model-b","object":"model"},
                {"id":"model-c","object":"model"}
            ]}"#,
        )
        .await;

        let models =
            fetch_models_from_url(&Context::background(), &format!("{}/v1/models", server.uri()))
                .await;
        assert_eq!(models, vec!["model-a", "model-b", "model-c"]);
    }

    #[tokio::test]
    async fn fetch_models_from_url_non200() {
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .respond_with(ResponseTemplate::new(404))
            .mount(&server)
            .await;

        let models =
            fetch_models_from_url(&Context::background(), &format!("{}/v1/models", server.uri()))
                .await;
        assert!(models.is_empty());
    }

    #[tokio::test]
    async fn fetch_models_from_url_status500() {
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .respond_with(ResponseTemplate::new(500))
            .mount(&server)
            .await;

        let models =
            fetch_models_from_url(&Context::background(), &format!("{}/v1/models", server.uri()))
                .await;
        assert!(models.is_empty());
    }

    #[tokio::test]
    async fn fetch_models_from_url_malformed_json() {
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .respond_with(ResponseTemplate::new(200).set_body_string("not json"))
            .mount(&server)
            .await;

        let models =
            fetch_models_from_url(&Context::background(), &format!("{}/v1/models", server.uri()))
                .await;
        assert!(models.is_empty());
    }

    #[tokio::test]
    async fn fetch_models_from_url_empty_body() {
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .respond_with(ResponseTemplate::new(200))
            .mount(&server)
            .await;

        let models =
            fetch_models_from_url(&Context::background(), &format!("{}/v1/models", server.uri()))
                .await;
        assert!(models.is_empty());
    }

    #[tokio::test]
    async fn fetch_models_from_url_empty_data_array() {
        let server = new_gateway_server(r#"{"object":"list","data":[]}"#).await;

        let models =
            fetch_models_from_url(&Context::background(), &format!("{}/v1/models", server.uri()))
                .await;
        assert!(models.is_empty());
    }

    #[tokio::test]
    async fn fetch_models_from_url_duplicate_ids() {
        let server = new_gateway_server(
            r#"{"object":"list","data":[
                {"id":"dup"},
                {"id":"dup"},
                {"id":"unique"}
            ]}"#,
        )
        .await;

        let models =
            fetch_models_from_url(&Context::background(), &format!("{}/v1/models", server.uri()))
                .await;
        assert_eq!(models, vec!["dup", "dup", "unique"]);
    }

    #[tokio::test]
    async fn fetch_models_from_url_empty_ids() {
        let server = new_gateway_server(
            r#"{"object":"list","data":[
                {"id":""},
                {"id":"valid"},
                {"id":""}
            ]}"#,
        )
        .await;

        let models =
            fetch_models_from_url(&Context::background(), &format!("{}/v1/models", server.uri()))
                .await;
        assert_eq!(models, vec!["valid"]);
    }

    #[tokio::test]
    async fn fetch_models_from_url_context_canceled() {
        let server = new_gateway_server(r#"{"object":"list","data":[{"id":"x"}]}"#).await;

        let ctx = Context::background();
        ctx.cancel.cancel();

        let models = fetch_models_from_url(&ctx, &format!("{}/v1/models", server.uri())).await;
        assert!(models.is_empty());
        assert!(
            server.received_requests().await.unwrap().is_empty(),
            "server must not be reached with an already-canceled context"
        );
    }

    #[tokio::test]
    async fn fetch_models_from_url_skips_embedding_models() {
        // The function passes all model IDs through; embedding filtering is
        // done at the caller level (collectModels). Verify IDs are intact.
        let server = new_gateway_server(
            r#"{"object":"list","data":[
                {"id":"text-embedding-3"},
                {"id":"gpt-5"}
            ]}"#,
        )
        .await;

        let models =
            fetch_models_from_url(&Context::background(), &format!("{}/v1/models", server.uri()))
                .await;
        assert_eq!(models, vec!["text-embedding-3", "gpt-5"]);
    }
}