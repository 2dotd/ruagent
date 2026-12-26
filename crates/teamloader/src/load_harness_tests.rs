//! R7: harness agents in `load_with_config` (Go teamloader.go:503-508).
//! Port of `TestLoadHarnessAgentWithoutModel` (teamloader_test.go:898) plus
//! edge cases Go does not cover.

use super::*;
use ruagent_configload::config::new_file_source;
use ruagent_model::provider::providers::new_default_registry;
use ruagent_platform::environment::MapEnvProvider;

/// Go `load_yaml` plus `t.Setenv("OPENAI_API_KEY", "dummy")` wired through
/// the env-provider override seam instead of the process environment.
async fn load_yaml(yaml: &str) -> anyhow::Result<LoadResult> {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("agent.yaml");
    std::fs::write(&path, yaml).unwrap();
    let source = new_file_source(path.to_string_lossy().to_string());
    let mut rc = RuntimeConfig::default();
    rc.config.working_dir = dir.path().to_string_lossy().to_string();
    rc.env_provider_override =
        Some(Arc::new(MapEnvProvider::new([("OPENAI_API_KEY", "dummy")])));
    let opts = LoadOptions::new().with_provider_registry(Some(new_default_registry()));
    let res = load_with_config(&Context::background(), &source, &rc, opts).await;
    drop(dir);
    res
}

/// Go `TestLoadHarnessAgentWithoutModel` (teamloader_test.go:898-920): a
/// harness agent needs no model; its harness config defaults Model to the
/// agent's (empty here), so the agent ends up with no provider.
#[tokio::test]
async fn load_harness_agent_without_model() {
    let yaml = r#"agents:
  root:
    model: openai/gpt-4o
    sub_agents: [coder]
  coder:
    description: External coder
    instruction: You are a coding agent.
    harness:
      type: codex
"#;
    let res = load_yaml(yaml).await.unwrap();
    let team = res.team.unwrap();

    let coder = team.agent("coder").unwrap();
    assert!(coder.has_harness());
    assert_eq!(coder.harness().unwrap().r#type, "codex");
    assert!(coder.model().is_none());
}

/// Edge case Go does not cover: an explicit `harness.model` survives the
/// agent-level defaulting and the agent resolves no provider even though it
/// declares a model the registry could serve.
#[tokio::test]
async fn explicit_harness_model_wins_over_agent_model() {
    let yaml = r#"agents:
  coder:
    model: openai/gpt-4o
    instruction: You are a coding agent.
    harness:
      type: codex
      model: gpt-5-codex
"#;
    let res = load_yaml(yaml).await.unwrap();
    let team = res.team.unwrap();

    let coder = team.agent("coder").unwrap();
    assert_eq!(coder.harness().unwrap().model, "gpt-5-codex");
    assert!(coder.model().is_none());
    // Go :668-673: harness agents are excluded from agentDefaultModels.
    assert!(!res.agent_default_models.contains_key("coder"));
}

/// Edge case Go does not cover: a harness agent skips model resolution
/// entirely (:509 `else`), so an unresolvable agent model still loads.
#[tokio::test]
async fn harness_agent_skips_model_resolution() {
    let yaml = r#"agents:
  coder:
    model: definitely-not-a-real-model
    instruction: You are a coding agent.
    harness:
      type: codex
"#;
    let res = load_yaml(yaml).await.unwrap();
    let team = res.team.unwrap();

    let coder = team.agent("coder").unwrap();
    assert_eq!(coder.harness().unwrap().model, "definitely-not-a-real-model");
    assert!(coder.model().is_none());
}

/// Edge case Go does not cover: a non-harness agent alongside a harness one
/// keeps the regular model wiring, and only the harness agent is excluded
/// from `agent_default_models`.
#[tokio::test]
async fn harness_agent_alongside_regular_agent() {
    let yaml = r#"agents:
  root:
    model: openai/gpt-4o
    instruction: lead
  coder:
    instruction: You are a coding agent.
    harness:
      type: codex
"#;
    let res = load_yaml(yaml).await.unwrap();
    let team = res.team.unwrap();

    let root = team.agent("root").unwrap();
    assert!(!root.has_harness());
    assert!(root.model().is_some());
    assert_eq!(
        res.agent_default_models.get("root").map(String::as_str),
        Some("openai/gpt-4o")
    );

    let coder = team.agent("coder").unwrap();
    assert!(coder.has_harness());
    assert!(!res.agent_default_models.contains_key("coder"));
}