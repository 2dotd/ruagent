//! Port of `pkg/config/sources`: resolves agent references (local files and
//! directories, built-in agents, user-config aliases, URLs, OCI references)
//! to [`Source`]s.
//!
//! Seams (see docs/port/configload.md):
//! - Aliases come from an [`AliasStore`]: per call via [`ResolveOptions`],
//!   process-wide via [`set_alias_store`], else [`UserConfigAliases`] (Go
//!   `userconfig.Load` on every lookup).
//! - `pkg/config/hcl` is not ported; `hcl.NewSource` wrapping is skipped, so
//!   `.hcl` agents are read as raw bytes.

use std::path::{Path, PathBuf};
use std::sync::{Arc, OnceLock, RwLock};

use ruagent_platform::environment::DynProvider;
use ruagent_platform::userconfig;
use ruagent_support::reference::oci_ref_to_filename;
use tracing::{debug, warn};

use super::hcl_source::new_hcl_source;
use super::ocisource::{self, VerificationKey};
use super::references::{file_name_without_ext, is_local_file, is_oci_reference, query_escape};
use super::source::{is_url_reference, new_bytes_source, new_file_source, new_url_source, DynSource, Sources};
use crate::error::{Error, Result};

const DEFAULT_AGENT: &[u8] = include_bytes!("sources/builtin-agents/default.yaml");
const MINIMAL_AGENT: &[u8] = include_bytes!("sources/builtin-agents/minimal.yaml");

/// Go `builtinAgents`.
fn builtin_agent(name: &str) -> Option<&'static [u8]> {
    match name {
        "default" => Some(DEFAULT_AGENT),
        "minimal" => Some(MINIMAL_AGENT),
        _ => None,
    }
}

/// Go `BuiltinAgentNames` (sorted).
pub fn builtin_agent_names() -> Vec<String> {
    vec!["default".into(), "minimal".into()]
}

/// The part of Go `*userconfig.Alias` resolution needs.
pub trait Alias: Send + Sync {
    fn path(&self) -> &str;
    fn has_options(&self) -> bool;
    /// Downcast to the concrete alias (e.g. [`userconfig::Alias`]) for its options.
    fn as_any(&self) -> &dyn std::any::Any;
}

impl Alias for userconfig::Alias {
    fn path(&self) -> &str {
        &self.path
    }
    fn has_options(&self) -> bool {
        userconfig::Alias::has_options(self)
    }
    fn as_any(&self) -> &dyn std::any::Any {
        self
    }
}

/// A loaded user config is an alias snapshot (Go `ResolveWithConfig`).
impl AliasStore for userconfig::Config {
    fn get_alias(&self, name: &str) -> std::result::Result<Option<Arc<dyn Alias>>, String> {
        Ok(userconfig::Config::get_alias(self, name).map(|a| Arc::new(a.clone()) as Arc<dyn Alias>))
    }
}

/// Default store: reloads `<config dir>/config.yaml` on every lookup, like Go.
#[derive(Debug, Default, Clone, Copy)]
pub struct UserConfigAliases;

impl AliasStore for UserConfigAliases {
    fn get_alias(&self, name: &str) -> std::result::Result<Option<Arc<dyn Alias>>, String> {
        AliasStore::get_alias(&userconfig::load()?, name)
    }
}

/// Go `userconfig.Load()` + `Config.GetAlias`. `Err` means the user config
/// could not be loaded (aliases unavailable, logged as a warning).
pub trait AliasStore: Send + Sync {
    fn get_alias(&self, name: &str) -> std::result::Result<Option<Arc<dyn Alias>>, String>;
}

fn global_aliases() -> &'static RwLock<Option<Arc<dyn AliasStore>>> {
    static S: OnceLock<RwLock<Option<Arc<dyn AliasStore>>>> = OnceLock::new();
    S.get_or_init(|| RwLock::new(None))
}

/// Installs the process-wide alias store (normally backed by userconfig).
pub fn set_alias_store(store: Option<Arc<dyn AliasStore>>) {
    *global_aliases().write().unwrap() = store;
}

/// Per-call options: alias store override and Go `ocisource.Option`s, which
/// apply to OCI references only.
#[derive(Clone, Default)]
pub struct ResolveOptions {
    pub aliases: Option<Arc<dyn AliasStore>>,
    pub verification_key: Option<Arc<dyn VerificationKey>>,
}

impl ResolveOptions {
    fn alias_store(&self) -> Option<Arc<dyn AliasStore>> {
        self.aliases
            .clone()
            .or_else(|| global_aliases().read().unwrap().clone())
            .or_else(|| Some(Arc::new(UserConfigAliases)))
    }
}

fn or_default(name: &str) -> &str {
    if name.is_empty() {
        "default"
    } else {
        name
    }
}

/// Go `ResolveAlias`: the alias for `agent_filename` when it has options.
pub fn resolve_alias(agent_filename: &str, opts: &ResolveOptions) -> Option<Arc<dyn Alias>> {
    let store = opts.alias_store()?;
    match store.get_alias(or_default(agent_filename)) {
        Ok(Some(a)) if a.has_options() => Some(a),
        Ok(_) => None,
        Err(e) => {
            warn!(error = %e, "Failed to load user config; aliases are unavailable");
            None
        }
    }
}

/// Go `ResolveSources`: a file, directory (every YAML/HCL file in it), URL,
/// built-in or OCI reference. `env` supplies GITHUB_TOKEN for GitHub URLs.
pub fn resolve_sources(agents_path: &str, env: Option<DynProvider>, opts: &ResolveOptions) -> Result<Sources> {
    let resolved = match resolve_ref(agents_path, opts) {
        Ok(p) => p,
        // Only non-OCI, non-URL, non-builtin refs fail; try OCI last.
        Err(e) if is_oci_reference(agents_path) => {
            let _ = e;
            return Ok(single(oci_ref_to_filename(agents_path), oci_source(agents_path, opts)));
        }
        Err(e) => return Err(e),
    };
    if Path::new(&resolved).is_dir() {
        return resolve_directory(&resolved, env);
    }
    let (key, source) = resolve_one(&resolved, env, opts);
    Ok(single(key, source))
}

/// Go `Resolve`: like [`resolve_sources`] for a single reference.
pub fn resolve(agent_filename: &str, env: Option<DynProvider>, opts: &ResolveOptions) -> Result<DynSource> {
    match resolve_ref(agent_filename, opts) {
        Ok(p) => Ok(resolve_one(&p, env, opts).1),
        Err(_) if is_oci_reference(agent_filename) => Ok(oci_source(agent_filename, opts)),
        Err(e) => Err(e),
    }
}

/// Go `ResolveWithConfig`: resolves against an already validated alias
/// snapshot, without reloading user config or falling back.
pub fn resolve_with_config(
    r: &str,
    aliases: &dyn AliasStore,
    env: Option<DynProvider>,
) -> Result<(DynSource, Option<Arc<dyn Alias>>)> {
    let mut r = or_default(r).to_string();
    let alias = aliases.get_alias(&r).ok().flatten();
    if let Some(a) = &alias {
        r = a.path().to_string();
    }
    let resolved = resolve_path(&r)?;
    let (_, source) = resolve_one(&resolved, env, &ResolveOptions::default());
    Ok((source, alias))
}

/// Go `resolveOne`: the single place mapping a resolved path to a source.
fn resolve_one(resolved: &str, env: Option<DynProvider>, opts: &ResolveOptions) -> (String, DynSource) {
    if let Some(data) = builtin_agent(resolved) {
        return (resolved.to_string(), new_bytes_source(resolved, data));
    }
    if is_url_reference(resolved) {
        // Query-escaped so the URL is safe as a map key.
        return (
            query_escape(resolved),
            new_hcl_source(new_url_source(resolved, env)),
        );
    }
    if is_local_file(resolved) {
        return (
            file_name_without_ext(resolved),
            new_hcl_source(new_file_source(resolved)),
        );
    }
    (oci_ref_to_filename(resolved), oci_source(resolved, opts))
}

/// Go `ociSource`: artifacts may carry HCL as well as YAML.
fn oci_source(r: &str, opts: &ResolveOptions) -> DynSource {
    let mut s = ocisource::new(r);
    if let Some(k) = &opts.verification_key {
        s = s.with_verification_key(k.clone());
    }
    new_hcl_source(Arc::new(s))
}

/// Go `resolveDirectory`: every `.yaml`/`.yml`/`.hcl` file, keyed by stem.
fn resolve_directory(dir: &str, env: Option<DynProvider>) -> Result<Sources> {
    let entries = std::fs::read_dir(dir)
        .map_err(|e| Error::msg(format!("reading agents directory {dir}: {e}")))?;
    let mut paths: Vec<PathBuf> = Vec::new();
    for entry in entries {
        let entry = entry.map_err(|e| Error::msg(format!("reading agents directory {dir}: {e}")))?;
        if entry.file_type().is_ok_and(|t| t.is_dir()) {
            continue;
        }
        let p = entry.path();
        let ext = p
            .extension()
            .map(|e| e.to_string_lossy().to_lowercase())
            .unwrap_or_default();
        if matches!(ext.as_str(), "yaml" | "yml" | "hcl") {
            paths.push(p);
        }
    }
    paths.sort();
    let mut sources = Sources::new();
    for p in paths {
        let path = p.to_string_lossy().into_owned();
        let source = resolve(&path, env.clone(), &ResolveOptions::default())?;
        sources.insert(file_name_without_ext(&path), source);
    }
    Ok(sources)
}

fn single(key: String, source: DynSource) -> Sources {
    Sources::from([(key, source)])
}

/// Go `resolve`: alias lookup, then [`resolve_path`].
fn resolve_ref(agent_filename: &str, opts: &ResolveOptions) -> Result<String> {
    let mut name = or_default(agent_filename).to_string();
    if let Some(store) = opts.alias_store() {
        match store.get_alias(&name) {
            Ok(Some(a)) => {
                debug!(alias = %name, path = %a.path(), "Resolved alias");
                name = a.path().to_string();
            }
            Ok(None) => {}
            Err(e) => warn!(error = %e, "Failed to load user config; aliases are unavailable"),
        }
    }
    resolve_path(&name)
}

/// Go `resolvePath`: built-ins, OCI refs and URLs pass through; everything
/// else becomes absolute.
fn resolve_path(name: &str) -> Result<String> {
    if builtin_agent(name).is_some() || is_oci_reference(name) || is_url_reference(name) {
        return Ok(name.to_string());
    }
    // Go filepath.Abs also cleans the path.
    std::path::absolute(name)
        .map(|p| ruagent_support::paths::clean(p).to_string_lossy().into_owned())
        .map_err(|e| Error::msg(e.to_string()))
}

#[cfg(test)]
#[path = "sources_tests.rs"]
mod tests;
