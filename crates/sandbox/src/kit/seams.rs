//! Seams for Go packages `pkg/sandbox/kit` imports that have no Rust port:
//! `pkg/skills` (local skill discovery) and `pkg/toolinstall` host
//! resolution (`hosts.go`).

use std::path::PathBuf;

use async_trait::async_trait;
use ruagent_core::Context;

/// Go `skills.KitSkillsSubdir`.
pub const KIT_SKILLS_SUBDIR: &str = "skills";

/// The subset of Go `skills.Skill` the kit uses.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Skill {
    pub name: String,
    /// The skill's directory on the host; empty for non-disk skills.
    pub base_dir: PathBuf,
}

/// Go `skills.Load(ctx, []string{"local"})`.
pub trait LocalSkills: Send + Sync {
    fn load_local(&self, ctx: &Context) -> Vec<Skill>;
}

/// Go `skills.Load(ctx, []string{"local"})` on the host: every local skill
/// visible from `cwd` (home skill dirs, `.claude/skills`, project
/// `.agents`/`.github` skills), later search paths winning.
#[derive(Debug, Clone, Default)]
pub struct HostLocalSkills {
    cwd: String,
}

impl HostLocalSkills {
    pub fn new(cwd: impl Into<String>) -> Self {
        Self { cwd: cwd.into() }
    }
}

impl LocalSkills for HostLocalSkills {
    fn load_local(&self, _: &Context) -> Vec<Skill> {
        let mut found = std::collections::BTreeMap::new();
        ruagent_tools::skills::local::load_local_skills_from_dir_into(&mut found, &self.cwd);
        found
            .into_values()
            .map(|s| Skill {
                name: s.name,
                base_dir: PathBuf::from(s.base_dir),
            })
            .collect()
    }
}

/// The default when no loader is injected: finds no local skills (the CLI
/// injects [`HostLocalSkills`]).
#[derive(Debug, Default)]
pub struct NoLocalSkills;

impl LocalSkills for NoLocalSkills {
    fn load_local(&self, _: &Context) -> Vec<Skill> {
        tracing::debug!("kit: local skill discovery is not available; staging no skills");
        Vec::new()
    }
}

/// Go `toolinstall.ResolveHosts` / `toolinstall.FallbackHosts`.
#[async_trait]
pub trait ToolHostResolver: Send + Sync {
    async fn resolve_hosts(
        &self,
        ctx: &Context,
        command: &str,
        version: &str,
    ) -> Result<Vec<String>, String>;
    fn fallback_hosts(&self) -> Vec<String>;
}

const LOOKUP_HOSTS: &[&str] = &["raw.githubusercontent.com", "api.github.com"];
const GO_INSTALL_HOSTS: &[&str] = &[
    "proxy.golang.org",
    "sum.golang.org",
    "go.dev",
    "dl.google.com",
    "storage.googleapis.com",
];
const GITHUB_RELEASE_HOSTS: &[&str] = &[
    "github.com",
    "objects.githubusercontent.com",
    "codeload.github.com",
];

fn merge_hosts(sets: &[&[&str]]) -> Vec<String> {
    let mut out: Vec<String> = sets
        .iter()
        .flat_map(|s| s.iter().map(|h| h.to_string()))
        .collect();
    out.sort();
    out.dedup();
    out
}

/// Port of `pkg/toolinstall/hosts.go` over the aqua registry client in
/// `ruagent-platform-ext` (`lookupPackage` included).
#[derive(Debug, Default)]
pub struct RegistryToolHosts;

#[async_trait]
impl ToolHostResolver for RegistryToolHosts {
    async fn resolve_hosts(
        &self,
        _: &Context,
        command: &str,
        version: &str,
    ) -> Result<Vec<String>, String> {
        use ruagent_platform_ext::toolinstall::registry::shared_registry;
        let registry = shared_registry();
        let pkg = if version.is_empty() {
            registry
                .lookup_by_command(command)
                .await
                .map_err(|e| format!("looking up command {command:?} in aqua registry: {e}"))?
        } else {
            let name = version.split_once('@').map_or(version, |(n, _)| n);
            let (owner, repo) = name
                .split_once('/')
                .filter(|(o, r)| !o.is_empty() && !r.is_empty() && !r.contains('/'))
                .ok_or_else(|| {
                    format!("parsing aqua reference: invalid aqua reference {version:?}: expected owner/repo[@version]")
                })?;
            registry
                .lookup_by_name(&format!("{owner}/{repo}"))
                .await
                .map_err(|e| format!("looking up aqua package {owner}/{repo}: {e}"))?
        };
        Ok(if pkg.is_go_package() {
            merge_hosts(&[LOOKUP_HOSTS, GO_INSTALL_HOSTS])
        } else {
            merge_hosts(&[LOOKUP_HOSTS, GITHUB_RELEASE_HOSTS])
        })
    }

    fn fallback_hosts(&self) -> Vec<String> {
        merge_hosts(&[LOOKUP_HOSTS, GO_INSTALL_HOSTS, GITHUB_RELEASE_HOSTS])
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fallback_hosts_is_sorted_union() {
        let h = RegistryToolHosts.fallback_hosts();
        assert_eq!(h.len(), 10);
        assert!(h.windows(2).all(|w| w[0] < w[1]));
        assert!(h.contains(&"proxy.golang.org".to_string()));
    }

    #[tokio::test]
    async fn resolve_hosts_rejects_bad_aqua_ref() {
        let err = RegistryToolHosts
            .resolve_hosts(&Context::background(), "gopls", "not-a-ref")
            .await
            .unwrap_err();
        assert!(err.starts_with("parsing aqua reference"), "{err}");
    }
}
