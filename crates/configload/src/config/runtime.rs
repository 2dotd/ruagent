//! Port of `pkg/config/runtime.go`: `RuntimeConfig`, the per-run settings
//! shared by the team loader, toolsets and runtime.

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

use ruagent_config::latest;
use ruagent_model::provider::factory::Registry;
use ruagent_model::provider::options::Opt;
use ruagent_platform::environment::{
    absolute_paths, default_sources, read_env_file, new_chain, source_providers, DynProvider, EnvFilesProvider,
};
use ruagent_platform::modelsdev::Store;
use tracing::error;

/// Go `config.Config` (embedded in `RuntimeConfig`).
#[derive(Clone, Default)]
pub struct Config {
    pub env_files: Vec<String>,
    pub models_gateway: String,
    pub default_model: Option<latest::ModelConfig>,
    pub global_code_mode: bool,
    pub working_dir: String,
    /// `None` mirrors a nil Go map.
    pub models: Option<BTreeMap<String, latest::ModelConfig>>,
    pub providers: Option<BTreeMap<String, latest::ProviderConfig>>,
    /// Opaque encrypted agent YAML forwarded to a trusted Docker models
    /// gateway (`X-Cagent-Encrypted-Config`); ignored elsewhere.
    pub encrypted_config: String,
    /// Host overrides for evaluators, such as the recording transport.
    pub evaluator_options: Vec<Opt>,
    /// Flavor patches enabled when loading agent configs, in order.
    pub flavors: Vec<String>,
    /// Hook overrides from user config and CLI flags.
    pub global_hooks: Option<latest::HooksConfig>,
    pub hook_pre_tool_use: Vec<String>,
    pub hook_post_tool_use: Vec<String>,
    pub hook_session_start: Vec<String>,
    pub hook_session_end: Vec<String>,
    pub hook_on_user_input: Vec<String>,
    pub hook_stop: Vec<String>,
    pub mcp_tool_name: String,
    pub mcp_keep_alive: Duration,
    /// Public HTTPS URL advertised as the OAuth `redirect_uri` for unmanaged
    /// MCP OAuth flows; empty keeps the client-driven contract.
    pub mcp_oauth_redirect_uri: String,
}

type StoreResult = Result<Arc<Store>, String>;
type Fallback = Arc<dyn Fn() -> Option<Store> + Send + Sync>;

/// Go `RuntimeConfig`. Lazily resolved values (env provider, models.dev
/// store) are cached per instance; [`RuntimeConfig::clone_config`] carries
/// them over resolved, like Go's `Clone`.
#[derive(Default)]
pub struct RuntimeConfig {
    pub config: Config,
    /// Bypasses host environment and credential discovery.
    pub env_provider_override: Option<DynProvider>,
    /// Kept for compatibility; prefer `env_provider_override`.
    pub env_provider_for_tests: Option<DynProvider>,
    env_provider_cached: OnceLock<DynProvider>,
    env_files_err: Mutex<Option<String>>,
    /// Optional catalog data after a cache/network miss.
    pub models_dev_fallback: Option<Fallback>,
    pub models_dev_store_override: Option<Arc<Store>>,
    models_dev_store: OnceLock<StoreResult>,
    /// Instantiates providers for toolsets that build them at load time
    /// (RAG embeddings/reranking). `None` falls back to an empty registry.
    pub provider_registry: Option<Arc<Registry>>,
}

impl std::ops::Deref for RuntimeConfig {
    type Target = Config;
    fn deref(&self) -> &Config {
        &self.config
    }
}

impl std::ops::DerefMut for RuntimeConfig {
    fn deref_mut(&mut self) -> &mut Config {
        &mut self.config
    }
}

impl From<Config> for RuntimeConfig {
    fn from(config: Config) -> Self {
        Self {
            config,
            ..Default::default()
        }
    }
}

impl RuntimeConfig {
    /// Go `Clone`: an independent copy whose env provider and models.dev
    /// store are already resolved (and shared with the original).
    pub fn clone_config(&self) -> RuntimeConfig {
        let store = self.models_dev_store();
        let env = self.env_provider();
        let clone = RuntimeConfig {
            config: self.config.clone(),
            env_provider_override: self.env_provider_override.clone(),
            env_provider_for_tests: self.env_provider_for_tests.clone(),
            env_provider_cached: OnceLock::new(),
            env_files_err: Mutex::new(self.env_files_err.lock().unwrap().clone()),
            models_dev_fallback: self.models_dev_fallback.clone(),
            models_dev_store_override: self.models_dev_store_override.clone(),
            models_dev_store: OnceLock::new(),
            provider_registry: self.provider_registry.clone(),
        };
        let _ = clone.env_provider_cached.set(env);
        let _ = clone.models_dev_store.set(store);
        clone
    }

    /// Go `CloneWithFreshEnvironment`: reloads credential sources unless an
    /// explicit override owns them.
    pub fn clone_with_fresh_environment(&self) -> RuntimeConfig {
        let mut clone = self.clone_config();
        if clone.env_provider_override.is_none() && clone.env_provider_for_tests.is_none() {
            *clone.env_files_err.lock().unwrap() = None;
            let env = clone.computed_env_provider();
            clone.env_provider_cached = OnceLock::new();
            let _ = clone.env_provider_cached.set(env);
        }
        clone
    }

    /// Go `ModelsDevStore`: the lazily created store, or the override.
    pub fn models_dev_store(&self) -> StoreResult {
        if let Some(s) = &self.models_dev_store_override {
            return Ok(s.clone());
        }
        self.models_dev_store
            .get_or_init(|| {
                let store = self
                    .models_dev_fallback
                    .as_ref()
                    .and_then(|f| f())
                    .unwrap_or_default();
                Ok(Arc::new(store))
            })
            .clone()
    }

    /// Go `ProviderRegistryOrDefault`.
    pub fn provider_registry_or_default(&self) -> Arc<Registry> {
        self.provider_registry.clone().unwrap_or_else(Registry::empty)
    }

    /// Go `EnvProvider`: override, test provider, or the cached default chain
    /// (env files first, then the default sources).
    pub fn env_provider(&self) -> DynProvider {
        if let Some(p) = &self.env_provider_override {
            return p.clone();
        }
        if let Some(p) = &self.env_provider_for_tests {
            return p.clone();
        }
        self.env_provider_cached
            .get_or_init(|| self.computed_env_provider())
            .clone()
    }

    /// Go `EnvFilesError`: why `--env-from-file` could not be applied. The
    /// chain silently falls back to the default sources in that case.
    pub fn env_files_error(&self) -> Option<String> {
        self.env_provider();
        self.env_files_err.lock().unwrap().clone()
    }

    fn computed_env_provider(&self) -> DynProvider {
        let sources = source_providers(default_sources());
        let default_env = || -> DynProvider { Arc::new(new_chain(source_providers(default_sources()))) };
        let fail = |e: String| {
            *self.env_files_err.lock().unwrap() = Some(e);
            default_env()
        };
        let abs: Vec<PathBuf> = match absolute_paths(
            std::path::Path::new(&self.config.working_dir),
            &self.config.env_files,
        ) {
            Ok(p) => p,
            Err(e) => {
                error!(error = %e, "Failed to make env file paths absolute");
                return fail(e);
            }
        };
        let files = match EnvFilesProvider::new(&abs) {
            Ok(p) => p,
            Err(e) => {
                // io errors carry no path; Go's os.Open error names the file.
                let failed = abs
                    .iter()
                    .find(|p| read_env_file(p).is_err())
                    .map(|p| format!("{}: {e}", p.display()))
                    .unwrap_or_else(|| e.to_string());
                error!(error = %failed, "Failed to read env files");
                return fail(failed);
            }
        };
        // Env files join the same chain so overrides apply across sources.
        let mut chain: Vec<DynProvider> = vec![Arc::new(files)];
        chain.extend(sources);
        Arc::new(new_chain(chain))
    }
}

#[cfg(test)]
#[path = "runtime_tests.rs"]
mod tests;
