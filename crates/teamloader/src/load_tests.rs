use super::*;
use ruagent_config::legacy;
use ruagent_configload::config::new_bytes_source;
use ruagent_configload::config::new_file_source;
use ruagent_configload::config::sources::{resolve, Alias, AliasStore, ResolveOptions};
use ruagent_model::provider::providers::new_default_registry;
use ruagent_platform::environment::MapEnvProvider;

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
async fn external_agent_reference_without_resolver_is_rejected() {
    // External refs load on demand (external.rs); without a source resolver
    // the load fails with the resolver-missing error (teamloader.go:1341).
    let yaml = format!(
        "{PROVIDERS}agents:
  root:
    model: m
    instruction: lead
    sub_agents: [docker/some-agent]
"
    );
    let err = load_yaml(&yaml).await.err().unwrap();
    let chain = format!("{err:#}");
    assert!(
        chain.contains("external agent references need a source resolver"),
        "{chain}"
    );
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

// ---- Load-wiring tests ported from docker-agent pkg/teamloader/teamloader_test.go

/// Hermetic alias store: never resolves an alias, so [`resolve`] falls through
/// to built-ins without reading the user config. Go isolates the equivalent
/// state by re-homing `HOME` to a temp dir (teamloader_test.go:191-193); the
/// crate-internal `MapAliases` store is not exported, so this stands in.
struct NoAliases;

impl AliasStore for NoAliases {
    fn get_alias(&self, _name: &str) -> std::result::Result<Option<Arc<dyn Alias>>, String> {
        Ok(None)
    }
}

fn hermetic_resolve_opts() -> ResolveOptions {
    ResolveOptions {
        aliases: Some(Arc::new(NoAliases)),
        ..Default::default()
    }
}

/// A [`RuntimeConfig`] whose env provider is the given map — Go's
/// `EnvProviderForTests` (teamloader_test.go:198-200).
fn run_config_with_env(vars: &[(&str, &str)]) -> RuntimeConfig {
    let mut rc = RuntimeConfig::default();
    rc.env_provider_override = Some(Arc::new(MapEnvProvider::new(vars.iter().copied())));
    rc
}

/// Go `TestLoadDefaultAgent` (teamloader_test.go:190): the built-in `default`
/// agent loads end to end. Go registers a `shell` creator (it loads) and lets
/// the unregistered `file` toolset fail as a warning; ruagent's test build
/// registers no toolset creators, so `file` and `shell` both fail as warnings
/// and the load still succeeds — which is what the Go test asserts (NoError +
/// non-empty teams). The `default` agent's `smart` selector falls back to the
/// first available provider, openai, satisfied by `OPENAI_API_KEY=dummy`.
#[tokio::test]
async fn load_default_agent_succeeds() {
    let source =
        resolve("default", None, &hermetic_resolve_opts()).expect("default agent resolves");
    let rc = run_config_with_env(&[("OPENAI_API_KEY", "dummy")]);
    let opts = LoadOptions::new().with_provider_registry(Some(new_default_registry()));
    let res = load_with_config(&Context::background(), &source, &rc, opts)
        .await
        .expect("default agent loads");
    let team = res.team.expect("team is built");
    assert!(!team.agent_names().is_empty());
    assert!(team.agent("root").expect("root agent").model().is_some());
}

/// Go `testdata/basic.yaml` (version "2", so the test passes
/// `WithConfigVersions(legacy.Register)`): a single `root` agent on
/// openai/gpt-4o. Inlined as a bytes source — Go resolves the file by path.
const BASIC_YAML: &str = r#"version: "2"

agents:
  root:
    model: openai/gpt-4o
    instruction: Be good
"#;

async fn load_basic(overrides: &[&str]) -> anyhow::Result<LoadResult> {
    let source = new_bytes_source("basic.yaml", BASIC_YAML);
    let rc = run_config_with_env(&[("OPENAI_API_KEY", "asdf"), ("ANTHROPIC_API_KEY", "asdf")]);
    let opts = LoadOptions::new()
        .with_provider_registry(Some(new_default_registry()))
        .with_config_versions(Some(legacy::register))
        .with_model_overrides(overrides.iter().map(|s| s.to_string()).collect());
    load_with_config(&Context::background(), &source, &rc, opts).await
}

/// Go `TestOverrideModel` subtest "anthropic/claude-4-6" (teamloader_test.go:214):
/// a bare override spec replaces the model of every agent.
#[tokio::test]
async fn override_model_bare_spec_applies_to_every_agent() {
    let res = load_basic(&["anthropic/claude-4-6"]).await.expect("loads");
    let root = res.team.unwrap().agent("root").unwrap();
    assert_eq!(root.model().unwrap().id().to_string(), "anthropic/claude-4-6");
}

/// Go `TestOverrideModel` subtest "root=anthropic/claude-4-6" (:218): an
/// `agent=`-prefixed spec targets that agent.
#[tokio::test]
async fn override_model_agent_prefixed_spec() {
    let res = load_basic(&["root=anthropic/claude-4-6"]).await.expect("loads");
    let root = res.team.unwrap().agent("root").unwrap();
    assert_eq!(root.model().unwrap().id().to_string(), "anthropic/claude-4-6");
}

/// Go `TestOverrideModel` subtest "missing=anthropic/claude-4-6" (:222): an
/// override for an unknown agent is rejected during config preparation.
#[tokio::test]
async fn override_model_unknown_agent_is_rejected() {
    let err = load_basic(&["missing=anthropic/claude-4-6"])
        .await
        .err()
        .unwrap()
        .to_string();
    assert!(err.contains("unknown agent 'missing'"), "{err}");
}

async fn load_bytes_with_env(
    name: &str,
    yaml: &str,
    env: &[(&str, &str)],
) -> anyhow::Result<LoadResult> {
    let source = new_bytes_source(name, yaml);
    let rc = run_config_with_env(env);
    let opts = LoadOptions::new().with_provider_registry(Some(new_default_registry()));
    load_with_config(&Context::background(), &source, &rc, opts).await
}

/// Go `TestSessionCompactionKnob` "enabled by default" (teamloader_test.go:846):
/// an agent with no `session_compaction` knob compacts sessions.
#[tokio::test]
async fn session_compaction_enabled_by_default() {
    let res = load_bytes_with_env(
        "session_compaction.yaml",
        "agents:
  root:
    model: openai/gpt-4o
    instruction: test
",
        &[("OPENAI_API_KEY", "dummy")],
    )
    .await
    .expect("loads");
    assert!(res.team.unwrap().agent("root").unwrap().session_compaction());
}

/// Go `TestSessionCompactionKnob` "explicitly disabled" (:862).
#[tokio::test]
async fn session_compaction_explicitly_disabled() {
    let res = load_bytes_with_env(
        "session_compaction.yaml",
        "agents:
  root:
    model: openai/gpt-4o
    session_compaction: false
    instruction: test
",
        &[("OPENAI_API_KEY", "dummy")],
    )
    .await
    .expect("loads");
    assert!(!res.team.unwrap().agent("root").unwrap().session_compaction());
}

/// Go `TestSessionCompactionKnob` "explicitly enabled" (:878).
#[tokio::test]
async fn session_compaction_explicitly_enabled() {
    let res = load_bytes_with_env(
        "session_compaction.yaml",
        "agents:
  root:
    model: openai/gpt-4o
    session_compaction: true
    instruction: test
",
        &[("OPENAI_API_KEY", "dummy")],
    )
    .await
    .expect("loads");
    assert!(res.team.unwrap().agent("root").unwrap().session_compaction());
}

/// Go `TestLoadWithConfig_CachePathTraversal` (teamloader_test.go:1241): a
/// cache path that escapes the parent dir fails the load with the resolver's
/// message. Go's `t.Setenv("OPENAI_API_KEY", "dummy")` becomes the hermetic
/// `run_config_with_env` map.
#[tokio::test]
async fn load_with_config_cache_path_traversal() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("agent.yaml");
    std::fs::write(
        &path,
        r#"
agents:
  root:
    model: openai/gpt-4o
    description: Test agent
    instruction: You are a test agent.
    cache:
      enabled: true
      path: ../../../../etc/passwd
"#,
    )
    .unwrap();
    let source = new_file_source(path.to_string_lossy().to_string());
    let mut rc = run_config_with_env(&[("OPENAI_API_KEY", "dummy")]);
    rc.config.working_dir = dir.path().to_string_lossy().to_string();
    let opts = LoadOptions::new().with_provider_registry(Some(new_default_registry()));
    let err = load_with_config(&Context::background(), &source, &rc, opts)
        .await
        .err()
        .expect("traversal must fail the load")
        .to_string();
    assert!(err.contains("escapes parent directory"), "{err}");
    drop(dir);
}

/// (extra, no direct Go test) Pins the teamloader.go:495-501 wiring: an
/// enabled cache lands on the built agent (`Agent::cache` is Some); an
/// explicitly disabled or absent cache leaves it None. Go covers the
/// disabled path only at the `buildAgentCache` seam (`cache_test.go`), which
/// `cache::tests::build_agent_cache_disabled` already ports.
#[tokio::test]
async fn load_wires_agent_cache_when_enabled() {
    let yaml = format!(
        "{PROVIDERS}agents:
  cached:
    model: m
    instruction: c
    cache:
      enabled: true
  disabled:
    model: m
    instruction: d
    cache:
      enabled: false
  plain:
    model: m
    instruction: p
"
    );
    let res = load_yaml(&yaml).await.expect("loads");
    let team = res.team.unwrap();
    assert!(
        team.agent("cached").unwrap().cache().is_some(),
        "enabled cache must land on the agent"
    );
    assert!(team.agent("disabled").unwrap().cache().is_none());
    assert!(team.agent("plain").unwrap().cache().is_none());
}
