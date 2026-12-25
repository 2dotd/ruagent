//! Pure helpers ported from docker-agent `pkg/teamloader/teamloader.go` that
//! do not depend on the blocked `Load` pipeline APIs.
//!
//! | Go | Rust |
//! |---|---|
//! | `compactionThresholdForAgent` (:876) | [`compaction_threshold_for_agent`] |
//! | `configUsesCatalogRefs` (:1216) | [`config_uses_catalog_refs`] |
//! | `configNameFromSource` (:1240) | [`config_name_from_source`] |
//!
//! The full `Load` / `LoadWithConfig` pipeline stays blocked on the sibling
//! crates listed in `docs/port/teamloader.md`; these helpers are the portable
//! subset of `teamloader.go`.

use sha2::{Digest, Sha256};

use ruagent_config::latest::{AgentConfig, Config};

/// Port of `filepath.Base` (teamloader.go:1241): the last path element, with
/// trailing separators stripped. `""` → `"."`, an all-separator path → `"/"`.
fn go_base(path: &str) -> String {
    if path.is_empty() {
        return ".".to_string();
    }
    let trimmed = path.trim_end_matches('/');
    if trimmed.is_empty() {
        // The path was nothing but separators ("/", "//", …).
        return "/".to_string();
    }
    match trimmed.rfind('/') {
        Some(idx) => trimmed[idx + 1..].to_string(),
        None => trimmed.to_string(),
    }
}

/// Port of `filepath.Ext` (teamloader.go:1242): the suffix from the final dot,
/// stopping at a path separator. `""` and `"config"` have no extension; a
/// leading dot counts (`"."` → `"."`, `".gitignore"` → `".gitignore"`).
fn go_ext(base: &str) -> &str {
    for (idx, ch) in base.char_indices().rev() {
        match ch {
            '/' => break,
            '.' => return &base[idx..],
            _ => {}
        }
    }
    ""
}

/// Lowercase hex of the first four digest bytes — Go's `hex.EncodeToString(h[:4])`.
fn hex4(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// Port of `configNameFromSource` (teamloader.go:1240).
///
/// The result is `"<basename>-<hash>"` where basename comes from the file name
/// (e.g. `"memory_agent"` from `"/path/to/memory_agent.yaml"`) and hash is a
/// short SHA-256 of the full source name, so identically named configs in
/// different directories do not collide. A basename of `""`, `"."` or `".."`
/// becomes `"default"`.
pub fn config_name_from_source(source_name: &str) -> String {
    let mut base = go_base(source_name);
    let ext_len = go_ext(&base).len();
    if ext_len > 0 {
        base.truncate(base.len() - ext_len);
    }
    if base.is_empty() || base == "." || base == ".." {
        base = "default".to_string();
    }
    let digest = Sha256::digest(source_name.as_bytes());
    format!("{base}-{}", hex4(&digest[..4]))
}

/// Port of `configUsesCatalogRefs` (teamloader.go:1216). Reports whether any
/// toolset in the config references an MCP catalog server (`ref: docker:…`),
/// i.e. whether loading the team will need the MCP catalog. A `None` config
/// (Go's nil `*latest.Config`) reports false.
pub fn config_uses_catalog_refs(cfg: Option<&Config>) -> bool {
    let Some(cfg) = cfg else {
        return false;
    };
    for agent in cfg.agents.0.iter() {
        if agent.toolsets.iter().any(|ts| !ts.r#ref.is_empty()) {
            return true;
        }
    }
    cfg.toolsets.values().any(|ts| !ts.r#ref.is_empty())
}

/// Port of `compactionThresholdForAgent` (teamloader.go:876). Returns
/// `(None, None)` when neither the agent nor its models set a threshold (the
/// compaction package default then applies). The threshold of the first of
/// the agent's configured models (comma-separated `model` list) that sets
/// either `compaction_threshold` or `compaction_threshold_tokens` wins — as
/// the model's own `(threshold, tokens)` pair; the agent-level values are the
/// fallback.
pub fn compaction_threshold_for_agent(
    cfg: &Config,
    agent: &AgentConfig,
) -> (Option<f64>, Option<i64>) {
    for name in agent.model.split(',') {
        let Some(model_cfg) = cfg.models.get(name) else {
            continue;
        };
        if model_cfg.compaction_threshold.is_some()
            || model_cfg.compaction_threshold_tokens.is_some()
        {
            return (
                model_cfg.compaction_threshold,
                model_cfg.compaction_threshold_tokens,
            );
        }
    }
    (agent.compaction_threshold, agent.compaction_threshold_tokens)
}

#[cfg(test)]
mod tests {
    use super::*;
    use ruagent_config::latest::{Agents, ModelConfig, Toolset};
    use std::collections::BTreeMap;

    fn model(threshold: Option<f64>, tokens: Option<i64>) -> ModelConfig {
        ModelConfig {
            compaction_threshold: threshold,
            compaction_threshold_tokens: tokens,
            ..Default::default()
        }
    }

    fn agent(model_name: &str) -> AgentConfig {
        AgentConfig {
            model: model_name.to_string(),
            ..Default::default()
        }
    }

    fn cfg_with_models(models: &[(&str, ModelConfig)]) -> Config {
        // `Config` has a private field, so struct-update syntax is unavailable
        // outside the config crate; mutate the public fields instead.
        let mut cfg = Config::default();
        cfg.models = models
            .iter()
            .map(|(name, m)| ((*name).to_string(), m.clone()))
            .collect::<BTreeMap<_, _>>();
        cfg
    }

    // ---- compaction_threshold_for_agent ------------------------------------
    // Ported from teamloader_test.go TestCompactionThresholdResolution
    // (:698), driven through the helper directly (the Go version loads a team;
    // `Load` is blocked on sibling crates).

    #[test]
    fn compaction_agent_level_threshold() {
        let cfg = cfg_with_models(&[]);
        let mut a = agent("openai/gpt-4o");
        a.compaction_threshold = Some(0.75);
        assert_eq!(compaction_threshold_for_agent(&cfg, &a), (Some(0.75), None));
    }

    #[test]
    fn compaction_model_level_threshold() {
        let cfg = cfg_with_models(&[("primary", model(Some(0.6), None))]);
        let a = agent("primary");
        assert_eq!(compaction_threshold_for_agent(&cfg, &a), (Some(0.6), None));
    }

    #[test]
    fn compaction_model_threshold_overrides_agent_level() {
        let cfg = cfg_with_models(&[("primary", model(Some(0.6), None))]);
        let mut a = agent("primary");
        a.compaction_threshold = Some(0.75);
        assert_eq!(compaction_threshold_for_agent(&cfg, &a), (Some(0.6), None));
    }

    #[test]
    fn compaction_unset_reports_none() {
        let cfg = cfg_with_models(&[]);
        let a = agent("openai/gpt-4o");
        assert_eq!(compaction_threshold_for_agent(&cfg, &a), (None, None));
    }

    #[test]
    fn compaction_agent_level_token_threshold() {
        let cfg = cfg_with_models(&[]);
        let mut a = agent("openai/gpt-4o");
        a.compaction_threshold_tokens = Some(50_000);
        assert_eq!(compaction_threshold_for_agent(&cfg, &a), (None, Some(50_000)));
    }

    #[test]
    fn compaction_model_tokens_override_agent_fraction() {
        let cfg = cfg_with_models(&[("primary", model(None, Some(60_000)))]);
        let mut a = agent("primary");
        a.compaction_threshold = Some(0.75);
        assert_eq!(compaction_threshold_for_agent(&cfg, &a), (None, Some(60_000)));
    }

    #[test]
    fn compaction_model_fraction_overrides_agent_tokens() {
        let cfg = cfg_with_models(&[("primary", model(Some(0.6), None))]);
        let mut a = agent("primary");
        a.compaction_threshold_tokens = Some(50_000);
        assert_eq!(compaction_threshold_for_agent(&cfg, &a), (Some(0.6), None));
    }

    // Extra edge cases (no direct Go test; the helper's contract is the
    // "first model that sets either wins" rule over the comma-separated list).

    #[test]
    fn compaction_first_matching_model_wins() {
        let cfg = cfg_with_models(&[
            ("first", model(None, Some(10_000))),
            ("second", model(Some(0.5), None)),
        ]);
        let mut a = agent("first,second");
        a.compaction_threshold = Some(0.9);
        // "first" sets tokens → its pair wins, agent fraction ignored.
        assert_eq!(compaction_threshold_for_agent(&cfg, &a), (None, Some(10_000)));
    }

    #[test]
    fn compaction_unknown_model_skipped() {
        let cfg = cfg_with_models(&[("second", model(Some(0.5), None))]);
        let a = agent("ghost,second");
        assert_eq!(compaction_threshold_for_agent(&cfg, &a), (Some(0.5), None));
    }

    // ---- config_uses_catalog_refs ------------------------------------------

    fn toolset_with_ref(r: &str) -> Toolset {
        Toolset {
            r#ref: r.to_string(),
            ..Default::default()
        }
    }

    fn cfg_with_refs(
        agent_toolsets: Vec<Toolset>,
        top_toolsets: BTreeMap<String, Toolset>,
    ) -> Config {
        let mut cfg = Config::default();
        cfg.agents = Agents(vec![AgentConfig {
            toolsets: agent_toolsets,
            ..Default::default()
        }]);
        cfg.toolsets = top_toolsets;
        cfg
    }

    #[test]
    fn catalog_refs_none_config() {
        assert!(!config_uses_catalog_refs(None));
    }

    #[test]
    fn catalog_refs_empty_config() {
        assert!(!config_uses_catalog_refs(Some(&Config::default())));
    }

    #[test]
    fn catalog_refs_agent_toolset_ref() {
        let cfg = cfg_with_refs(vec![toolset_with_ref("docker:gh")], BTreeMap::new());
        assert!(config_uses_catalog_refs(Some(&cfg)));
    }

    #[test]
    fn catalog_refs_agent_toolset_without_ref() {
        let cfg = cfg_with_refs(vec![toolset_with_ref("")], BTreeMap::new());
        assert!(!config_uses_catalog_refs(Some(&cfg)));
    }

    #[test]
    fn catalog_refs_top_level_toolset_ref() {
        let mut top = BTreeMap::new();
        top.insert("mcp".to_string(), toolset_with_ref("docker:everything"));
        let cfg = cfg_with_refs(vec![], top);
        assert!(config_uses_catalog_refs(Some(&cfg)));
    }

    #[test]
    fn catalog_refs_top_level_toolset_without_ref() {
        let mut top = BTreeMap::new();
        top.insert("mcp".to_string(), toolset_with_ref(""));
        let cfg = cfg_with_refs(vec![], top);
        assert!(!config_uses_catalog_refs(Some(&cfg)));
    }

    // ---- config_name_from_source -------------------------------------------

    #[test]
    fn config_name_simple_file() {
        assert_eq!(config_name_from_source("config.yaml"), "config-d8d04223");
    }

    #[test]
    fn config_name_empty_source_is_default() {
        assert_eq!(config_name_from_source(""), "default-e3b0c442");
    }

    #[test]
    fn config_name_absolute_path_uses_basename() {
        assert_eq!(
            config_name_from_source("/path/to/memory_agent.yaml"),
            "memory_agent-b08e7954"
        );
    }

    #[test]
    fn config_name_dot_is_default() {
        assert_eq!(config_name_from_source("."), "default-cdb4ee2a");
    }

    #[test]
    fn config_name_dotdot_is_default() {
        assert_eq!(config_name_from_source(".."), "default-5ec1f7e7");
    }

    #[test]
    fn config_name_no_extension_keeps_basename() {
        assert_eq!(config_name_from_source("config"), "config-b79606fb");
        // Case is preserved (Go does not lowercase).
        assert_eq!(config_name_from_source("README"), "README-2b7814d3");
    }

    #[test]
    fn config_name_deep_path() {
        assert_eq!(config_name_from_source("a/b/c.yaml"), "c-b5ad9cd0");
    }

    #[test]
    fn config_name_trailing_slash_uses_dir_basename() {
        assert_eq!(config_name_from_source("dir/"), "dir-56aa336c");
    }

    #[test]
    fn config_name_dotfile_becomes_default() {
        // filepath.Ext(".gitignore") is the whole name, so the basename strips
        // to "" and falls back to "default" — matching Go exactly.
        assert_eq!(config_name_from_source(".gitignore"), "default-bc37d034");
    }

    #[test]
    fn config_name_same_basename_different_dirs_do_not_collide() {
        let a = config_name_from_source("dirA/config.yaml");
        let b = config_name_from_source("dirB/config.yaml");
        assert_eq!(a, "config-c80712f7");
        assert_eq!(b, "config-5b812ad7");
        assert_ne!(a, b);
    }

    #[test]
    fn config_name_is_deterministic() {
        assert_eq!(
            config_name_from_source("threshold.yaml"),
            config_name_from_source("threshold.yaml")
        );
    }
}