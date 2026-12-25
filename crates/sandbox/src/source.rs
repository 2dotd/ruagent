//! Seams for Go packages the sandbox imports that have no Rust port yet:
//! `pkg/config/sources` (agent reference resolution) and the env-var
//! gathering helpers of `pkg/config` (`GatherEnvVarsForModels`,
//! `RequiredEvaluatorEnvVars`, `GatherEnvVarsForTools`).
//!
//! The `Source` contract, file/bytes/URL sources and `config.Load` come from
//! `ruagent-configload`. [`DefaultResolver`] follows `sources.Resolve`
//! (alias → built-in → URL → local file → OCI); OCI artifacts cannot be read
//! until `config/ocisource` is ported, but they still resolve so that callers
//! that only need `parent_dir()` (no host mount) behave like Go.

use std::collections::BTreeMap;
use std::path::Path;
use std::sync::Arc;

use async_trait::async_trait;
use ruagent_configload::config::{
    is_oci_reference, is_url_reference, new_bytes_source, new_file_source, new_url_source,
    DynSource, Source,
};
use ruagent_core::Context;
use ruagent_platform::environment::{DynProvider, Provider};

use crate::error::{Error, Result};
use crate::paths::absolute;

/// Go `sources.Resolve` / `sources.BuiltinAgentNames`.
pub trait SourceResolver: Send + Sync {
    fn resolve(&self, agent_ref: &str, env: Option<DynProvider>) -> Result<DynSource>;
    /// Sorted names of the built-in agents.
    fn builtin_agent_names(&self) -> Vec<String>;
}

/// Port of the resolution order in `pkg/config/sources/sources.go`.
/// Built-in agent YAMLs are registered by the caller (they are embedded by
/// `config/sources`, which is not ported yet).
#[derive(Clone, Default)]
pub struct DefaultResolver {
    builtins: BTreeMap<String, Vec<u8>>,
    aliases: Option<Arc<dyn AliasLookup>>,
}

/// Go `userconfig.Load()` + `Config.GetAlias`: the alias target path.
/// `pkg/userconfig` is not exported by `ruagent-platform` yet, so callers
/// inject the lookup; without one no aliases resolve.
pub trait AliasLookup: Send + Sync {
    /// The alias's `path`, `Ok(None)` when not an alias; `Err` when the user
    /// config cannot be loaded.
    fn alias_path(&self, name: &str) -> std::result::Result<Option<String>, String>;
}

impl DefaultResolver {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn with_aliases(mut self, aliases: Arc<dyn AliasLookup>) -> Self {
        self.aliases = Some(aliases);
        self
    }

    pub fn with_builtin(mut self, name: impl Into<String>, yaml: impl Into<Vec<u8>>) -> Self {
        self.builtins.insert(name.into(), yaml.into());
        self
    }

    /// Go `sources.ResolveWithConfig`: resolves against an already validated
    /// alias configuration without reloading user configuration.
    pub fn resolve_with_config(
        &self,
        agent_ref: &str,
        cfg: &dyn AliasLookup,
        env: Option<DynProvider>,
    ) -> Result<(DynSource, Option<String>)> {
        let agent_ref = if agent_ref.is_empty() {
            "default"
        } else {
            agent_ref
        };
        let alias = cfg.alias_path(agent_ref)?;
        let target = alias.as_deref().unwrap_or(agent_ref);
        let resolved = self.resolve_path(target)?;
        Ok((self.resolve_one(&resolved, env), alias))
    }

    fn resolve_path(&self, agent_ref: &str) -> Result<String> {
        if self.builtins.contains_key(agent_ref)
            || is_oci_reference(agent_ref)
            || is_url_reference(agent_ref)
        {
            return Ok(agent_ref.to_string());
        }
        Ok(absolute(agent_ref)?.to_string_lossy().into_owned())
    }

    fn resolve_one(&self, resolved: &str, env: Option<DynProvider>) -> DynSource {
        if let Some(data) = self.builtins.get(resolved) {
            return new_bytes_source(resolved, data.clone());
        }
        if is_url_reference(resolved) {
            return new_url_source(resolved, env);
        }
        if is_local_file(resolved) {
            return new_file_source(resolved);
        }
        Arc::new(OciRefSource(resolved.to_string()))
    }
}

impl SourceResolver for DefaultResolver {
    fn resolve(&self, agent_ref: &str, env: Option<DynProvider>) -> Result<DynSource> {
        let mut agent_ref = if agent_ref.is_empty() {
            "default".to_string()
        } else {
            agent_ref.to_string()
        };
        if let Some(aliases) = &self.aliases {
            match aliases.alias_path(&agent_ref) {
                Ok(Some(path)) => {
                    tracing::debug!(alias = %agent_ref, path = %path, "Resolved alias");
                    agent_ref = path;
                }
                Ok(None) => {}
                Err(e) => tracing::warn!(error = %e, "Failed to load user config; aliases are unavailable"),
            }
        }
        let resolved = match self.resolve_path(&agent_ref) {
            Ok(r) => r,
            Err(_) if is_oci_reference(&agent_ref) => {
                return Ok(Arc::new(OciRefSource(agent_ref)));
            }
            Err(e) => return Err(e),
        };
        Ok(self.resolve_one(&resolved, env))
    }

    fn builtin_agent_names(&self) -> Vec<String> {
        self.builtins.keys().cloned().collect()
    }
}

/// Go `isLocalFile`.
fn is_local_file(input: &str) -> bool {
    let ext = Path::new(input)
        .extension()
        .map(|e| e.to_string_lossy().to_ascii_lowercase())
        .unwrap_or_default();
    if matches!(ext.as_str(), "yaml" | "yml" | "hcl") || input.starts_with("/dev/fd/") {
        return true;
    }
    std::fs::metadata(input).is_ok_and(|m| !m.is_dir())
}

/// An OCI reference; reading needs `config/ocisource`, which is not ported.
#[derive(Debug, Clone)]
struct OciRefSource(String);

#[async_trait]
impl Source for OciRefSource {
    fn name(&self) -> String {
        self.0.clone()
    }

    fn parent_dir(&self) -> String {
        String::new()
    }

    async fn read(&self, _: &Context) -> ruagent_configload::Result<Vec<u8>> {
        Err(ruagent_configload::Error::msg(format!(
            "reading OCI agent {}: OCI sources are not supported yet",
            self.0
        )))
    }
}

/// Go `gatherSourceEnvVars`: the env var names an agent (models, evaluators,
/// tools) requires, after merging runtime defaults. Implemented by the layer
/// that owns `config.RuntimeConfig`.
#[async_trait]
pub trait EnvVarGatherer: Send + Sync {
    async fn gather(
        &self,
        ctx: &Context,
        source: &dyn Source,
        env: &dyn Provider,
        flavors: &[String],
    ) -> Result<Vec<String>>;
}

impl From<String> for Error {
    fn from(s: String) -> Self {
        Error::msg(s)
    }
}
