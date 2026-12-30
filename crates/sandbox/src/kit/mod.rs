//! Port of `pkg/sandbox/kit`: stages a docker-agent kit on the host before
//! launching a sandbox.
//!
//! A kit bundles every host resource the agent needs at runtime:
//!
//! ```text
//! <kit>/skills/<skill-name>/   # local skills, recursively
//! <kit>/prompt_files/<name>    # collected add_prompt_files inputs
//! <kit>/manifest.json          # debug + cache key
//! ```
//!
//! Text files are redacted with portcullis, and the kit is mounted
//! read-only in the sandbox; the in-sandbox resolvers find it through
//! `DOCKER_AGENT_KIT_DIR` because the host `$HOME` does not exist there.

mod copy;
pub mod seams;
mod summary;

use std::collections::{BTreeMap, HashSet};
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use chrono::{DateTime, Utc};
use ruagent_config::latest;
use ruagent_configload::config::{load, DynSource, LoadOptions};
use ruagent_core::Context;
use ruagent_platform::environment::DynProvider;
use ruagent_platform_ext::promptfiles::{self, KIT_SUBDIR};
use ruagent_support::{atomicfile, paths};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::error::{Error, Result};
use crate::paths::{absolute, eval_symlinks, is_local, is_within};
use crate::source::{DefaultResolver, SourceResolver};
use copy::{copy_file, copy_tree, is_under, open_dir, sanitise};
pub use seams::{HostLocalSkills, LocalSkills, NoLocalSkills, RegistryToolHosts, Skill, ToolHostResolver, KIT_SKILLS_SUBDIR};

/// The on-disk name of the kit's table of contents.
const MANIFEST_FILE: &str = "manifest.json";

/// Go `Options`: describes a kit build.
#[derive(Clone, Default)]
pub struct Options {
    /// User-facing agent reference (YAML path, OCI ref, URL, built-in name);
    /// keys the cache and selects the config to load.
    pub agent_ref: String,
    /// Freezes an already resolved agent selection when set.
    pub source: Option<DynSource>,
    /// Forwarded to the resolver (URL sources may need GITHUB_TOKEN).
    pub env_provider: Option<DynProvider>,
    /// Host working directory; prompt-file lookups walk up from it.
    pub host_cwd: PathBuf,
    /// Overrides the host `$HOME` for prompt-file lookups.
    pub host_home: PathBuf,
    /// Host path mounted live as the agent's working directory. Paths under
    /// it are left to the live mount, even when symlinks point outside.
    pub workspace: PathBuf,
    /// Parent of the staged kit; empty means `<cache dir>/sandbox-kits`.
    pub cache_dir: PathBuf,
    /// Config flavor patches enabled when loading the agent config.
    pub flavors: Vec<String>,
    /// Go `sources.Resolve`; defaults to [`DefaultResolver`].
    pub resolver: Option<Arc<dyn SourceResolver>>,
    /// Go `skills.Load(ctx, ["local"])`; defaults to [`NoLocalSkills`].
    pub skills: Option<Arc<dyn LocalSkills>>,
    /// Go `toolinstall.ResolveHosts`; defaults to [`RegistryToolHosts`].
    pub tool_hosts: Option<Arc<dyn ToolHostResolver>>,
}

/// Go `Result`: what [`build`] returns.
#[derive(Debug, Clone, Default)]
pub struct BuildResult {
    /// Absolute host path of the staged kit. Mount it read-only and forward
    /// `-e DOCKER_AGENT_KIT_DIR=<host_dir>`.
    pub host_dir: PathBuf,
    /// What was staged, with host source paths (caller-side only; the
    /// on-disk copy omits them).
    pub manifest: Manifest,
    /// Whether some MCP/LSP toolset may be auto-installed in the sandbox.
    pub needs_tool_install: bool,
    /// Sorted, deduplicated hosts the in-sandbox auto-installer must reach.
    pub tool_install_hosts: Vec<String>,
    /// Per-toolset lookup failures; when non-empty the hosts include the
    /// fallback union so the run can proceed (fail-open).
    pub tool_install_hosts_resolution_err: Vec<ToolHostError>,
}

/// Go `Manifest`: the kit's table of contents. JSON field names and order
/// match Go.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Manifest {
    pub agent_ref: String,
    #[serde(with = "go_time")]
    pub built_at: DateTime<Utc>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub skills: Vec<Entry>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub prompt_files: Vec<Entry>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub redactions: Vec<Redaction>,
}

/// Go `Entry`: one staged file or directory.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Entry {
    /// Original host path; never written to disk.
    #[serde(skip)]
    pub source: PathBuf,
    /// Kit-relative path; empty when left to the live workspace mount.
    #[serde(default, skip_serializing_if = "is_empty_path")]
    pub target: PathBuf,
}

impl Entry {
    /// Go `IsStaged`.
    pub fn is_staged(&self) -> bool {
        !self.target.as_os_str().is_empty()
    }
}

fn is_empty_path(p: &Path) -> bool {
    p.as_os_str().is_empty()
}

/// Go `Redaction`: portcullis scrubbed at least one secret from the copy.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Redaction {
    #[serde(skip)]
    pub source: PathBuf,
    pub target: PathBuf,
}

/// Go `time.Time` JSON (RFC 3339 with trailing-zero-trimmed nanoseconds).
mod go_time {
    use chrono::{DateTime, SecondsFormat, Utc};
    use serde::{Deserialize, Deserializer, Serializer};

    pub fn serialize<S: Serializer>(t: &DateTime<Utc>, s: S) -> Result<S::Ok, S::Error> {
        let mut out = t.to_rfc3339_opts(SecondsFormat::Nanos, true);
        // "…05.120000000Z" -> "…05.12Z", "…05.000000000Z" -> "…05Z".
        if let Some(dot) = out.find('.') {
            let frac = out[dot + 1..out.len() - 1].trim_end_matches('0').to_string();
            out.truncate(dot);
            if !frac.is_empty() {
                out.push('.');
                out.push_str(&frac);
            }
            out.push('Z');
        }
        s.serialize_str(&out)
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<DateTime<Utc>, D::Error> {
        let s = String::deserialize(d)?;
        DateTime::parse_from_rfc3339(&s)
            .map(|t| t.with_timezone(&Utc))
            .map_err(serde::de::Error::custom)
    }
}

/// Go `ToolHostError`: a toolset whose package could not be resolved.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ToolHostError {
    pub command: String,
    pub version: String,
    pub err: String,
}

impl std::fmt::Display for ToolHostError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        if self.version.is_empty() {
            write!(f, "resolving install hosts for {:?}: {}", self.command, self.err)
        } else {
            write!(
                f,
                "resolving install hosts for {:?}@{:?}: {}",
                self.command, self.version, self.err
            )
        }
    }
}

impl std::error::Error for ToolHostError {}

/// Go `Build`: stages the kit in a temp sibling and atomically publishes it
/// to the per-agent directory, so concurrent builds never see a half
/// populated kit (the last to finish wins). The path is deterministic per
/// agent ref so the sandbox VM can be reused.
pub async fn build(ctx: &Context, opts: &Options) -> Result<BuildResult> {
    let host_home = if opts.host_home.as_os_str().is_empty() {
        paths::get_home_dir()
    } else {
        opts.host_home.clone()
    };
    let cache_parent = if opts.cache_dir.as_os_str().is_empty() {
        paths::get_cache_dir().join("sandbox-kits")
    } else {
        opts.cache_dir.clone()
    };
    fs::create_dir_all(&cache_parent).map_err(|e| Error::from(e).wrap("preparing kit cache"))?;
    let final_dir = cache_parent.join(hash_key(&opts.agent_ref));

    // A crashed run or a concurrent build must never leave a half-populated
    // final dir behind for a later sandbox to mount.
    let staging = tempfile::Builder::new()
        .prefix(".tmp-")
        .tempdir_in(&cache_parent)
        .map_err(|e| Error::from(e).wrap("preparing kit staging dir"))?;
    let staging_dir = staging.path().to_path_buf();

    let mut manifest = Manifest {
        agent_ref: opts.agent_ref.clone(),
        built_at: Utc::now(),
        ..Default::default()
    };

    // Non-fatal: an empty kit still lets the sandbox boot.
    let cfg = match load_config(ctx, opts).await {
        Ok(cfg) => cfg,
        Err(e) => {
            tracing::debug!(err = %e, "kit: agent config unavailable; shipping an empty kit");
            latest::Config::default()
        }
    };

    let skills: Arc<dyn LocalSkills> = opts.skills.clone().unwrap_or_else(|| Arc::new(NoLocalSkills));
    let (entries, redactions) = stage_skills(ctx, &staging_dir, &cfg, skills.as_ref())?;
    manifest.skills = entries;
    manifest.redactions.extend(redactions);

    let (entries, redactions) =
        stage_prompt_files(&staging_dir, &cfg, &opts.host_cwd, &host_home, &opts.workspace)?;
    manifest.prompt_files = entries;
    manifest.redactions.extend(redactions);

    write_manifest(&staging_dir, &manifest)?;
    promote(&staging_dir, &final_dir).map_err(|e| e.wrap("publishing kit"))?;
    // After a successful rename the staging path is gone; when another build
    // won the slot, dropping the guard removes our leftover tree.
    drop(staging);

    tracing::debug!(dir = %final_dir.display(), skills = manifest.skills.len(), prompt_files = manifest.prompt_files.len(), redactions = manifest.redactions.len(), "kit: built");

    let tool_hosts: Arc<dyn ToolHostResolver> =
        opts.tool_hosts.clone().unwrap_or_else(|| Arc::new(RegistryToolHosts));
    let (hosts, host_errs) = resolve_tool_install_hosts(ctx, Some(&cfg), tool_hosts.as_ref()).await;
    Ok(BuildResult {
        host_dir: final_dir,
        manifest,
        needs_tool_install: !hosts.is_empty(),
        tool_install_hosts: hosts,
        tool_install_hosts_resolution_err: host_errs,
    })
}

/// Go `hashKey`: a short, filesystem-safe name for the agent ref. File refs
/// are canonicalised so "./agent.yaml" and its absolute path share a kit;
/// the type tag keeps e.g. "" and "default" apart.
pub(crate) fn hash_key(r: &str) -> String {
    let (tag, key) = classify_ref(r);
    let sum = Sha256::digest(format!("{tag}\x00{key}").as_bytes());
    hex::encode(&sum[..8])
}

fn classify_ref(r: &str) -> (&'static str, String) {
    if r.is_empty() {
        return ("empty", String::new());
    }
    if let Ok(resolved) = absolute(r).and_then(eval_symlinks) {
        if fs::metadata(&resolved).is_ok_and(|m| !m.is_dir()) {
            return ("file", resolved.to_string_lossy().into_owned());
        }
    }
    ("ref", r.to_string())
}

/// Go `promote`: moves the staging dir into place. An existing final dir is
/// retired to a unique sibling first; a bounded retry absorbs a concurrent
/// build retiring the slot mid-publish and Windows' access-denied rename
/// race while another build holds the directory open.
pub(crate) fn promote(staging: &Path, final_dir: &Path) -> Result<()> {
    const MAX_ATTEMPTS: usize = 100;
    let mut retired_dirs = Vec::new();
    let staging_base = staging
        .file_name()
        .map(|b| b.to_string_lossy().into_owned())
        .unwrap_or_default();
    let result = (|| {
        let mut last_err: Option<io::Error> = None;
        for attempt in 0..MAX_ATTEMPTS {
            if final_dir.exists() {
                let mut retired = final_dir.as_os_str().to_owned();
                retired.push(format!(".old-{staging_base}-{attempt}"));
                let retired = PathBuf::from(retired);
                match fs::rename(final_dir, &retired) {
                    Ok(()) => retired_dirs.push(retired),
                    Err(e) if e.kind() == io::ErrorKind::NotFound => {}
                    Err(e) if is_retryable_rename_err(&e) => {
                        last_err = Some(e);
                        std::thread::yield_now();
                        continue;
                    }
                    Err(e) => return Err(Error::from(e).wrap("retiring previous kit")),
                }
            }
            match fs::rename(staging, final_dir) {
                Ok(()) => return Ok(()),
                Err(e) => last_err = Some(e),
            }
            // Another build won the slot: accept its complete kit.
            if final_dir.exists() {
                return Ok(());
            }
        }
        Err(Error::msg(format!(
            "renaming kit: {}",
            last_err.map(|e| e.to_string()).unwrap_or_default()
        )))
    })();
    for d in retired_dirs {
        let _ = fs::remove_dir_all(d);
    }
    result
}

/// Windows refuses to rename a directory another handle holds open.
fn is_retryable_rename_err(e: &io::Error) -> bool {
    cfg!(windows) && e.raw_os_error() == Some(5)
}

async fn load_config(ctx: &Context, opts: &Options) -> Result<latest::Config> {
    let lo = LoadOptions::new().with_flavors(opts.flavors.iter().cloned());
    let source = match &opts.source {
        Some(s) => s.clone(),
        None => {
            let resolver: Arc<dyn SourceResolver> =
                opts.resolver.clone().unwrap_or_else(|| Arc::new(DefaultResolver::new()));
            resolver.resolve(&opts.agent_ref, opts.env_provider.clone())?
        }
    };
    Ok(load(ctx, source.as_ref(), lo).await?)
}

/// Go `stageSkills`: copies the local skills the config enables into
/// `<kit>/skills/<name>/`, redacting text files.
fn stage_skills(
    ctx: &Context,
    kit_dir: &Path,
    cfg: &latest::Config,
    skills: &dyn LocalSkills,
) -> Result<(Vec<Entry>, Vec<Redaction>)> {
    let target = kit_dir.join(KIT_SKILLS_SUBDIR);
    fs::create_dir_all(&target).map_err(|e| Error::from(e).wrap("creating kit skills dir"))?;
    let Some(include) = local_skill_filter(Some(cfg)) else {
        return Ok(Default::default());
    };
    let (mut entries, mut redactions) = (Vec::new(), Vec::new());
    for skill in skills.load_local(ctx) {
        if skill.base_dir.as_os_str().is_empty() {
            continue;
        }
        if include.as_ref().is_some_and(|inc| !inc.contains(&skill.name)) {
            continue;
        }
        let rel = Path::new(KIT_SKILLS_SUBDIR).join(sanitise(&skill.name));
        let reds = copy_tree(kit_dir, &skill.base_dir, &kit_dir.join(&rel))
            .map_err(|e| e.wrap(format!("staging skill {:?}", skill.name)))?;
        entries.push(Entry {
            source: skill.base_dir.clone(),
            target: rel,
        });
        redactions.extend(reds);
    }
    Ok((entries, redactions))
}

/// Go `localSkillFilter`: `None` when no agent enables local skills,
/// `Some(None)` when one does without an `include` filter (stage all), and
/// `Some(Some(set))` with the union of every agent's filter otherwise.
pub(crate) fn local_skill_filter(cfg: Option<&latest::Config>) -> Option<Option<HashSet<String>>> {
    let cfg = cfg?;
    let mut include = HashSet::new();
    let mut any_local = false;
    for agent in &cfg.agents.0 {
        if !agent.skills.has_local() {
            continue;
        }
        any_local = true;
        if agent.skills.include.is_empty() {
            return Some(None);
        }
        include.extend(agent.skills.include.iter().cloned());
    }
    any_local.then_some(Some(include))
}

/// Go `stagePromptFiles`: records the discovered add_prompt_files entries
/// and stages files outside the workspace (those inside it are recorded
/// with an empty target and reach the sandbox through the live mount; a
/// symlink's host target is never imported through them). When a name
/// matches both in the workspace and in `$HOME`, both are recorded, like
/// the runtime `promptfiles.Paths`.
pub(crate) fn stage_prompt_files(
    kit_dir: &Path,
    cfg: &latest::Config,
    host_cwd: &Path,
    host_home: &Path,
    workspace: &Path,
) -> Result<(Vec<Entry>, Vec<Redaction>)> {
    let root = open_dir(kit_dir).map_err(|e| Error::from(e).wrap("opening kit directory"))?;
    root.create_dir_all(KIT_SUBDIR)
        .map_err(|e| Error::from(e).wrap("creating kit prompt-files dir"))?;

    let (mut entries, mut redactions) = (Vec::new(), Vec::new());
    let mut seen = HashSet::new();
    let mut staged = HashSet::new();
    for agent in &cfg.agents.0 {
        for name in &agent.add_prompt_files {
            if !is_local(Path::new(name)) {
                return Err(Error::msg(format!(
                    "prompt file {name:?} must be a local relative path for kit staging"
                )));
            }
            if !seen.insert(name.clone()) {
                continue;
            }
            let found = promptfiles::paths(
                &host_cwd.to_string_lossy(),
                &host_home.to_string_lossy(),
                "",
                name,
            );
            for src in found.into_iter().map(PathBuf::from) {
                if is_within(&src, workspace) || is_under(&src, workspace) {
                    entries.push(Entry {
                        source: src,
                        target: PathBuf::new(),
                    });
                    continue;
                }
                let rel = Path::new(KIT_SUBDIR).join(name);
                // Keep the first (closest) of two non-workspace matches.
                if !staged.insert(rel.clone()) {
                    continue;
                }
                let red = copy_file(kit_dir, &src, &kit_dir.join(&rel)).map_err(|e| {
                    e.wrap(format!("staging prompt file {:?}", src.display().to_string()))
                })?;
                entries.push(Entry { source: src, target: rel });
                redactions.extend(red);
            }
        }
    }
    Ok((entries, redactions))
}

/// Go `writeManifest`: pretty JSON without host source paths, so the
/// sandbox-visible copy cannot map the host filesystem.
fn write_manifest(dir: &Path, m: &Manifest) -> Result<()> {
    let data = serde_json::to_vec_pretty(m).map_err(|e| Error::msg(e.to_string()))?;
    atomicfile::write(dir.join(MANIFEST_FILE), &data[..], 0o600)?;
    Ok(())
}

/// Go `isAutoInstallable`: the toolset `toolinstall.EnsureCommand` touches.
fn is_auto_installable(ts: &latest::Toolset) -> bool {
    !ts.command.is_empty()
        && matches!(ts.r#type.as_str(), "mcp" | "lsp")
        && !matches!(ts.version.trim().to_lowercase().as_str(), "false" | "off")
}

/// Go `collectAutoInstallable`: top-level MCPs by key, then per-agent
/// toolsets in declaration order.
pub(crate) fn collect_auto_installable(cfg: &latest::Config) -> Vec<latest::Toolset> {
    let mcps: &BTreeMap<String, latest::MCPToolset> = &cfg.mcps;
    mcps.values()
        .map(|m| &m.0)
        .chain(cfg.agents.0.iter().flat_map(|a| a.toolsets.iter()))
        .filter(|ts| is_auto_installable(ts))
        .cloned()
        .collect()
}

/// Go `resolveToolInstallHosts`: merged hosts for every auto-installable
/// toolset; on any lookup error the fallback union is folded in.
pub(crate) async fn resolve_tool_install_hosts(
    ctx: &Context,
    cfg: Option<&latest::Config>,
    resolver: &dyn ToolHostResolver,
) -> (Vec<String>, Vec<ToolHostError>) {
    let Some(cfg) = cfg else {
        return Default::default();
    };
    let toolsets = collect_auto_installable(cfg);
    if toolsets.is_empty() {
        return Default::default();
    }
    let mut hosts: Vec<String> = Vec::new();
    let mut errs = Vec::new();
    for ts in toolsets {
        match resolver.resolve_hosts(ctx, &ts.command, &ts.version).await {
            Ok(h) => hosts.extend(h),
            Err(err) => errs.push(ToolHostError {
                command: ts.command.clone(),
                version: ts.version.clone(),
                err,
            }),
        }
    }
    if !errs.is_empty() {
        hosts.extend(resolver.fallback_hosts());
    }
    hosts.sort();
    hosts.dedup();
    (hosts, errs)
}

#[cfg(test)]
mod tests;
