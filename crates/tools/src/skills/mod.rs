//! Port of docker-agent `pkg/skills`: skill discovery and loading.
//!
//! This file is the port of the Go package root file `pkg/skills/skills.go`
//! (`Skill`, `isHTTPSource`; the `Load*` family lands with the next slice).
//!
//! Go source map (each Rust file cites its Go counterpart at the top):
//!
//! | Rust | Go |
//! |---|---|
//! | `mod.rs` (this file) | `pkg/skills/skills.go` |
//! | [`frontmatter`] | `pkg/skills/frontmatter.go` |
//! | [`local`] | `pkg/skills/local.go` |
//! | [`expand`] | `pkg/skills/expand.go` |
//! | [`cache`] | `pkg/skills/cache.go` |
//! | [`remote`] | `pkg/skills/remote.go` |
//! | [`github`] | `pkg/skills/github.go` (parsing slice; download/archive/load pending) + `github_archive.go` |
//! | [`mcp`] | `pkg/skills/mcp.go` |
//! | [`http`] | Go's `skillsHTTPClient` package var (cache.go) + the no-redirect copy in github.go |
//!
//! Deviations from Go (see `docs/port/skills.md` for the full ledger):
//! - `Load*` will be `async` here (the Rust `environment::Provider::get` is
//!   async); `load_local_skills` stays sync for the sandbox seam.
//! - Cache/resolution timestamps are epoch seconds (f64) instead of
//!   `time.Time`; no Go test asserts the wire format.
//! - The `skillsHTTPClient` package var becomes an injectable `Http` so
//!   tests can point requests at a loopback wiremock server the way Go's
//!   `main_test.go` swaps the client.

pub mod cache;
pub mod expand;
pub mod mcp;
pub mod frontmatter;
pub mod github;
pub mod http;
pub mod local;
pub mod remote;

use std::collections::BTreeMap;

use ruagent_core::context::Context;
use ruagent_platform::environment::DynProvider;

use cache::DiskCache;
use github::parse_github_source;
use http::Http;
use local::load_local_skills_from_dir_into;
use remote::load_remote_skills;

/// Go `skills.Skill` (`pkg/skills/skills.go`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Skill {
    pub name: String,
    pub description: String,
    pub file_path: String,
    pub base_dir: String,
    pub files: Vec<String>,
    /// true for filesystem-loaded skills, false for remote
    pub local: bool,
    pub license: String,
    pub compatibility: String,
    /// Go `map[string]string`; BTreeMap keeps iteration deterministic.
    pub metadata: BTreeMap<String, String>,
    pub allowed_tools: Vec<String>,
    /// Toolsets lists names of reusable toolset definitions (from the
    /// top-level `toolsets` section) to expose to the skill while it runs as
    /// a fork sub-agent (context: fork), in addition to the parent agent's
    /// tools. Populated from inline config or the SKILL.md `toolsets`
    /// frontmatter. Ignored for non-fork skills.
    pub toolsets: Vec<String>,
    /// "fork" to run the skill as an isolated sub-agent.
    pub context: String,
    /// Model is an optional model override applied while the skill runs as a
    /// sub-agent (context: fork). It accepts either a named model from the
    /// agent config or an inline "provider/model" reference (e.g.
    /// "openai/gpt-4o-mini"). It is ignored for non-fork skills.
    pub model: String,
    /// InlineContent holds the skill body for skills defined directly in the
    /// agent config rather than loaded from a file or URL. When set, the
    /// skill has no FilePath/BaseDir and its content is served from memory.
    pub inline_content: String,
}

impl Skill {
    /// Go `Skill.IsInline`.
    pub fn is_inline(&self) -> bool {
        !self.inline_content.is_empty()
    }

    /// Go `Skill.IsFork`.
    pub fn is_fork(&self) -> bool {
        self.context == "fork"
    }

    /// Go `Skill.ExpandsCommands`: local files and the agent config are part
    /// of what the user chose to run; a remote body is data fetched from a
    /// third-party server at runtime and never earns that authority.
    pub fn expands_commands(&self) -> bool {
        self.local || self.is_inline()
    }
}

/// Go `skills.isHTTPSource` (`pkg/skills/skills.go`).
pub fn is_http_source(s: &str) -> bool {
    s.starts_with("http://") || s.starts_with("https://")
}

/// Go `skills.LoadWithWarningsFromDir` (`pkg/skills/skills.go:105`): discovers
/// project-local skills in `dir` rather than the process cwd.
///
/// Deviations from Go:
/// - `async`: remote skills are fetched over HTTP (the Go client is
///   synchronous).
/// - The GitHub download slice (`loadGitHubSkills`) is not ported yet, so a
///   recognized GitHub source yields a warning instead of skills; every other
///   failure mode matches Go's warning strings.
/// - `env` is accepted for signature parity but unused until the GitHub
///   download lands (`GITHUB_TOKEN` is its only consumer).
pub async fn load_with_warnings_from_dir(
    ctx: &Context,
    sources: &[String],
    _env: &DynProvider,
    dir: &str,
) -> (Vec<Skill>, Vec<String>) {
    let mut skill_map: BTreeMap<String, Skill> = BTreeMap::new();
    let mut warnings: Vec<String> = Vec::new();

    // Go keeps the cache (and the HTTP client) lazy: a purely-local load
    // never touches the network or the cache directory.
    let mut remote: Option<(Http, DiskCache)> = None;
    for source in sources {
        match source.as_str() {
            "local" => load_local_skills_from_dir_into(&mut skill_map, dir),
            _ if is_http_source(source) => {
                let (http, cache) = remote.get_or_insert_with(|| {
                    (Http::production(), DiskCache::new(ruagent_support::paths::get_cache_dir().join("skills")))
                });
                let loaded = match parse_github_source(source) {
                    Err(err) => {
                        // Go: fmt.Sprintf("GitHub skill source %s: %v", source, err)
                        warnings.push(format!("GitHub skill source {source}: {err}"));
                        continue;
                    }
                    Ok(Some(_github)) => {
                        // Go would call loadGitHubSkills here; the download
                        // slice is not ported yet.
                        warnings.push(format!(
                            "GitHub skill source {source}: GitHub skill download is not supported yet"
                        ));
                        continue;
                    }
                    Ok(None) => load_remote_skills(ctx, http, source, cache).await,
                };
                for skill in loaded {
                    skill_map.insert(format!("{source}/{}", skill.name), skill);
                }
            }
            _ => {}
        }
    }

    // Go: slices.SortedFunc(maps.Values(skillMap), ...) — Name first, then
    // FilePath so a local and a remote skill sharing a name stay ordered.
    let mut skills: Vec<Skill> = skill_map.into_values().collect();
    skills.sort_by(|a, b| {
        a.name
            .cmp(&b.name)
            .then_with(|| a.file_path.cmp(&b.file_path))
    });
    (skills, warnings)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_is_inline() {
        let mut skill = Skill::default();
        assert!(!skill.is_inline());
        skill.inline_content = "body".into();
        assert!(skill.is_inline());
    }

    #[test]
    fn test_is_fork() {
        let mut skill = Skill::default();
        assert!(!skill.is_fork());
        skill.context = "fork".into();
        assert!(skill.is_fork());
        skill.context = "inline".into();
        assert!(!skill.is_fork());
    }

    #[test]
    fn test_expands_commands() {
        let local = Skill {
            local: true,
            ..Default::default()
        };
        assert!(local.expands_commands());
        let inline = Skill {
            inline_content: "body".into(),
            ..Default::default()
        };
        assert!(inline.expands_commands());
        let remote = Skill::default();
        assert!(!remote.expands_commands());
    }

    #[test]
    fn test_is_http_source() {
        assert!(is_http_source("http://example.com"));
        assert!(is_http_source("https://example.com"));
        assert!(!is_http_source("local"));
        assert!(!is_http_source("ftp://example.com"));
        assert!(!is_http_source(""));
    }
}
