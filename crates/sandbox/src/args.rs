//! Port of `pkg/sandbox/args.go`: the extra read-only workspace for agent
//! files outside the main workspace, and the guest-side agent reference.

use std::path::{Path, PathBuf};

use ruagent_configload::config::Source;
use ruagent_core::Context;
use ruagent_support::{atomicfile, paths};

use crate::error::{Error, Result};
use crate::paths::{canonical_file_path, canonical_path, is_contained};
use crate::source::SourceResolver;

/// Go `ExtraWorkspace`: the directory to mount read-only when the agent file
/// lives outside `wd`. Resolution goes through the resolver so aliases,
/// built-ins, OCI and URL refs behave as at runtime; only sources with an
/// on-disk parent directory produce a mount. "" when no mount is needed.
pub fn extra_workspace(resolver: &dyn SourceResolver, wd: &str, agent_ref: &str) -> String {
    if agent_ref.is_empty() {
        return String::new();
    }
    match resolver.resolve(agent_ref, None) {
        Ok(source) => extra_workspace_for_source(wd, source.as_ref()),
        Err(_) => String::new(),
    }
}

/// Go `ExtraWorkspaceForSource`: uses the frozen selection rather than
/// reloading aliases.
pub fn extra_workspace_for_source(wd: &str, source: &dyn Source) -> String {
    let parent = source.parent_dir();
    if parent.is_empty() {
        return String::new();
    }
    let (Ok(abs_parent), Ok(abs_wd)) = (canonical_path(&parent), canonical_path(wd)) else {
        return String::new();
    };
    if is_contained(&abs_wd, &abs_parent) {
        return String::new();
    }
    abs_parent.to_string_lossy().into_owned()
}

/// Go `GuestAgentRef`: pins built-ins to a staged file so the guest cannot
/// resolve their names through a different alias in the mounted user
/// configuration. Returns `(ref, extra mount dir)`.
pub async fn guest_agent_ref(
    ctx: &Context,
    resolver: &dyn SourceResolver,
    source: &dyn Source,
) -> Result<(String, String)> {
    if !source.parent_dir().is_empty() {
        let r = canonical_file_path(source.name())?;
        return Ok((r.to_string_lossy().into_owned(), String::new()));
    }
    let name = source.name();
    if !resolver.builtin_agent_names().contains(&name) {
        return Ok((name, String::new()));
    }
    let data = source.read(ctx).await?;
    let dir: PathBuf = paths::get_cache_dir().join("sandbox-agents").join(&name);
    create_private_dir_all(&dir).map_err(|e| Error::from(e).wrap("staging builtin agent"))?;
    let dir = canonical_path(&dir)?;
    let r = dir.join("agent.yaml");
    atomicfile::write(&r, &data[..], 0o600).map_err(|e| Error::from(e).wrap("staging builtin agent"))?;
    Ok((
        r.to_string_lossy().into_owned(),
        dir.to_string_lossy().into_owned(),
    ))
}

#[cfg(unix)]
fn create_private_dir_all(dir: &Path) -> std::io::Result<()> {
    use std::os::unix::fs::DirBuilderExt;
    std::fs::DirBuilder::new().recursive(true).mode(0o700).create(dir)
}

#[cfg(not(unix))]
fn create_private_dir_all(dir: &Path) -> std::io::Result<()> {
    std::fs::create_dir_all(dir)
}
