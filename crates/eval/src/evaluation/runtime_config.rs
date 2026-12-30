//! The slice of docker-agent `pkg/config` (`RuntimeConfig`, `Source`,
//! `sources.Resolve`, `config.Load`, `MergeGlobalProviders`) and
//! `pkg/evaluator/provider` the evaluation package needs.
//!
//! Deviation: `ruagent-configload` is still being ported, so these are small
//! traits with file-based defaults; Go's injection points
//! (`EnvProviderForTests`, `ProviderRegistry`) become optional fields here,
//! alongside the process and evaluator seams.

use std::collections::BTreeMap;
use std::path::Path;
use std::sync::Arc;

use async_trait::async_trait;
use ruagent_config::latest::{self, EvaluatorConfig, ProviderConfig};
use ruagent_core::Context;
use ruagent_model::config::environment as model_env;
use ruagent_model::provider::factory::Registry;
use ruagent_platform::environment::{OsEnvProvider, Provider as EnvProvider};

use super::command::{CommandRunner, TokioCommandRunner};
use super::error::{Error, Result};
use super::judge_evaluator::{Evaluator, EvaluatorResult};
use ruagent_model::provider::options as model_options;

/// Go `config.Source` (plus the optional `EncryptedConfigSource`).
#[async_trait]
pub trait AgentSource: Send + Sync {
    fn name(&self) -> String;
    fn parent_dir(&self) -> String;
    async fn read(&self, ctx: &Context) -> Result<Vec<u8>>;
    /// Go `EncryptedConfigSource.EncryptedConfig`; empty when unsupported.
    fn encrypted_config(&self) -> String {
        String::new()
    }
}

/// Go `config.NewFileSource`.
#[derive(Debug, Clone)]
pub struct FileSource {
    path: String,
}

impl FileSource {
    // Go `config.NewFileSource` returns the `Source` interface, so `new`
    // intentionally hands back `Arc<dyn AgentSource>` rather than `Self`.
    #[allow(clippy::new_ret_no_self)]
    pub fn new(path: impl Into<String>) -> Arc<dyn AgentSource> {
        Arc::new(Self { path: path.into() })
    }
}

#[async_trait]
impl AgentSource for FileSource {
    fn name(&self) -> String {
        self.path.clone()
    }

    fn parent_dir(&self) -> String {
        match Path::new(&self.path).parent() {
            Some(p) if !p.as_os_str().is_empty() => p.to_string_lossy().into_owned(),
            _ => ".".into(),
        }
    }

    async fn read(&self, _: &Context) -> Result<Vec<u8>> {
        let file_name = Path::new(&self.path)
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
        tokio::fs::read(&self.path)
            .await
            .map_err(|e| Error::from(e).wrap(format!("reading config file {file_name}")))
    }
}

/// Go `sources.Resolve` + `config.Load`.
#[async_trait]
pub trait ConfigLoader: Send + Sync {
    async fn resolve(&self, agent_filename: &str) -> Result<Arc<dyn AgentSource>>;
    async fn load(
        &self,
        ctx: &Context,
        source: &dyn AgentSource,
        flavors: &[String],
    ) -> Result<latest::Config>;
}

/// Default loader: local files, latest schema only.
///
/// Deviation: no version upgrade chain, flavors or full validation (those
/// live in `pkg/config`, not yet ported); only the "at least one agent" check.
#[derive(Debug, Default, Clone, Copy)]
pub struct FileConfigLoader;

#[async_trait]
impl ConfigLoader for FileConfigLoader {
    async fn resolve(&self, agent_filename: &str) -> Result<Arc<dyn AgentSource>> {
        Ok(FileSource::new(agent_filename))
    }

    async fn load(
        &self,
        ctx: &Context,
        source: &dyn AgentSource,
        flavors: &[String],
    ) -> Result<latest::Config> {
        if !flavors.is_empty() {
            tracing::warn!(
                ?flavors,
                "config flavors are not applied by the default loader"
            );
        }
        let data = source.read(ctx).await?;
        let cfg = latest::parse(&data).map_err(|e| Error::msg(e.to_string()))?;
        if cfg.agents.0.is_empty() {
            return Err(Error::msg("at least one agent must be configured"));
        }
        Ok(cfg)
    }
}

/// Options passed to an evaluator constructor (Go `options.Opt` subset).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct EvaluatorOptions {
    pub gateway: String,
    pub encrypted_config: String,
}

/// Go `evaluator/provider.New`.
#[async_trait]
pub trait EvaluatorFactory: Send + Sync {
    async fn new_evaluator(
        &self,
        ctx: &Context,
        cfg: &EvaluatorConfig,
        env: Arc<dyn EnvProvider>,
        opts: &EvaluatorOptions,
    ) -> Result<Arc<dyn Evaluator>>;
}

/// Go `evaluatorprovider.New`: the typesafe / OpenAI / Google evaluator
/// clients of `ruagent-model`, which the CLI injects.
#[derive(Debug, Default, Clone, Copy)]
pub struct ProviderEvaluatorFactory;

#[async_trait]
impl EvaluatorFactory for ProviderEvaluatorFactory {
    async fn new_evaluator(
        &self,
        ctx: &Context,
        cfg: &EvaluatorConfig,
        env: Arc<dyn EnvProvider>,
        opts: &EvaluatorOptions,
    ) -> Result<Arc<dyn Evaluator>> {
        let opts = vec![
            model_options::with_gateway(opts.gateway.clone()),
            model_options::with_encrypted_config(opts.encrypted_config.clone()),
        ];
        let client = ruagent_model::evaluator::provider::new(ctx, cfg, Some(env), opts)
            .await
            .map_err(|e| Error::msg(e.to_string()))?;
        Ok(Arc::new(PlatformEvaluator(client)))
    }
}

/// Adapts a `ruagent-platform` evaluator to the judge's contract.
struct PlatformEvaluator(Arc<dyn ruagent_platform::evaluator::Evaluator>);

#[async_trait]
impl Evaluator for PlatformEvaluator {
    async fn evaluate(
        &self,
        ctx: &Context,
        state: serde_json::Value,
    ) -> Result<Option<EvaluatorResult>> {
        let result = self
            .0
            .evaluate(ctx, state)
            .await
            .map_err(|e| Error::msg(e.to_string()))?;
        Ok(Some(EvaluatorResult {
            kind: result.r#type,
            probability: result.probability,
        }))
    }
}

/// Go `config.RuntimeConfig` (fields read by the evaluation package).
#[derive(Clone, Default)]
pub struct RuntimeConfig {
    pub encrypted_config: String,
    pub flavors: Vec<String>,
    /// User-level provider connection defaults.
    pub providers: BTreeMap<String, ProviderConfig>,
    pub models_gateway: String,
    pub env_provider: Option<Arc<dyn EnvProvider>>,
    pub provider_registry: Option<Arc<Registry>>,
    pub evaluator_factory: Option<Arc<dyn EvaluatorFactory>>,
    pub command_runner: Option<Arc<dyn CommandRunner>>,
    pub config_loader: Option<Arc<dyn ConfigLoader>>,
}

impl RuntimeConfig {
    /// Go `EnvProvider()`: the process environment unless overridden.
    pub fn env_provider(&self) -> Arc<dyn EnvProvider> {
        self.env_provider
            .clone()
            .unwrap_or_else(|| Arc::new(OsEnvProvider::new()))
    }

    /// Go `ProviderRegistryOrDefault()`: the package default registry is empty.
    pub fn provider_registry_or_default(&self) -> Arc<Registry> {
        self.provider_registry
            .clone()
            .unwrap_or_else(Registry::empty)
    }

    pub fn command_runner(&self) -> Arc<dyn CommandRunner> {
        self.command_runner
            .clone()
            .unwrap_or_else(|| Arc::new(TokioCommandRunner::default()))
    }

    pub fn config_loader(&self) -> Arc<dyn ConfigLoader> {
        self.config_loader
            .clone()
            .unwrap_or_else(|| Arc::new(FileConfigLoader))
    }
}

/// Go `config.MergeGlobalProviders`: user providers fill names the agent
/// config does not define. (Go also drops invalid entries via
/// `ValidateProviderConfig`, which lives in the unported loader.)
pub(crate) fn merge_global_providers(
    providers: &mut BTreeMap<String, ProviderConfig>,
    global: &BTreeMap<String, ProviderConfig>,
) {
    for (name, cfg) in global {
        providers.entry(name.clone()).or_insert_with(|| cfg.clone());
    }
}

/// Bridges the platform environment to `ruagent-model`'s mirror trait.
pub(crate) struct ModelEnv(pub(crate) Arc<dyn EnvProvider>);

#[async_trait]
impl model_env::Provider for ModelEnv {
    async fn get(&self, name: &str) -> Option<String> {
        self.0.get(&Context::background(), name).await
    }
}
