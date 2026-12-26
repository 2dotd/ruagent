use super::*;
use ruagent_configload::config::new_file_source;
use ruagent_model::provider::providers::new_default_registry;

async fn load_yaml(yaml: &str) -> anyhow::Result<LoadResult> {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("agent.yaml");
    std::fs::write(&path, yaml).unwrap();
    let source = new_file_source(path.to_string_lossy().to_string());
    let mut rc = RuntimeConfig::default();
    rc.config.working_dir = dir.path().to_string_lossy().to_string();
    let opts = LoadOptions::new().with_provider_registry(Some(new_default_registry()));
    let res = load_with_config(&Context::background(), &source, &rc, opts).await;
    drop(dir);
    res
}

const PROVIDERS: &str = "providers:
  gw:
    base_url: http://127.0.0.1:9/v1
models:
  m:
    provider: gw
    model: test-model
";

#[tokio::test]
async fn loads_team_with_sub_agents_in_file_order() {
    let yaml = format!(
        "{PROVIDERS}agents:
  root:
    model: m
    instruction: lead
    sub_agents: [helper]
  helper:
    model: m
    description: helps
    instruction: help
"
    );
    let res = load_yaml(&yaml).await.unwrap();
    let team = res.team.unwrap();
    assert_eq!(team.agent_names(), vec!["root", "helper"]);
    let root = team.agent("root").unwrap();
    assert_eq!(root.sub_agents().len(), 1);
    assert_eq!(root.sub_agents()[0].name(), "helper");
    assert!(root.model().is_some());
    assert_eq!(res.agent_default_models.get("root").map(String::as_str), Some("m"));
    assert!(res.providers.contains_key("gw"));
}

#[tokio::test]
async fn cyclic_handoffs_are_rejected_with_a_clear_error() {
    let yaml = format!(
        "{PROVIDERS}agents:
  a:
    model: m
    instruction: a
    handoffs: [b]
  b:
    model: m
    instruction: b
    handoffs: [a]
"
    );
    let err = load_yaml(&yaml).await.err().unwrap().to_string();
    assert!(err.contains("cycle (a -> b -> a)"), "{err}");
}

#[tokio::test]
async fn external_agent_reference_is_not_supported_yet() {
    let yaml = format!(
        "{PROVIDERS}agents:
  root:
    model: m
    instruction: lead
    sub_agents: [docker/some-agent]
"
    );
    let err = load_yaml(&yaml).await.err().unwrap().to_string();
    assert!(err.contains("external agent references are not supported yet"), "{err}");
}

#[tokio::test]
async fn unknown_model_reports_failed_to_get_models() {
    let yaml = format!(
        "{PROVIDERS}agents:
  root:
    model: nope
    instruction: x
"
    );
    let err = format!("{:#}", load_yaml(&yaml).await.err().unwrap());
    assert!(err.contains("nope"), "{err}");
}

#[test]
fn merge_prompt_files_keeps_first_occurrence_order() {
    let agent = vec!["a.md".to_string(), "b.md".to_string()];
    let cli = vec!["b.md".to_string(), "c.md".to_string()];
    assert_eq!(merge_prompt_files(&agent, &cli), vec!["a.md", "b.md", "c.md"]);
}

#[test]
fn clamp_i32_saturates() {
    assert_eq!(clamp_i32(i64::MAX), i32::MAX);
    assert_eq!(clamp_i32(i64::MIN), i32::MIN);
    assert_eq!(clamp_i32(7), 7);
}
