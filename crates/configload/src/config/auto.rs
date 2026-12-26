//! Port of `pkg/config/auto.go`: cloud-provider auto-selection for the `auto`
//! model, DMR local-model preference and the fallback error surfaced when no
//! model could be initialized. The credential-detection helpers
//! ([`api_credential_indicators`], [`credential_configured`]) come from
//! `pkg/config/discovery.go`; they are `pub(crate)`-shared with
//! [`super::discovery`], whose Go file declares them.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::sync::OnceLock;

use async_trait::async_trait;
use ruagent_config::latest;
use ruagent_core::Context;
use ruagent_model::provider::dmr::available::ModelNotAvailableError;
use ruagent_platform::catalog;
use ruagent_platform::environment::{DynProvider, MODEL_SETUP_DOCS_URL};

/// Go `DMRModelLister`: returns the IDs of the models currently available to
/// Docker Model Runner (i.e. pulled locally). It is injected so DMR discovery
/// can be stubbed in tests and disabled by callers that must stay
/// side-effect-free: `docker agent models` passes nil to avoid shelling out to
/// `docker model`, while the agent run path passes dmr.ListModels.
///
/// Deviation: Go's bare `func(ctx) ([]string, error)` becomes a trait, so the
/// lister parameter is `Option<&dyn DmrModelLister>` (Go nil ≡ `None`).
#[async_trait]
pub trait DmrModelLister: Send + Sync {
    async fn list(&self, ctx: &Context) -> ruagent_core::Result<Vec<String>>;
}

/// Defines a cloud provider and how to detect/describe its API keys.
/// Go `providerConfig`, renamed to avoid colliding with `latest::ProviderConfig`.
struct CloudProviderEntry {
    name: String,
    env_vars: Vec<String>,
    hint: String,
}

/// bedrockCredentialIndicators are quick heuristics for AWS credentials, which
/// can come from many sources:
///   - AWS_ACCESS_KEY_ID: explicit access key
///   - AWS_PROFILE / AWS_DEFAULT_PROFILE: named profile (credentials in ~/.aws/)
///   - AWS_WEB_IDENTITY_TOKEN_FILE: EKS/IRSA web identity
///   - AWS_CONTAINER_CREDENTIALS_RELATIVE_URI: ECS task role
///   - AWS_ROLE_ARN: assumed role
///
/// This won't catch all cases (e.g. EC2 instance profiles, SSO) but those
/// require network calls which would block interactive listings.
const BEDROCK_CREDENTIAL_INDICATORS: [&str; 6] = [
    "AWS_ACCESS_KEY_ID",
    "AWS_PROFILE",
    "AWS_DEFAULT_PROFILE",
    "AWS_WEB_IDENTITY_TOKEN_FILE",
    "AWS_CONTAINER_CREDENTIALS_RELATIVE_URI",
    "AWS_ROLE_ARN",
];

/// apiCredentialIndicators supplements token detection for APIs with native
/// auth (port of the discovery.go helper of the same name).
pub(crate) fn api_credential_indicators(api_type: &str) -> Vec<String> {
    match api_type {
        "google" => vec!["GOOGLE_GENAI_USE_VERTEXAI".to_string()],
        "amazon-bedrock" => BEDROCK_CREDENTIAL_INDICATORS
            .iter()
            .map(|s| (*s).to_string())
            .collect(),
        _ => Vec::new(),
    }
}

/// credentialConfigured (port of the discovery.go helper of the same name).
pub(crate) fn credential_configured(name: &str, value: &str) -> bool {
    if name == "GOOGLE_GENAI_USE_VERTEXAI" {
        // Go strconv.ParseBool truthy values; a parse error counts as unset.
        return matches!(value, "1" | "t" | "T" | "TRUE" | "true" | "True");
    }
    !value.is_empty()
}

/// cloudProviders defines the available cloud providers in priority order.
/// The first provider with a configured API key will be selected by
/// [`auto_model_config`]. DMR is always appended as the final fallback (not
/// listed here).
///
/// opencode is ordered before opencode-go because both share OPENCODE_API_KEY:
/// when the key is set, Zen wins auto-selection. A subscriber who only uses Go
/// should set the provider explicitly (e.g. `--model opencode-go/...`) rather
/// than relying on auto; see docs/providers/opencode-go for details.
fn cloud_providers() -> &'static [CloudProviderEntry] {
    static PROVIDERS: OnceLock<Vec<CloudProviderEntry>> = OnceLock::new();
    PROVIDERS.get_or_init(load_cloud_providers)
}

fn load_cloud_providers() -> Vec<CloudProviderEntry> {
    catalog::credential_providers()
        .into_iter()
        .map(|p| {
            let mut env_vars = p.token_env_vars;
            env_vars.extend(api_credential_indicators(&p.api_type));
            CloudProviderEntry {
                name: p.name,
                env_vars,
                hint: p.hint,
            }
        })
        .collect()
}

/// ProviderEnvVars associates a cloud provider known to auto-selection with
/// the environment variables that can supply its credentials.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProviderEnvVars {
    pub provider: String,
    pub env_vars: Vec<String>,
}

/// cloudProviderEnvVars returns, in auto-selection priority order, every cloud
/// provider with the environment variables that can hold its credentials.
/// Diagnostic commands (e.g. `docker agent doctor`) use it to report credential
/// state without duplicating the provider table.
pub fn cloud_provider_env_vars() -> Vec<ProviderEnvVars> {
    cloud_providers()
        .iter()
        .map(|p| ProviderEnvVars {
            provider: p.name.clone(),
            env_vars: p.env_vars.clone(),
        })
        .collect()
}

/// AutoModelFallbackError is returned when auto model selection fails because
/// no model could be initialized (no API keys configured and no usable Docker
/// Model Runner model, e.g. DMR not installed or the pull was declined).
///
/// `cause` is the underlying provider-initialization error, when available
/// (for example "model pull declined by user"). It is surfaced in the message
/// so the user understands why selection fell through, and exposed via
/// [`std::error::Error::source`] for Is/As callers.
pub struct AutoModelFallbackError {
    pub cause: Option<Box<dyn std::error::Error + Send + Sync>>,
}

impl fmt::Display for AutoModelFallbackError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if let Some(cause) = &self.cause {
            // Go errors.As against the pullErrorSummarizer interface; Rust
            // cannot downcast to a custom trait, so the chain is walked
            // probing the one production implementor (see pull_error_summary).
            match pull_error_summary(cause.as_ref()) {
                Some(summary) => {
                    writeln!(
                        f,
                        "Could not initialize the auto-selected model: {summary}\n"
                    )?;
                }
                None => {
                    writeln!(f, "Could not initialize the auto-selected model: {cause}\n")?;
                }
            }
        }
        writeln!(f, "No model is currently available.")?;
        writeln!(f)?;
        writeln!(f, "To fix this, you can:")?;
        writeln!(
            f,
            "  - Run `docker agent setup` to configure a provider API key or a local model interactively"
        )?;
        writeln!(
            f,
            "  - Pull a Docker Model Runner model, e.g. `docker model pull ai/qwen3`"
        )?;
        writeln!(
            f,
            "  - Install Docker Model Runner: https://docs.docker.com/ai/model-runner/get-started/"
        )?;
        writeln!(f, "  - Configure an API key for a cloud provider:")?;
        for p in cloud_providers() {
            writeln!(f, "    - {}: {}", p.name, p.hint)?;
        }
        writeln!(f)?;
        write!(
            f,
            "Step-by-step model setup (API key or local): {MODEL_SETUP_DOCS_URL}"
        )
    }
}

impl fmt::Debug for AutoModelFallbackError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("AutoModelFallbackError")
            .field("cause", &self.cause)
            .finish_non_exhaustive()
    }
}

impl std::error::Error for AutoModelFallbackError {
    /// Exposes the underlying initialization error so callers can inspect it
    /// (Go `Unwrap` for errors.Is/errors.As).
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self.cause.as_ref() {
            Some(cause) => Some(cause.as_ref()),
            None => None,
        }
    }
}

/// pullErrorSummarizer probe: implemented by provider errors (e.g. DMR pull
/// failures) that already carry their own multi-line actionable guidance. When
/// such an error is the cause, [`AutoModelFallbackError`] shows only its
/// concise summary so the two "To fix this" blocks don't stack.
///
/// Deviation: Go does `errors.As(cause, &summarizer)` against an interface;
/// std cannot downcast to a custom trait object, so the `source()` chain is
/// walked probing [`ModelNotAvailableError`], the one production implementor.
/// Public for teamloader's hasSummary/isAuto probe (teamloader.go:516).
pub fn pull_error_summary(err: &(dyn std::error::Error + 'static)) -> Option<String> {
    let mut cur = Some(err);
    while let Some(e) = cur {
        if let Some(mna) = e.downcast_ref::<ModelNotAvailableError>() {
            return Some(mna.model_pull_error_summary());
        }
        cur = e.source();
    }
    None
}

/// Go `DefaultModels = catalog.DefaultModels()`.
pub fn default_models() -> &'static BTreeMap<String, String> {
    static MODELS: OnceLock<BTreeMap<String, String>> = OnceLock::new();
    MODELS.get_or_init(|| catalog::default_models().into_iter().collect())
}

pub async fn available_providers(
    ctx: &Context,
    models_gateway: &str,
    env: &DynProvider,
) -> Vec<String> {
    if !models_gateway.is_empty() {
        // Default to anthropic when using a gateway
        return vec!["anthropic".to_string()];
    }

    let mut providers: Vec<String> = Vec::new();

    for p in cloud_providers() {
        for env_var in &p.env_vars {
            let key = env.get(ctx, env_var).await.unwrap_or_default();
            if credential_configured(env_var, &key) {
                providers.push(p.name.clone());
                break; // found one, no need to check other env vars for this provider
            }
        }
    }

    // DMR is always the final fallback
    providers.push("dmr".to_string());

    providers
}

pub async fn auto_model_config(
    ctx: &Context,
    models_gateway: &str,
    env: &DynProvider,
    default_model: Option<&latest::ModelConfig>,
    lister: Option<&dyn DmrModelLister>,
) -> latest::ModelConfig {
    // If user specified a default model config, use it (with defaults for
    // unset fields)
    if let Some(dm) = default_model {
        if !dm.provider.is_empty() && !dm.model.is_empty() {
            let mut result = dm.clone();
            if result.max_tokens.is_none() {
                result.max_tokens = preferred_max_tokens(&result.provider);
            }
            return result;
        }
    }

    let available = available_providers(ctx, models_gateway, env).await;
    let first_available = available
        .first()
        .expect("available_providers always appends dmr")
        .clone();

    let mut model = default_models()
        .get(&first_available)
        .cloned()
        .unwrap_or_default();
    if first_available == "dmr" {
        // Prefer a model the user already pulled so that, when DMR is set up
        // with models other than ai/qwen3:latest, auto-selection doesn't force
        // a pull prompt and then fail when it's declined.
        model = pick_dmr_model(ctx, &model, lister).await.0;
    }

    latest::ModelConfig {
        provider: first_available.clone(),
        model,
        max_tokens: preferred_max_tokens(&first_available),
        ..Default::default()
    }
}

/// pickDMRModel chooses which Docker Model Runner model a fallback selection
/// (the `auto` model or a `first_available` candidate) should use. It prefers
/// the configured default when it is already pulled locally; otherwise it falls
/// back to the first locally-available (non-embedding) model. When discovery
/// fails, finds nothing, or no lister is provided, it returns defaultModel
/// unchanged, preserving the behavior of pulling the default on demand.
///
/// The second element reports whether a locally-available model was chosen. It
/// is false when defaultModel was kept because no usable local model exists, so
/// callers know an on-demand pull would be required.
pub async fn pick_dmr_model(
    ctx: &Context,
    default_model: &str,
    lister: Option<&dyn DmrModelLister>,
) -> (String, bool) {
    let Some(lister) = lister else {
        return (default_model.to_string(), false);
    };

    let installed = match lister.list(ctx).await {
        Ok(models) => models,
        Err(e) => {
            tracing::debug!(
                error = %e,
                default = %default_model,
                "DMR model discovery failed during selection, using default"
            );
            return (default_model.to_string(), false);
        }
    };
    if installed.is_empty() {
        return (default_model.to_string(), false);
    }

    // The default is already pulled: use it so behavior is unchanged for users
    // who do have ai/qwen3:latest.
    if installed.iter().any(|m| m == default_model) {
        return (default_model.to_string(), true);
    }

    // The default model pulled under a different tag (e.g. ai/qwen3:Q4_K_M)
    // still satisfies "prefer the default", so match on the repository.
    let default_repo = dmr_model_repo(default_model);
    for m in &installed {
        if dmr_model_repo(m) == default_repo {
            tracing::debug!(
                model = %m,
                default = %default_model,
                "DMR selection using default model under a non-default tag"
            );
            return (m.clone(), true);
        }
    }

    // installed is sorted by the lister; pick the first chat-capable model so
    // the choice is deterministic and never lands on an embedding model.
    for m in &installed {
        if !looks_like_embedding_model(m) {
            tracing::debug!(
                model = %m,
                default_not_installed = %default_model,
                "DMR selection using locally-available model"
            );
            return (m.clone(), true);
        }
    }

    (default_model.to_string(), false)
}

/// preferLocalDMRModels adjusts `first_available` selectors that resolved to a
/// Docker Model Runner model so they use a locally-pulled model instead of
/// forcing an on-demand pull of the configured default. `selector_names` is the
/// set of model names that were `first_available` selectors before resolution
/// (their definitions in cfg are now concrete). cfg is mutated in place.
///
/// It returns the set of selector names that resolved to DMR but found no
/// usable local model, so callers can treat an initialization failure for those
/// as a "no model available" fallback rather than an opaque pull error.
///
/// Deviation: Go's `map[string]bool` (values unused) becomes a `BTreeSet`, so
/// iteration is deterministic instead of Go's random map order.
pub async fn prefer_local_dmr_models(
    ctx: &Context,
    cfg: &mut latest::Config,
    selector_names: &BTreeSet<String>,
    lister: Option<&dyn DmrModelLister>,
) -> BTreeSet<String> {
    let mut no_local = BTreeSet::new();
    for name in selector_names {
        let Some(mc) = cfg.models.get(name).cloned() else {
            continue;
        };
        if mc.provider != "dmr" || mc.model.is_empty() {
            continue;
        }
        let (chosen, found_local) = pick_dmr_model(ctx, &mc.model, lister).await;
        if chosen != mc.model {
            let mut mc = mc;
            mc.model = chosen;
            cfg.models.insert(name.clone(), mc);
        }
        if !found_local {
            no_local.insert(name.clone());
        }
    }
    no_local
}

/// dmrModelRepo returns the repository portion of a DMR model ID, dropping a
/// trailing ":<tag>" suffix (e.g. both "ai/qwen3:latest" and "ai/qwen3:Q4_K_M"
/// yield "ai/qwen3"). A trailing colon is only treated as a tag separator when
/// the suffix has no slash, so a registry host:port like "registry:5000/ai/x"
/// is preserved.
fn dmr_model_repo(id: &str) -> &str {
    match id.rfind(':') {
        Some(idx) if !id[idx + 1..].contains('/') => &id[..idx],
        _ => id,
    }
}

/// looksLikeEmbeddingModel reports whether a DMR model ID names an embedding
/// model, which should never be chosen as an agent's chat model. It is a simple
/// name-substring heuristic (e.g. "ai/embeddinggemma"); the model picker layer
/// applies a richer models.dev-backed check for display purposes.
fn looks_like_embedding_model(model_id: &str) -> bool {
    model_id.to_lowercase().contains("embed")
}

pub fn preferred_max_tokens(provider_name: &str) -> Option<i64> {
    Some(if provider_name == "dmr" { 16000 } else { 32000 })
}

/// autoEmbeddingModelConfigs returns the ordered list of embedding-capable
/// models to try when a RAG strategy uses `model: auto` for embeddings.
///
/// The priority is:
///  1. OpenAI -> text-embedding-3-small model
///  2. DMR -> Google's embeddinggemma model (via Docker Model Runner)
pub fn auto_embedding_model_configs() -> Vec<latest::ModelConfig> {
    vec![
        latest::ModelConfig {
            provider: "openai".to_string(),
            model: "text-embedding-3-small".to_string(),
            ..Default::default()
        },
        latest::ModelConfig {
            provider: "dmr".to_string(),
            model: "ai/embeddinggemma".to_string(),
            ..Default::default()
        },
    ]
}

#[cfg(test)]
#[path = "auto_tests.rs"]
mod auto_tests;
