//! Port of docker-agent `pkg/teamloader/cache.go`.
//!
//! [`resolve_cache_path`] (Go `resolveCachePath`) and [`build_agent_cache`]
//! (Go `buildAgentCache`) are ported against `ruagent_platform::cache`
//! (the port of `pkg/cache`).

use ruagent_config::latest::CacheConfig;
use ruagent_platform::cache::{Cache, Config};
use ruagent_support::paths::clean;

/// Go `resolveCachePath`: returns `path` unchanged when it is empty
/// (in-memory cache) or absolute; otherwise it joins it with `parent_dir`,
/// cleans the result, and refuses any path that escapes `parent_dir` via
/// "..".
///
/// Note: This is a lexical check only and does not resolve symlinks. An
/// attacker with write access to `parent_dir` could create a symlink that
/// points outside the directory tree. This is acceptable because:
///  1. The cache path comes from the agent config, not user input
///  2. An attacker with write access to the config directory already has
///     significant privileges
///  3. The cache only stores agent responses, not sensitive data
pub fn resolve_cache_path(path: &str, parent_dir: &str) -> Result<String, String> {
    if path.is_empty() || std::path::Path::new(path).is_absolute() {
        return Ok(path.to_string());
    }
    let resolved = clean(std::path::Path::new(parent_dir).join(path));
    let resolved = resolved.to_string_lossy();
    // Go: cleanParent := filepath.Clean(parentDir) + separator;
    // HasPrefix(resolved+separator, cleanParent).
    let clean_parent = format!("{}/", clean(parent_dir).to_string_lossy());
    if !format!("{resolved}/").starts_with(&clean_parent) {
        return Err(format!("cache path {path:?} escapes parent directory"));
    }
    Ok(resolved.into_owned())
}

/// Go `buildAgentCache`: turns a per-agent [`CacheConfig`] into a [`Cache`],
/// resolving any relative path against `parent_dir` and rejecting paths that
/// try to escape it.
///
/// The caller is expected to gate this on `cfg.enabled`; passing a disabled
/// (or absent) config still returns `Ok(None)` so the caller can stay
/// symmetric — mirroring Go's `(nil, nil)`.
pub fn build_agent_cache(
    agent_name: &str,
    cfg: Option<&CacheConfig>,
    parent_dir: &str,
) -> anyhow::Result<Option<Cache>> {
    let Some(cfg) = cfg else {
        return Ok(None);
    };
    if !cfg.enabled {
        return Ok(None);
    }

    let path = resolve_cache_path(&cfg.path, parent_dir)
        .map_err(|e| anyhow::anyhow!("agent {agent_name:?}: {e}"))?;

    let cache = Cache::new(Config {
        enabled: true,
        case_sensitive: cfg.case_sensitive,
        trim_spaces: cfg.trim_spaces,
        path,
    })
    .map_err(|e| {
        anyhow::anyhow!("agent {agent_name:?}: initializing response cache: {e}")
    })?;

    Ok(cache)
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    fn cache_cfg(enabled: bool, path: &str) -> CacheConfig {
        CacheConfig {
            enabled,
            path: path.to_string(),
            ..Default::default()
        }
    }

    #[test]
    fn resolve_cache_path_empty_is_in_memory() {
        assert_eq!(resolve_cache_path("", "/base").unwrap(), "");
    }

    #[test]
    fn resolve_cache_path_absolute_unchanged() {
        let path = resolve_cache_path("/tmp/absolute.json", "/base").unwrap();
        assert_eq!(path, "/tmp/absolute.json");
    }

    #[test]
    fn resolve_cache_path_relative_joined_with_parent() {
        let path = resolve_cache_path("cache.json", "/base").unwrap();
        assert_eq!(path, "/base/cache.json");
    }

    #[test]
    fn resolve_cache_path_dot_segments_cleaned() {
        let path = resolve_cache_path("sub/../cache.json", "/base").unwrap();
        assert_eq!(path, "/base/cache.json");
    }

    #[test]
    fn resolve_cache_path_parent_dir_cleaned() {
        // "/base/./" cleans to "/base" before the prefix check.
        let path = resolve_cache_path("cache.json", "/base/./sub/..").unwrap();
        assert_eq!(path, "/base/cache.json");
    }

    #[test]
    fn resolve_cache_path_path_traversal_rejected() {
        let err = resolve_cache_path("../escape.json", "/base").unwrap_err();
        assert!(err.contains("escapes parent directory"), "{err}");
        assert!(err.contains("\"../escape.json\""), "{err}");
    }

    #[test]
    fn resolve_cache_path_deep_traversal_rejected() {
        let err = resolve_cache_path("a/../../escape.json", "/base").unwrap_err();
        assert!(err.contains("escapes parent directory"), "{err}");
    }

    #[test]
    fn resolve_cache_path_parent_itself_allowed() {
        // Go semantics: Clean(parent+"/sub/..") == parent, and
        // parent+"/" is a prefix of parent+"/" — the parent dir itself is
        // accepted (only *escapes* are rejected).
        let path = resolve_cache_path("sub/..", "/base").unwrap();
        assert_eq!(path, "/base");
    }

    #[test]
    fn resolve_cache_path_sibling_prefix_not_confused() {
        // "/base2/…" must not pass the "/base/" prefix check.
        let err = resolve_cache_path("../base2/x.json", "/base").unwrap_err();
        assert!(err.contains("escapes parent directory"), "{err}");
    }

    // Go `TestBuildAgentCache_disabled`: nil config and explicit disabled both
    // yield (nil, nil).
    #[test]
    fn build_agent_cache_disabled() {
        let c = build_agent_cache("agent", None, "/base").unwrap();
        assert!(c.is_none(), "nil config must yield no cache");

        let c = build_agent_cache("agent", Some(&cache_cfg(false, "")), "/base").unwrap();
        assert!(c.is_none(), "disabled config must yield no cache");
    }

    // Go `TestBuildAgentCache_inMemory`: enabled with no path is a live
    // in-memory cache.
    #[test]
    fn build_agent_cache_in_memory() {
        let c = build_agent_cache("agent", Some(&cache_cfg(true, "")), "/base").unwrap();
        assert!(c.is_some(), "enabled in-memory cache must be built");
    }

    // Go `TestBuildAgentCache_relativePath`: a relative path resolves under
    // parent_dir and Store persists to <parent>/cache.json.
    #[test]
    fn build_agent_cache_relative_path() {
        let parent = tempdir().unwrap();
        let parent_dir = parent.path().to_string_lossy();
        let c = build_agent_cache("agent", Some(&cache_cfg(true, "cache.json")), &parent_dir)
            .unwrap()
            .expect("cache");

        // Storing must persist to <parent>/cache.json.
        c.store("q", "a");
        assert!(
            parent.path().join("cache.json").exists(),
            "relative cache path must persist under parent dir"
        );
    }

    // Go `TestBuildAgentCache_absolutePath`: an absolute path is used as-is.
    #[test]
    fn build_agent_cache_absolute_path() {
        let dir = tempdir().unwrap();
        let abs = dir.path().join("absolute.json");
        let c = build_agent_cache(
            "agent",
            Some(&cache_cfg(true, &abs.to_string_lossy())),
            &dir.path().to_string_lossy(),
        )
        .unwrap();
        assert!(c.is_some(), "absolute cache path must be accepted");
    }

    // Go `TestBuildAgentCache_pathTraversalRejected`: escaping the parent is
    // rejected and the error names the agent.
    #[test]
    fn build_agent_cache_path_traversal_rejected() {
        let parent = tempdir().unwrap();
        // `Cache` is not `Debug`, so `unwrap_err` is unavailable here.
        let err = match build_agent_cache(
            "agent",
            Some(&cache_cfg(true, "../escape.json")),
            &parent.path().to_string_lossy(),
        ) {
            Ok(_) => panic!("expected an error for an escaping cache path"),
            Err(e) => e,
        };
        let msg = err.to_string();
        assert!(msg.contains("agent \"agent\""), "{msg}");
        assert!(msg.contains("escapes parent directory"), "{msg}");
    }
}
