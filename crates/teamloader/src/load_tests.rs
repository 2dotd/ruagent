use super::*;
use ruagent_config::legacy;
use ruagent_configload::config::new_bytes_source;
use ruagent_configload::config::new_file_source;
use ruagent_configload::config::sources::{Alias, AliasStore, ResolveOptions, resolve};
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
    assert_eq!(
        res.agent_default_models.get("root").map(String::as_str),
        Some("m")
    );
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
    assert_eq!(
        merge_prompt_files(&agent, &cli),
        vec!["a.md", "b.md", "c.md"]
    );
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
    assert_eq!(
        root.model().unwrap().id().to_string(),
        "anthropic/claude-4-6"
    );
}

/// Go `TestOverrideModel` subtest "root=anthropic/claude-4-6" (:218): an
/// `agent=`-prefixed spec targets that agent.
#[tokio::test]
async fn override_model_agent_prefixed_spec() {
    let res = load_basic(&["root=anthropic/claude-4-6"])
        .await
        .expect("loads");
    let root = res.team.unwrap().agent("root").unwrap();
    assert_eq!(
        root.model().unwrap().id().to_string(),
        "anthropic/claude-4-6"
    );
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
    assert!(
        res.team
            .unwrap()
            .agent("root")
            .unwrap()
            .session_compaction()
    );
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
    assert!(
        !res.team
            .unwrap()
            .agent("root")
            .unwrap()
            .session_compaction()
    );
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
    assert!(
        res.team
            .unwrap()
            .agent("root")
            .unwrap()
            .session_compaction()
    );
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

// ===========================================================================
// 1:1 ports of the remaining docker-agent `pkg/teamloader` Load-level tests:
// teamloader_test.go (:401-2145). Cases needing evaluators, harnesses,
// external refs or skills are owned by qw-e1/e2/e3/b3 and stay out of this
// file (see docs/port/teamloader.md).
// ===========================================================================

use std::sync::Mutex;

use futures::FutureExt;

use async_trait::async_trait;
use ruagent_config::latest::{
    HookDefinition, HookMatcherConfig, HooksConfig, ProviderConfig, StructuredOutput,
};
use ruagent_configload::Result as ConfigloadResult;
use ruagent_configload::config::{EncryptedConfigSource, Source};
use ruagent_core::tools::ToolSet;
use ruagent_tools::capabilities::get_instructions;

use crate::registry::{ToolsetCreator, new_toolset_registry};
use crate::testutil::{InstructableToolSet, MockToolSet};

/// Go `require.ErrorContains` over the whole anyhow chain: load errors are
/// wrapped with context at every stage, so the needle may live on any link.
fn chain_contains(err: &anyhow::Error, needle: &str) -> bool {
    err.chain().any(|e| e.to_string().contains(needle))
}

/// Go `TestCompactionThresholdResolution` "agent-level threshold" (:698).
#[tokio::test]
async fn compaction_threshold_agent_level() {
    let res = load_bytes_with_env(
        "threshold.yaml",
        "agents:
  root:
    model: openai/gpt-4o
    compaction_threshold: 0.75
    instruction: test
",
        &[("OPENAI_API_KEY", "dummy")],
    )
    .await
    .expect("loads");
    let root = res.team.unwrap().agent("root").unwrap();
    assert!((root.compaction_threshold() - 0.75).abs() < 1e-9);
}

/// Go `TestCompactionThresholdResolution` "model-level threshold" (:714).
#[tokio::test]
async fn compaction_threshold_model_level() {
    let res = load_bytes_with_env(
        "threshold.yaml",
        "models:
  primary:
    provider: anthropic
    model: claude-sonnet-5-5
    compaction_threshold: 0.6
agents:
  root:
    model: primary
    instruction: test
",
        &[("OPENAI_API_KEY", "dummy"), ("ANTHROPIC_API_KEY", "dummy")],
    )
    .await
    .expect("loads");
    let root = res.team.unwrap().agent("root").unwrap();
    assert!((root.compaction_threshold() - 0.6).abs() < 1e-9);
}

/// Go `TestCompactionThresholdResolution` "model-level threshold overrides
/// agent-level" (:733).
#[tokio::test]
async fn compaction_threshold_model_overrides_agent_level() {
    let res = load_bytes_with_env(
        "threshold.yaml",
        "models:
  primary:
    provider: anthropic
    model: claude-sonnet-5-5
    compaction_threshold: 0.6
agents:
  root:
    model: primary
    compaction_threshold: 0.75
    instruction: test
",
        &[("OPENAI_API_KEY", "dummy"), ("ANTHROPIC_API_KEY", "dummy")],
    )
    .await
    .expect("loads");
    let root = res.team.unwrap().agent("root").unwrap();
    assert!((root.compaction_threshold() - 0.6).abs() < 1e-9);
}

/// Go `TestCompactionThresholdResolution` "unset threshold reports zero so
/// the default applies" (:753).
#[tokio::test]
async fn compaction_threshold_unset_reports_zero() {
    let res = load_bytes_with_env(
        "threshold.yaml",
        "agents:
  root:
    model: openai/gpt-4o
    instruction: test
",
        &[("OPENAI_API_KEY", "dummy")],
    )
    .await
    .expect("loads");
    let root = res.team.unwrap().agent("root").unwrap();
    assert_eq!(root.compaction_threshold(), 0.0);
    assert_eq!(root.compaction_threshold_tokens(), 0);
}

/// Go `TestCompactionThresholdResolution` "agent-level token threshold" (:771).
#[tokio::test]
async fn compaction_threshold_agent_level_tokens() {
    let res = load_bytes_with_env(
        "threshold.yaml",
        "agents:
  root:
    model: openai/gpt-4o
    compaction_threshold_tokens: 50000
    instruction: test
",
        &[("OPENAI_API_KEY", "dummy")],
    )
    .await
    .expect("loads");
    let root = res.team.unwrap().agent("root").unwrap();
    assert_eq!(root.compaction_threshold_tokens(), 50_000);
    assert_eq!(root.compaction_threshold(), 0.0);
}

/// Go `TestCompactionThresholdResolution` "model-level token threshold
/// overrides agent-level fraction" (:789).
#[tokio::test]
async fn compaction_threshold_model_tokens_override_agent_fraction() {
    let res = load_bytes_with_env(
        "threshold.yaml",
        "models:
  primary:
    provider: anthropic
    model: claude-sonnet-5-5
    compaction_threshold_tokens: 60000
agents:
  root:
    model: primary
    compaction_threshold: 0.75
    instruction: test
",
        &[("OPENAI_API_KEY", "dummy"), ("ANTHROPIC_API_KEY", "dummy")],
    )
    .await
    .expect("loads");
    let root = res.team.unwrap().agent("root").unwrap();
    assert_eq!(root.compaction_threshold_tokens(), 60_000);
    assert_eq!(root.compaction_threshold(), 0.0);
}

/// Go `TestCompactionThresholdResolution` "model-level fraction overrides
/// agent-level token threshold" (:817).
#[tokio::test]
async fn compaction_threshold_model_fraction_overrides_agent_tokens() {
    let res = load_bytes_with_env(
        "threshold.yaml",
        "models:
  primary:
    provider: anthropic
    model: claude-sonnet-5-5
    compaction_threshold: 0.6
agents:
  root:
    model: primary
    compaction_threshold_tokens: 50000
    instruction: test
",
        &[("OPENAI_API_KEY", "dummy"), ("ANTHROPIC_API_KEY", "dummy")],
    )
    .await
    .expect("loads");
    let root = res.team.unwrap().agent("root").unwrap();
    assert!((root.compaction_threshold() - 0.6).abs() < 1e-9);
    assert_eq!(root.compaction_threshold_tokens(), 0);
}

/// Go `TestTitleModelResolutionFromSelectedCandidate` "selected candidate
/// title selector is resolved" (:401).
#[tokio::test]
async fn title_model_selected_candidate_resolves() {
    let res = load_bytes_with_env(
        "title-selected.yaml",
        "models:
  smart:
    first_available:
      - fast
      - slow
  fast:
    provider: openai
    model: gpt-4o-mini
    title_model: title-fast
  slow:
    provider: anthropic
    model: claude-haiku-4-5
  second:
    provider: openai
    model: gpt-4o-mini
  title-fast:
    first_available:
      - openai/gpt-4o-mini
agents:
  root:
    model: smart,second
    instruction: test
",
        // Go sets ANTHROPIC_API_KEY="" — unset here; `slow` must stay
        // unreachable so `fast` is the selected candidate.
        &[("OPENAI_API_KEY", "dummy")],
    )
    .await
    .expect("loads");
    let root = res.team.unwrap().agent("root").unwrap();
    let title = root.title_model().expect("title model resolved");
    assert_eq!(title.id().to_string(), "openai/gpt-4o-mini");
}

/// Go `TestTitleModelResolutionFromSelectedCandidate` "unused fallback title
/// selector needs no credentials" (:440).
#[tokio::test]
async fn title_model_unused_fallback_selector_needs_no_credentials() {
    let res = load_bytes_with_env(
        "title-unused.yaml",
        "models:
  smart:
    first_available:
      - fast
  fast:
    provider: openai
    model: gpt-4o-mini
    title_model: openai/gpt-4o-mini
  second:
    provider: openai
    model: gpt-4o-mini
    title_model: title-second
  title-second:
    first_available:
      - anthropic/claude-haiku-4-5
agents:
  root:
    model: smart,second
    instruction: test
",
        &[("OPENAI_API_KEY", "dummy")],
    )
    .await
    .expect("loads");
    let root = res.team.unwrap().agent("root").unwrap();
    let title = root.title_model().expect("title model resolved");
    assert_eq!(title.id().to_string(), "openai/gpt-4o-mini");
}

// Go `TestTitleModelResolution` (:294, 4 subtests).
//
// Deviation: Go's `TitleModels(ctx)` ordered-list accessor (title model
// first, agent model + fallbacks after) has no Rust counterpart — runtime
// `Agent::model()` randomly picks from the pool, so the composition checks
// port as the singular `title_model()`/`model()` assertions below (each
// pool holds one model here, making the pick deterministic).

/// Go `TestTitleModelResolution` "named title model" (:298).
#[tokio::test]
async fn title_model_named() {
    let res = load_bytes_with_env(
        "title.yaml",
        "models:
  primary:
    provider: anthropic
    model: claude-sonnet-5-5
    title_model: fast
  fast:
    provider: openai
    model: gpt-4o-mini
agents:
  root:
    model: primary
    instruction: test
",
        &[("OPENAI_API_KEY", "dummy"), ("ANTHROPIC_API_KEY", "dummy")],
    )
    .await
    .expect("loads");
    let root = res.team.unwrap().agent("root").unwrap();
    let title = root.title_model().expect("title model resolved");
    assert_eq!(title.id().to_string(), "openai/gpt-4o-mini");
    // The agent's own model stays available as the fallback leg.
    let own = root.model().expect("agent model");
    assert_eq!(own.id().to_string(), "anthropic/claude-sonnet-5-5");
}

/// Go `TestTitleModelResolution` "inline title model" (:330).
#[tokio::test]
async fn title_model_inline() {
    let res = load_bytes_with_env(
        "title.yaml",
        "models:
  primary:
    provider: anthropic
    model: claude-sonnet-5-5
    title_model: openai/gpt-4o-mini
agents:
  root:
    model: primary
    instruction: test
",
        &[("OPENAI_API_KEY", "dummy"), ("ANTHROPIC_API_KEY", "dummy")],
    )
    .await
    .expect("loads");
    let root = res.team.unwrap().agent("root").unwrap();
    let title = root.title_model().expect("title model resolved");
    assert_eq!(title.id().to_string(), "openai/gpt-4o-mini");
}

/// Go `TestTitleModelResolution` "first_available title model" (:352): the
/// title selector expands through candidate resolution to the first
/// available inline candidate.
#[tokio::test]
async fn title_model_first_available() {
    let res = load_bytes_with_env(
        "title.yaml",
        "models:
  primary:
    provider: openai
    model: gpt-5
    title_model: fast
  fast:
    first_available:
      - openai/gpt-4o-mini
      - anthropic/claude-haiku-4-5
agents:
  root:
    model: primary
    instruction: test
",
        &[("OPENAI_API_KEY", "dummy"), ("ANTHROPIC_API_KEY", "dummy")],
    )
    .await
    .expect("loads");
    let root = res.team.unwrap().agent("root").unwrap();
    let title = root.title_model().expect("title model resolved");
    assert_eq!(title.id().to_string(), "openai/gpt-4o-mini");
}

/// Go `TestTitleModelResolution` "no title model" (:378): without a
/// dedicated title model, generation falls back to the agent's own model.
#[tokio::test]
async fn title_model_absent_falls_back_to_agent_model() {
    let res = load_bytes_with_env(
        "title.yaml",
        "agents:
  root:
    model: openai/gpt-4o
    instruction: test
",
        &[("OPENAI_API_KEY", "dummy"), ("ANTHROPIC_API_KEY", "dummy")],
    )
    .await
    .expect("loads");
    let root = res.team.unwrap().agent("root").unwrap();
    assert!(root.title_model().is_none());
    let own = root.model().expect("agent model");
    assert_eq!(own.id().to_string(), "openai/gpt-4o");
}

/// Go's `testToolsetRegistry` "fetch" creator (registry_test.go:34) stands in
/// for the built-in fetch toolset: it surfaces the toolset's configured
/// instruction, which is what `TestToolsetInstructions` asserts on.
fn fetch_creator() -> ToolsetCreator {
    Arc::new(|_ctx, toolset, _parent, _rc, _agent| {
        let instructions = toolset.instruction.clone();
        async move {
            Ok(Arc::new(InstructableToolSet {
                mock: MockToolSet::with_tools(vec![]),
                instructions,
            }) as Arc<dyn ToolSet>)
        }
        .boxed()
    })
}

/// Go `TestToolsetInstructions` (:922, testdata/tool-instruction.yaml).
#[tokio::test]
async fn toolset_instructions_reach_the_toolset() {
    let registry = new_toolset_registry(HashMap::from([("fetch".to_string(), fetch_creator())]));
    let source = new_bytes_source(
        "tool-instruction.yaml",
        "version: \"2\"

agents:
  root:
    model: openai/gpt-4o
    instruction: Be good
    toolsets:
      - type: fetch
        instruction: Dummy fetch tool instruction
",
    );
    let rc = run_config_with_env(&[("OPENAI_API_KEY", "dummy")]);
    let opts = LoadOptions::new()
        .with_provider_registry(Some(new_default_registry()))
        .with_toolset_registry(registry)
        .with_config_versions(Some(legacy::register));
    let res = load_with_config(&Context::background(), &source, &rc, opts)
        .await
        .expect("loads");
    let root = res.team.unwrap().agent("root").unwrap();
    let toolsets = root.tool_sets();
    assert_eq!(toolsets.len(), 1);
    assert_eq!(
        get_instructions(&toolsets[0]),
        "Dummy fetch tool instruction"
    );
}

/// Go `TestInstructionExpansion` (:945, testdata/instruction-expansion.yaml):
/// `${env.X}` expands at load time in both `agent.instruction` and
/// `toolsets[*].instruction`.
///
/// Deviation: Go's YAML uses `${env.ENVIRONMENT || 'staging'}` — the `||`
/// default is JS syntax that only `pkg/js` evaluates (deferred per the port
/// ledger); ruagent's default EnvExpander resolves plain `${env.X}`, so the
/// test sets ENVIRONMENT explicitly and keeps the dual-surface assertion.
#[tokio::test]
async fn instruction_expansion_in_agent_and_toolset() {
    let registry = new_toolset_registry(HashMap::from([("fetch".to_string(), fetch_creator())]));
    let source = new_bytes_source(
        "instruction-expansion.yaml",
        "agents:
  root:
    model: openai/gpt-4o
    instruction: \"Hello ${env.USER}, you are running in ${env.ENVIRONMENT}\"
    toolsets:
      - type: fetch
        instruction: \"Fetch as ${env.USER}\"
",
    );
    let rc = run_config_with_env(&[
        ("OPENAI_API_KEY", "dummy"),
        ("USER", "alice"),
        ("ENVIRONMENT", "staging"),
    ]);
    let opts = LoadOptions::new()
        .with_provider_registry(Some(new_default_registry()))
        .with_toolset_registry(registry);
    let res = load_with_config(&Context::background(), &source, &rc, opts)
        .await
        .expect("loads");
    let root = res.team.unwrap().agent("root").unwrap();
    assert_eq!(
        root.instruction(),
        "Hello alice, you are running in staging"
    );
    let toolsets = root.tool_sets();
    assert_eq!(toolsets.len(), 1);
    assert_eq!(get_instructions(&toolsets[0]), "Fetch as alice");
}

/// Go `TestWithPromptFiles` (:1026): CLI prompt files reach the built agent;
/// basic.yaml declares none, so without a CLI override the list stays empty.
async fn load_basic_with_prompt_files(files: &[&str]) -> anyhow::Result<LoadResult> {
    let source = new_bytes_source("basic.yaml", BASIC_YAML);
    let rc = run_config_with_env(&[("OPENAI_API_KEY", "dummy")]);
    let mut opts = LoadOptions::new()
        .with_provider_registry(Some(new_default_registry()))
        .with_config_versions(Some(legacy::register));
    if !files.is_empty() {
        opts = opts.with_prompt_files(files.iter().map(|s| s.to_string()).collect());
    }
    load_with_config(&Context::background(), &source, &rc, opts).await
}

#[tokio::test]
async fn prompt_files_without_cli_override_are_empty() {
    let res = load_basic_with_prompt_files(&[]).await.expect("loads");
    let root = res.team.unwrap().agent("root").unwrap();
    assert!(root.add_prompt_files().is_empty());
}

#[tokio::test]
async fn prompt_files_single_cli_file() {
    let res = load_basic_with_prompt_files(&["AGENTS.md"])
        .await
        .expect("loads");
    let root = res.team.unwrap().agent("root").unwrap();
    assert_eq!(root.add_prompt_files(), &["AGENTS.md".to_string()]);
}

#[tokio::test]
async fn prompt_files_multiple_cli_files_keep_order() {
    let res = load_basic_with_prompt_files(&["AGENTS.md", "CLAUDE.md"])
        .await
        .expect("loads");
    let root = res.team.unwrap().agent("root").unwrap();
    assert_eq!(
        root.add_prompt_files(),
        &["AGENTS.md".to_string(), "CLAUDE.md".to_string()]
    );
}

/// Go `TestWithPromptFilesMergesWithConfig` (:1072): config files come first,
/// then CLI files.
#[tokio::test]
async fn prompt_files_merge_with_config() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("agent.yaml");
    std::fs::write(
        &path,
        "version: \"2\"
agents:
  root:
    model: openai/gpt-4o
    instruction: test
    add_prompt_files:
      - config-file.md
",
    )
    .unwrap();
    let source = new_file_source(path.to_string_lossy().to_string());
    let rc = run_config_with_env(&[("OPENAI_API_KEY", "dummy")]);
    let opts = LoadOptions::new()
        .with_provider_registry(Some(new_default_registry()))
        .with_config_versions(Some(legacy::register))
        .with_prompt_files(vec!["cli-file.md".to_string()]);
    let res = load_with_config(&Context::background(), &source, &rc, opts)
        .await
        .expect("loads");
    let root = res.team.unwrap().agent("root").unwrap();
    assert_eq!(
        root.add_prompt_files(),
        &["config-file.md".to_string(), "cli-file.md".to_string()]
    );
}

/// Go `TestWithPromptFilesDeduplicates` (:1104): a CLI file already declared
/// in the config appears once (config position wins); new files append.
#[tokio::test]
async fn prompt_files_deduplicate_against_config() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("agent.yaml");
    std::fs::write(
        &path,
        "version: \"2\"
agents:
  root:
    model: openai/gpt-4o
    instruction: test
    add_prompt_files:
      - AGENTS.md
      - CLAUDE.md
",
    )
    .unwrap();
    let source = new_file_source(path.to_string_lossy().to_string());
    let rc = run_config_with_env(&[("OPENAI_API_KEY", "dummy")]);
    let opts = LoadOptions::new()
        .with_provider_registry(Some(new_default_registry()))
        .with_config_versions(Some(legacy::register))
        .with_prompt_files(vec!["AGENTS.md".to_string(), "extra.md".to_string()]);
    let res = load_with_config(&Context::background(), &source, &rc, opts)
        .await
        .expect("loads");
    let root = res.team.unwrap().agent("root").unwrap();
    assert_eq!(
        root.add_prompt_files(),
        &[
            "AGENTS.md".to_string(),
            "CLAUDE.md".to_string(),
            "extra.md".to_string()
        ]
    );
}

/// Go `TestLoadRetainsAgentConfig` (:1406): the loader retains the resolved
/// per-agent config on the team for the inspector.
#[tokio::test]
async fn retains_agent_config() {
    let res = load_bytes_with_env(
        "inspector.yaml",
        "agents:
  root:
    model: openai/gpt-4o
    instruction: test
    max_iterations: 7
    toolsets:
      - type: shell
        tools: [shell]
",
        &[("OPENAI_API_KEY", "dummy")],
    )
    .await
    .expect("loads");
    let team = res.team.unwrap();
    let cfg = team.agent_config("root").expect("retained agent config");
    assert_eq!(cfg.max_iterations, 7);
    assert_eq!(cfg.toolsets.len(), 1);
    assert_eq!(cfg.toolsets[0].r#type, "shell");
    assert_eq!(cfg.toolsets[0].tools, vec!["shell".to_string()]);
    assert!(team.agent_config("missing").is_none());
}

/// Go `TestLoadPropagatesMaxToolResultTokens` (:1436).
#[tokio::test]
async fn propagates_max_tool_result_tokens() {
    let res = load_bytes_with_env(
        "cap.yaml",
        "agents:
  root:
    model: openai/gpt-4o
    instruction: test
    max_tool_result_tokens: 512
",
        &[("OPENAI_API_KEY", "dummy")],
    )
    .await
    .expect("loads");
    let agt = res.team.unwrap().agent("root").unwrap();
    assert_eq!(agt.max_tool_result_tokens(), 512);
}

/// Go `TestLoadPropagatesStructuredOutput` (:1457).
#[tokio::test]
async fn propagates_structured_output() {
    let res = load_bytes_with_env(
        "so.yaml",
        "agents:
  root:
    model: openai/gpt-4o
    instruction: test
    structured_output:
      mode: tool
      name: result
      schema:
        type: object
        properties:
          answer:
            type: string
        required: [\"answer\"]
",
        &[("OPENAI_API_KEY", "dummy")],
    )
    .await
    .expect("loads");
    let agt = res.team.unwrap().agent("root").unwrap();
    let so = agt.structured_output().expect("structured output retained");
    assert_eq!(so.name, "result");
    assert!(StructuredOutput::tool_mode(agt.structured_output()));
    assert!(so.schema.contains_key("properties"));
}

/// Go `TestLoadPropagatesSafetyDefaults` (:1584).
#[tokio::test]
async fn propagates_safety_defaults() {
    let res = load_bytes_with_env(
        "safety.yaml",
        "runtime:
  safety: autonomous
agents:
  root:
    model: openai/gpt-4o
    instruction: test
    safety: balanced
  headless:
    model: openai/gpt-4o
    instruction: test
    safety: restricted
  careful:
    model: openai/gpt-4o
    instruction: test
",
        &[("OPENAI_API_KEY", "dummy")],
    )
    .await
    .expect("loads");
    let team = res.team.unwrap();
    assert_eq!(team.runtime_safety().0, "autonomous");
    assert_eq!(team.agent("root").unwrap().safety().0, "balanced");
    assert_eq!(team.agent("headless").unwrap().safety().0, "restricted");
    // An agent without a safety default carries none of its own.
    assert!(team.agent("careful").unwrap().safety().0.is_empty());
}

/// Go `TestLoadRejectsInvalidSafety` "runtime scope" (:1624).
#[tokio::test]
async fn rejects_invalid_safety_runtime_scope() {
    let err = load_bytes_with_env(
        "bad.yaml",
        "runtime:
  safety: yolo
agents:
  root:
    model: openai/gpt-4o
    instruction: test
",
        &[("OPENAI_API_KEY", "dummy")],
    )
    .await
    .err()
    .expect("rejects invalid safety");
    let msg = err.to_string();
    assert!(
        msg.contains("runtime.safety: invalid safety mode \"yolo\""),
        "{msg}"
    );
    assert!(
        msg.contains("strict, balanced, restricted, autonomous"),
        "{msg}"
    );
}

/// Go `TestLoadRejectsInvalidSafety` "agent scope" (:1624).
#[tokio::test]
async fn rejects_invalid_safety_agent_scope() {
    let err = load_bytes_with_env(
        "bad.yaml",
        "agents:
  root:
    model: openai/gpt-4o
    instruction: test
    safety: safe-auto
",
        &[("OPENAI_API_KEY", "dummy")],
    )
    .await
    .err()
    .expect("rejects invalid safety");
    let msg = err.to_string();
    assert!(
        msg.contains("agents.root.safety: invalid safety mode \"safe-auto\""),
        "{msg}"
    );
    assert!(
        msg.contains("strict, balanced, restricted, autonomous"),
        "{msg}"
    );
}

/// Go's user-level `myprovider` (teamloader_test.go:1672): a corp provider
/// seeded into the runtime config.
fn global_provider() -> ProviderConfig {
    ProviderConfig {
        api_type: "openai_chatcompletions".into(),
        base_url: "https://llm.corp.example.com/v1".into(),
        token_key: "MYPROVIDER_API_KEY".into(),
        ..Default::default()
    }
}

fn rc_with_global_provider(envs: &[(&str, &str)]) -> RuntimeConfig {
    let mut rc = run_config_with_env(envs);
    rc.config.providers = Some(BTreeMap::from([(
        "myprovider".to_string(),
        global_provider(),
    )]));
    rc
}

/// Go `TestLoadWithConfig_GlobalProviders` "resolves inline model reference"
/// (:1668).
#[tokio::test]
async fn global_providers_resolve_inline_model_reference() {
    let res = load_bytes_with_rc(
        "global-providers.yaml",
        "agents:
  root:
    model: myprovider/corp-model
    instruction: test
",
        &rc_with_global_provider(&[("MYPROVIDER_API_KEY", "dummy")]),
    )
    .await
    .expect("loads");
    let root = res.team.unwrap().agent("root").unwrap();
    assert_eq!(
        root.model().expect("model").id().to_string(),
        "myprovider/corp-model"
    );
    let pc = res
        .providers
        .get("myprovider")
        .expect("global provider kept");
    assert_eq!(pc.base_url, "https://llm.corp.example.com/v1");
}

/// Go `TestLoadWithConfig_GlobalProviders` "resolves --model override" (:1708).
#[tokio::test]
async fn global_providers_resolve_model_override() {
    let source = new_bytes_source(
        "global-providers.yaml",
        "agents:
  root:
    model: openai/gpt-4o
    instruction: test
",
    );
    let rc = rc_with_global_provider(&[("MYPROVIDER_API_KEY", "dummy")]);
    let opts = LoadOptions::new()
        .with_provider_registry(Some(new_default_registry()))
        .with_model_overrides(vec!["myprovider/corp-model".to_string()]);
    let res = load_with_config(&Context::background(), &source, &rc, opts)
        .await
        .expect("loads");
    let root = res.team.unwrap().agent("root").unwrap();
    assert_eq!(
        root.model().expect("model").id().to_string(),
        "myprovider/corp-model"
    );
}

/// Go `TestLoadWithConfig_GlobalProviders` "missing token variable fails the
/// preflight check" (:1733).
#[tokio::test]
async fn global_providers_missing_token_fails_preflight() {
    let err = load_bytes_with_rc(
        "global-providers.yaml",
        "agents:
  root:
    model: myprovider/corp-model
    instruction: test
",
        &rc_with_global_provider(&[]),
    )
    .await
    .err()
    .expect("missing token fails");
    assert!(err.to_string().contains("MYPROVIDER_API_KEY"), "{err}");
}

/// Go `TestLoadWithConfig_GlobalProviders` "agent file definition wins"
/// (:1751).
#[tokio::test]
async fn global_providers_agent_file_definition_wins() {
    let res = load_bytes_with_rc(
        "global-providers.yaml",
        "providers:
  myprovider:
    base_url: https://file.example.com/v1
models:
  corp:
    provider: myprovider
    model: corp-model
agents:
  root:
    model: corp
    instruction: test
",
        &rc_with_global_provider(&[("MYPROVIDER_API_KEY", "dummy")]),
    )
    .await
    .expect("loads");
    let pc = res.providers.get("myprovider").expect("provider kept");
    assert_eq!(pc.base_url, "https://file.example.com/v1");
}

/// A `Load` against an explicit [`RuntimeConfig`] — Go's
/// `LoadWithConfig(ctx, source, runConfig, opts...)`.
async fn load_bytes_with_rc(
    name: &str,
    yaml: &str,
    rc: &RuntimeConfig,
) -> anyhow::Result<LoadResult> {
    let source = new_bytes_source(name, yaml);
    let opts = LoadOptions::new().with_provider_registry(Some(new_default_registry()));
    load_with_config(&Context::background(), &source, rc, opts).await
}

fn global_hook(command: &'static str) -> HookDefinition {
    HookDefinition {
        r#type: "command".into(),
        command: command.into(),
        ..Default::default()
    }
}

/// Go `TestLoadWithConfig_GlobalHooks` (:1781).
#[tokio::test]
async fn global_hooks_reach_every_agent() {
    let mut rc = run_config_with_env(&[("OPENAI_API_KEY", "dummy")]);
    rc.config.global_hooks = Some(HooksConfig {
        session_start: ruagent_config::latest::HookDefinitions(vec![global_hook("global")]),
        ..Default::default()
    });
    let res = load_bytes_with_rc(
        "global-hooks.yaml",
        "agents:
  root:
    model: openai/gpt-4o
    instruction: test
",
        &rc,
    )
    .await
    .expect("loads");
    let root = res.team.unwrap().agent("root").unwrap();
    let hooks = root.hooks().expect("hooks present");
    assert_eq!(hooks.session_start.0.len(), 1);
    assert_eq!(hooks.session_start.0[0].command, "global");
}

/// Go `TestLoadWithConfig_MergesAgentGlobalAndCLIHooks` (:1807): merge order
/// is agent hooks, then global, then CLI.
#[tokio::test]
async fn merges_agent_global_and_cli_hooks() {
    let mut rc = run_config_with_env(&[("OPENAI_API_KEY", "dummy")]);
    rc.config.global_hooks = Some(HooksConfig {
        session_start: ruagent_config::latest::HookDefinitions(vec![global_hook("global")]),
        pre_tool_use: ruagent_config::latest::HookMatcherConfigs(vec![HookMatcherConfig {
            matcher: "edit_file".into(),
            hooks: ruagent_config::latest::HookDefinitions(vec![global_hook("global-pre")]),
            ..Default::default()
        }]),
        ..Default::default()
    });
    rc.config.hook_session_start = vec!["cli".to_string()];
    rc.config.hook_pre_tool_use = vec!["cli-pre".to_string()];
    let res = load_bytes_with_rc(
        "global-hooks.yaml",
        "agents:
  root:
    model: openai/gpt-4o
    instruction: test
    hooks:
      session_start:
        - type: command
          command: agent
      pre_tool_use:
        - matcher: shell
          hooks:
            - type: command
              command: agent-pre
",
        &rc,
    )
    .await
    .expect("loads");
    let root = res.team.unwrap().agent("root").unwrap();
    let hooks = root.hooks().expect("hooks present");

    let start: Vec<&str> = hooks
        .session_start
        .0
        .iter()
        .map(|h| h.command.as_str())
        .collect();
    assert_eq!(start, ["agent", "global", "cli"]);

    assert_eq!(hooks.pre_tool_use.0.len(), 3);
    assert_eq!(hooks.pre_tool_use.0[0].matcher, "shell");
    assert_eq!(hooks.pre_tool_use.0[0].hooks.0[0].command, "agent-pre");
    assert_eq!(hooks.pre_tool_use.0[1].matcher, "edit_file");
    assert_eq!(hooks.pre_tool_use.0[1].hooks.0[0].command, "global-pre");
    assert_eq!(hooks.pre_tool_use.0[2].matcher, "");
    assert_eq!(hooks.pre_tool_use.0[2].hooks.0[0].command, "cli-pre");
}

/// Go `TestLoadWithConfig_WithWorkingDirDoesNotLeak` (:1272): a per-session
/// `WithWorkingDir` must be restored on the shared runtime config when Load
/// returns.
#[tokio::test]
async fn working_dir_does_not_leak() {
    let caller = tempfile::tempdir().unwrap();
    let session = tempfile::tempdir().unwrap();
    let caller_dir = caller.path().to_string_lossy().to_string();
    let mut rc = RuntimeConfig::default();
    rc.env_provider_override = Some(Arc::new(MapEnvProvider::new([("OPENAI_API_KEY", "dummy")])));
    rc.config.working_dir = caller_dir.clone();
    let data = "agents:
  root:
    model: openai/gpt-4o
    instruction: test
    toolsets:
      - type: shell
        tools: [shell]
";

    // First load with a per-session override.
    let source = new_bytes_source("t.yaml", data);
    let opts = LoadOptions::new()
        .with_provider_registry(Some(new_default_registry()))
        .with_working_dir(session.path().to_string_lossy().to_string());
    load_with_config(&Context::background(), &source, &rc, opts)
        .await
        .expect("first load");
    assert_eq!(
        rc.config.working_dir, caller_dir,
        "per-session WithWorkingDir must be restored on return"
    );

    // Second load with no override must see the caller's original dir.
    let source = new_bytes_source("t.yaml", data);
    let opts = LoadOptions::new().with_provider_registry(Some(new_default_registry()));
    load_with_config(&Context::background(), &source, &rc, opts)
        .await
        .expect("second load");
    assert_eq!(rc.config.working_dir, caller_dir);
}

/// One concurrent `Load` leg: owned source/opts, borrowed shared runtime
/// config (Go's shared `*RuntimeConfig` across `wg.Go` loads).
async fn load_shared_rc(
    source: DynSource,
    rc: &RuntimeConfig,
    opts: LoadOptions,
) -> anyhow::Result<LoadResult> {
    load_with_config(&Context::background(), &source, rc, opts).await
}

/// Go `TestLoadWithConfig_WithWorkingDirIsConcurrencySafe` (:1983): concurrent
/// loads sharing one RuntimeConfig must each build their toolsets with their
/// own session working directory, and the shared config must never mutate.
#[tokio::test]
async fn working_dir_is_concurrency_safe() {
    let caller = tempfile::tempdir().unwrap();
    let caller_dir = caller.path().to_string_lossy().to_string();
    let mut rc = RuntimeConfig::default();
    rc.env_provider_override = Some(Arc::new(MapEnvProvider::new([("OPENAI_API_KEY", "dummy")])));
    rc.config.working_dir = caller_dir.clone();

    let seen: Arc<Mutex<HashMap<String, String>>> = Arc::default();
    let creator: ToolsetCreator = Arc::new({
        let seen = seen.clone();
        move |_ctx, _toolset, _parent, run_config, agent| {
            let seen = seen.clone();
            // Hold the observed value across a scheduling point to widen the
            // window in which a competing load could clobber it.
            let observed = run_config.config.working_dir.clone();
            let agent = agent.to_string();
            async move {
                tokio::task::yield_now().await;
                seen.lock().unwrap().insert(observed, agent);
                Ok(Arc::new(MockToolSet::with_tools(vec![])) as Arc<dyn ToolSet>)
            }
            .boxed()
        }
    });
    let registry = new_toolset_registry(HashMap::from([("recorder".to_string(), creator)]));

    const LOADS: usize = 8;
    let dirs: Vec<tempfile::TempDir> = (0..LOADS).map(|_| tempfile::tempdir().unwrap()).collect();
    let data = "agents:
  root:
    model: openai/gpt-4o
    instruction: test
    toolsets:
      - type: recorder
";
    let mut loads = Vec::new();
    for dir in &dirs {
        let source = new_bytes_source("t.yaml", data);
        let opts = LoadOptions::new()
            .with_provider_registry(Some(new_default_registry()))
            .with_toolset_registry(Arc::clone(&registry))
            .with_working_dir(dir.path().to_string_lossy().to_string());
        loads.push(load_shared_rc(source, &rc, opts));
    }
    let results = futures::future::join_all(loads).await;
    for (i, r) in results.into_iter().enumerate() {
        r.unwrap_or_else(|e| panic!("load {i}: {e:?}"));
    }

    let seen = seen.lock().unwrap();
    for dir in &dirs {
        let key = dir.path().to_string_lossy().to_string();
        assert!(
            seen.contains_key(&key),
            "each session's toolsets must be built with that session's working directory; missing {key}"
        );
    }
    assert_eq!(
        rc.config.working_dir, caller_dir,
        "the shared RuntimeConfig must never be mutated"
    );
}

/// Go `TestLoadWithConfig_SharedRuntimeConfigIsConcurrencySafe` (:2049):
/// concurrent loads never write models/providers/registry back to the shared
/// runtime config.
#[tokio::test]
async fn shared_runtime_config_is_concurrency_safe() {
    let mut rc = RuntimeConfig::default();
    rc.env_provider_override = Some(Arc::new(MapEnvProvider::new([("OPENAI_API_KEY", "dummy")])));
    let data = "agents:
  root:
    model: openai/gpt-4o
    instruction: test
";
    const LOADS: usize = 8;
    let mut loads = Vec::new();
    for _ in 0..LOADS {
        let source = new_bytes_source("t.yaml", data);
        let opts = LoadOptions::new().with_provider_registry(Some(new_default_registry()));
        loads.push(load_shared_rc(source, &rc, opts));
    }
    let results = futures::future::join_all(loads).await;
    for (i, r) in results.into_iter().enumerate() {
        r.unwrap_or_else(|e| panic!("load {i}: {e:?}"));
    }
    assert!(rc.config.models.is_none());
    assert!(rc.config.providers.is_none());
    assert!(rc.provider_registry.is_none());
}

/// Go's `encConfigSource` (teamloader_test.go:2085): a config Source that also
/// implements EncryptedConfigSource, standing in for a trusted Docker URL
/// that returned the encrypted-config response header.
struct EncSource {
    name: String,
    data: Vec<u8>,
    enc: String,
}

#[async_trait]
impl Source for EncSource {
    fn name(&self) -> String {
        self.name.clone()
    }
    fn parent_dir(&self) -> String {
        String::new()
    }
    async fn read(&self, _ctx: &Context) -> ConfigloadResult<Vec<u8>> {
        Ok(self.data.clone())
    }
    fn as_encrypted_config_source(&self) -> Option<&dyn EncryptedConfigSource> {
        Some(self)
    }
}

impl EncryptedConfigSource for EncSource {
    fn encrypted_config(&self) -> String {
        self.enc.clone()
    }
}

const ENC_DATA: &str = "agents:
  root:
    model: openai/gpt-4o
    instruction: test
";

/// Go `TestLoadCapturesEncryptedConfigFromSource` (:2099).
#[tokio::test]
async fn captures_encrypted_config_from_source() {
    let src: DynSource = Arc::new(EncSource {
        name: "agent.yaml".into(),
        data: ENC_DATA.as_bytes().to_vec(),
        enc: "ENCRYPTED-FROM-HEADER".into(),
    });
    let rc = run_config_with_env(&[("OPENAI_API_KEY", "dummy")]);
    let res = load_with_config(
        &Context::background(),
        &src,
        &rc,
        LoadOptions::new().with_provider_registry(Some(new_default_registry())),
    )
    .await
    .expect("loads");
    assert_eq!(res.encrypted_config, "ENCRYPTED-FROM-HEADER");
    assert!(rc.config.encrypted_config.is_empty());
    assert!(rc.config.models.is_none());
    assert!(rc.config.providers.is_none());
    assert!(rc.provider_registry.is_none());
}

/// Go `TestLoadExplicitEncryptedConfigWins` (:2122): an explicit
/// `--encrypted-config` / env value beats the value the source discovered.
#[tokio::test]
async fn explicit_encrypted_config_wins() {
    let src: DynSource = Arc::new(EncSource {
        name: "agent.yaml".into(),
        data: ENC_DATA.as_bytes().to_vec(),
        enc: "FROM-HEADER".into(),
    });
    let mut rc = run_config_with_env(&[("OPENAI_API_KEY", "dummy")]);
    rc.config.encrypted_config = "FROM-FLAG".into();
    let res = load_with_config(
        &Context::background(),
        &src,
        &rc,
        LoadOptions::new().with_provider_registry(Some(new_default_registry())),
    )
    .await
    .expect("loads");
    assert_eq!(res.encrypted_config, "FROM-FLAG");
}

// ===========================================================================
// Capturing provider factories.
//
// Go's tests build providers through a test registry and read
// `BaseConfig().ModelConfig` off the result. The runtime `Agent` only
// exposes `Arc<dyn Provider>` (no downcast to `ModelProvider`), so these
// ports capture the resolved `ModelConfig` at the factory boundary instead
// and return a Noop provider. Deviation documented in
// docs/port/teamloader.md.
// ===========================================================================

use ruagent_config::latest::{FallbackConfig, ModelConfig};
use ruagent_core::chat::Message;
use ruagent_core::provider::{MessageStream, ModelId};
use ruagent_core::tools::Tool;
use ruagent_model::provider::contracts::{self, ModelProvider};
use ruagent_model::provider::factory::Factory;
use ruagent_platform::environment::NoEnvProvider;
use ruagent_platform::modelsdev::{Limit, Model as CatalogModel, Store, new_id};

/// Stands in for a real provider client: construction succeeds, serving
/// fails. Never invoked by the ports below.
struct NoopProvider {
    base: contracts::Config,
}

#[async_trait]
impl Provider for NoopProvider {
    fn id(&self) -> ModelId {
        ModelId::new(
            self.base.model_config.provider.clone(),
            self.base.model_config.model.clone(),
        )
    }

    async fn create_chat_completion_stream(
        &self,
        _: &Context,
        _: &[Message],
        _: &[Tool],
    ) -> ruagent_core::Result<MessageStream> {
        Err(ruagent_core::Error::Provider(
            "noop provider cannot serve completions".into(),
        ))
    }
}

impl ModelProvider for NoopProvider {
    fn base_config(&self) -> &contracts::Config {
        &self.base
    }

    fn as_any(&self) -> &dyn std::any::Any {
        self
    }
}

/// The resolved `ModelConfig`s handed to a capturing factory, in call order.
type Captured = Arc<Mutex<Vec<ModelConfig>>>;

/// Go's test factories may return `(nil, nil)`; Rust factories must return a
/// provider, so these return a [`NoopProvider`]. Tests assert on the captured
/// config and the call count, never on the returned provider.
fn capture_factory(captured: Captured) -> Factory {
    Arc::new(move |_ctx, cfg, env, opts| {
        let captured = captured.clone();
        async move {
            let model_options = ruagent_model::provider::options::apply(&opts);
            captured.lock().unwrap().push(cfg.clone());
            let base_url = cfg.base_url.clone();
            Ok(Box::new(NoopProvider {
                base: contracts::Config::new(cfg, model_options, env, base_url),
            }) as Box<dyn ModelProvider>)
        }
        .boxed()
    })
}

/// A factory that fails with a sentinel message, standing in for Go's
/// `constructed := errors.New("provider construction reached")` — reaching it
/// proves validation passed and construction was attempted.
fn failing_factory(message: &'static str) -> Factory {
    Arc::new(move |_ctx, _cfg, _env, _opts| {
        async move { Err(ruagent_core::Error::Provider(message.into())) }.boxed()
    })
}

/// Counts leaf constructions without recording the config (the auxiliary
/// model test asserts on call counts only).
fn counting_factory(calls: Arc<Mutex<usize>>) -> Factory {
    Arc::new(move |_ctx, cfg, env, opts| {
        let calls = Arc::clone(&calls);
        async move {
            *calls.lock().unwrap() += 1;
            let model_options = ruagent_model::provider::options::apply(&opts);
            Ok(Box::new(NoopProvider {
                base: contracts::Config::new(cfg, model_options, env, String::new()),
            }) as Box<dyn ModelProvider>)
        }
        .boxed()
    })
}

/// Records the base_url of every constructed model (the optional-candidates
/// test asserts only the selected candidate's endpoint).
fn base_url_factory(calls: Arc<Mutex<Vec<String>>>) -> Factory {
    Arc::new(move |_ctx, cfg, env, opts| {
        let calls = Arc::clone(&calls);
        async move {
            calls.lock().unwrap().push(cfg.base_url.clone());
            let model_options = ruagent_model::provider::options::apply(&opts);
            Ok(Box::new(NoopProvider {
                base: contracts::Config::new(cfg, model_options, env, String::new()),
            }) as Box<dyn ModelProvider>)
        }
        .boxed()
    })
}

/// Go `TestLoadWithConfigModelOverridePolicyMatrix` (:1313): overrides
/// replace the model ref but inherit the overridden model's
/// `parallel_tool_calls` policy; the built provider carries the resolved ref
/// as its name.
#[tokio::test]
async fn model_override_policy_matrix() {
    let captured: Captured = Arc::default();
    let registry = Registry::new(HashMap::from([(
        "openai".to_string(),
        capture_factory(Arc::clone(&captured)),
    )]));
    let source = new_bytes_source(
        "overrides.yaml",
        "models:
  serial:
    provider: openai
    model: original-serial
    parallel_tool_calls: false
  parallel:
    provider: openai
    model: original-parallel
    parallel_tool_calls: true
  unset:
    provider: openai
    model: original-unset
  named_nil:
    provider: openai
    model: named
agents:
  serial:
    model: serial
    instruction: test
  parallel:
    model: parallel
    instruction: test
  unset:
    model: unset
    instruction: test
  named:
    model: serial
    instruction: test
",
    );
    let rc = run_config_with_env(&[("OPENAI_API_KEY", "dummy")]);
    let opts = LoadOptions::new()
        .with_provider_registry(Some(registry))
        .with_model_overrides(vec![
            "serial=openai/replacement".to_string(),
            "parallel=openai/replacement".to_string(),
            "unset=openai/replacement".to_string(),
            "named=named_nil".to_string(),
        ]);
    let res = load_with_config(&Context::background(), &source, &rc, opts)
        .await
        .expect("loads");

    // Go: result.AgentDefaultModels.
    assert_eq!(
        res.agent_default_models,
        BTreeMap::from([
            ("serial".to_string(), "openai/replacement".to_string()),
            ("parallel".to_string(), "openai/replacement".to_string()),
            ("unset".to_string(), "openai/replacement".to_string()),
            ("named".to_string(), "named_nil".to_string()),
        ])
    );

    // Go: ElementsMatch over result.Models keys; no CLI placeholder keys.
    let keys: Vec<&str> = res.models.keys().map(String::as_str).collect();
    assert_eq!(
        keys,
        [
            "named_nil",
            "openai/replacement",
            "parallel",
            "serial",
            "unset"
        ]
    );
    assert!(!res.models.keys().any(|k| k.contains("__cli_model_")));

    // Go reads BaseConfig() off each agent's configured provider; the port
    // captures the same ModelConfig at the factory boundary. Providers build
    // in agent-declaration order (load.rs iterates cfg.agents.0).
    //
    // (name, parallel_tool_calls, provider ID):
    //   serial   → inline openai/replacement, policy false inherited
    //   parallel → inline openai/replacement, policy true inherited
    //   unset    → inline openai/replacement, no policy
    //   named    → named_nil (openai/named), no policy
    let want: [(&str, Option<bool>, &str); 4] = [
        ("openai/replacement", Some(false), "openai/replacement"),
        ("openai/replacement", Some(true), "openai/replacement"),
        ("openai/replacement", None, "openai/replacement"),
        ("named_nil", None, "openai/named"),
    ];
    let snaps = captured.lock().unwrap();
    assert_eq!(snaps.len(), want.len());
    for (snap, (name, ptc, id)) in snaps.iter().zip(want) {
        assert_eq!(snap.name, name);
        assert_eq!(snap.parallel_tool_calls, ptc);
        assert_eq!(format!("{}/{}", snap.provider, snap.model), id);
    }
    drop(snaps);

    // Go: teamCfg.Model per agent.
    let team = res.team.as_ref().unwrap();
    let want_ref: [(&str, &str); 4] = [
        ("serial", "openai/replacement"),
        ("parallel", "openai/replacement"),
        ("unset", "openai/replacement"),
        ("named", "named_nil"),
    ];
    for (agent, model_ref) in want_ref {
        assert_eq!(
            team.agent_config(agent).expect("retained config").model,
            model_ref,
            "agent {agent}"
        );
    }

    // Go: the stored (not built) configs keep their own policy.
    assert_eq!(
        res.models["openai/replacement"].parallel_tool_calls, None,
        "inline replacement carries no policy of its own"
    );
    assert_eq!(res.models["named_nil"].parallel_tool_calls, None);
}

/// Go `TestLoadPreservesModelPolicyDefaults` (:1510): `parallel_tool_calls`
/// survives load untouched — omitted stays `None`, explicit values are kept.
///
/// Deviation: Go drives `Load` with the default test provider registry and
/// reads `BaseConfig()`; the port captures at the factory boundary (same
/// shape as `model_override_policy_matrix`).
#[tokio::test]
async fn model_policy_defaults_preserved() {
    let configured = |extra: &str| {
        format!(
            "models:\n  configured:\n    provider: openai\n    model: gpt-4o{extra}agents:\n  root:\n    model: configured\n    instruction: test\n"
        )
    };
    for (name, yaml, want) in [
        ("omitted", configured("\n"), None),
        (
            "explicit true",
            configured("\n    parallel_tool_calls: true\n"),
            Some(true),
        ),
        (
            "explicit false",
            configured("\n    parallel_tool_calls: false\n"),
            Some(false),
        ),
    ] {
        let captured: Captured = Arc::default();
        let registry = Registry::new(HashMap::from([(
            "openai".to_string(),
            capture_factory(Arc::clone(&captured)),
        )]));
        let source = new_bytes_source("model.yaml", yaml.as_str());
        let rc = run_config_with_env(&[("OPENAI_API_KEY", "dummy")]);
        let opts = LoadOptions::new().with_provider_registry(Some(registry));
        let res = load_with_config(&Context::background(), &source, &rc, opts)
            .await
            .unwrap_or_else(|e| panic!("{name}: {e:?}"));
        assert!(res.team.is_some(), "{name}");
        let snaps = captured.lock().unwrap();
        assert_eq!(snaps.len(), 1, "{name}");
        assert_eq!(snaps[0].parallel_tool_calls, want, "{name}");
    }
}

/// Go `TestLoadValidatesEffectiveContextWindows` (context_window_test.go:19):
/// the load preflight rejects `provider_opts`/`context_window` declarations
/// that conflict with the effective provider, before any provider is built.
#[tokio::test]
async fn validates_effective_context_windows() {
    struct Case {
        name: &'static str,
        version: &'static str,
        provider: ProviderConfig,
        model_opts: &'static str,
        want_err: Option<&'static str>,
    }
    let cases = [
        Case {
            name: "global dmr alias",
            version: "16",
            provider: ProviderConfig {
                provider: "dmr".into(),
                ..Default::default()
            },
            model_opts: "    provider_opts:\n      context_size: 8192\n",
            // Valid: construction reaches the dmr factory sentinel.
            want_err: None,
        },
        Case {
            name: "migrated non-dmr",
            version: "15",
            provider: ProviderConfig {
                provider: "openai".into(),
                base_url: "https://provider.example.test/v1".into(),
                ..Default::default()
            },
            model_opts: "    provider_opts:\n      context_size: 8192\n",
            want_err: Some("context_size is only used by the dmr provider"),
        },
        Case {
            name: "inherited dmr conflict",
            version: "16",
            provider: ProviderConfig {
                provider: "dmr".into(),
                provider_opts: BTreeMap::from([(
                    "context_size".to_string(),
                    serde_json::json!(8192),
                )]),
                ..Default::default()
            },
            model_opts: "    context_window: 4096\n",
            want_err: Some(
                "context_window 4096 conflicts with providers.local.provider_opts.context_size 8192",
            ),
        },
        Case {
            name: "inherited non-dmr",
            version: "16",
            provider: ProviderConfig {
                provider: "openai".into(),
                base_url: "https://provider.example.test/v1".into(),
                provider_opts: BTreeMap::from([(
                    "context_size".to_string(),
                    serde_json::json!(8192),
                )]),
                ..Default::default()
            },
            model_opts: "",
            want_err: Some("context_size is only used by the dmr provider"),
        },
    ];
    for case in cases {
        let data = format!(
            "version: \"{}\"\nmodels:\n  m:\n    provider: local\n    model: custom\n{}agents:\n  root:\n    model: m\n    instruction: test\n",
            case.version, case.model_opts
        );
        let registry = Registry::new(HashMap::from([(
            "dmr".to_string(),
            failing_factory("provider construction reached"),
        )]));
        let mut rc = run_config_with_env(&[("OPENAI_API_KEY", "test")]);
        rc.config.providers = Some(BTreeMap::from([("local".to_string(), case.provider)]));
        rc.models_dev_store_override = Some(Arc::new(Store::new()));
        let opts = LoadOptions::new()
            .with_provider_registry(Some(registry))
            .with_config_versions(Some(legacy::register));
        let source = new_bytes_source("context-window.yaml", data.as_str());
        let err = load_with_config(&Context::background(), &source, &rc, opts)
            .await
            .err()
            .unwrap_or_else(|| panic!("{}: expected an error", case.name));
        match case.want_err {
            Some(needle) => assert!(chain_contains(&err, needle), "{}: {err:?}", case.name),
            None => assert!(
                chain_contains(&err, "provider construction reached"),
                "{}: {err:?}",
                case.name
            ),
        }
    }
}

/// Go `TestLoadValidatesInlineCompactionContextWindows` (:43): inline
/// compaction model declarations (agent-, model- or provider-level) are
/// validated at load time; an unused provider is not validated.
#[tokio::test]
async fn validates_inline_compaction_context_windows() {
    struct Case {
        name: &'static str,
        provider: &'static str,
        model_extra: &'static str,
        agent_extra: &'static str,
        provider_compaction: &'static str,
        want_err: Option<&'static str>,
    }
    const ERR: &str = "agents.root.compaction_model: providers.local.provider_opts.context_size is only used by the dmr provider";
    let cases = [
        Case {
            name: "agent inline non-dmr",
            provider: "openai",
            model_extra: "",
            agent_extra: "    compaction_model: local/summary\n",
            provider_compaction: "",
            want_err: Some(ERR),
        },
        Case {
            name: "model inline non-dmr",
            provider: "openai",
            model_extra: "    compaction_model: local/summary\n",
            agent_extra: "",
            provider_compaction: "",
            want_err: Some(ERR),
        },
        Case {
            name: "provider inline non-dmr",
            provider: "openai",
            model_extra: "",
            agent_extra: "",
            provider_compaction: "local/summary",
            want_err: Some(ERR),
        },
        Case {
            name: "inline dmr is valid",
            provider: "dmr",
            model_extra: "",
            agent_extra: "    compaction_model: local/summary\n",
            provider_compaction: "",
            want_err: None,
        },
        Case {
            name: "unused provider is not validated",
            provider: "openai",
            model_extra: "",
            agent_extra: "    compaction_model: dmr/summary\n",
            provider_compaction: "",
            want_err: None,
        },
    ];
    for case in cases {
        let data = format!(
            "version: \"16\"\nmodels:\n  m:\n    provider: primary\n    model: custom\n{}agents:\n  root:\n    model: m\n    instruction: test\n{}",
            case.model_extra, case.agent_extra
        );
        let registry = Registry::new(HashMap::from([(
            "dmr".to_string(),
            failing_factory("provider construction reached"),
        )]));
        let mut rc = RuntimeConfig::default();
        rc.env_provider_override = Some(Arc::new(NoEnvProvider::new()));
        rc.models_dev_store_override = Some(Arc::new(Store::new()));
        rc.config.providers = Some(BTreeMap::from([
            (
                "primary".to_string(),
                ProviderConfig {
                    provider: "dmr".into(),
                    compaction_model: case.provider_compaction.into(),
                    ..Default::default()
                },
            ),
            (
                "local".to_string(),
                ProviderConfig {
                    provider: case.provider.into(),
                    base_url: "https://provider.example.test/v1".into(),
                    provider_opts: BTreeMap::from([(
                        "context_size".to_string(),
                        serde_json::json!(8192),
                    )]),
                    ..Default::default()
                },
            ),
        ]));
        let opts = LoadOptions::new().with_provider_registry(Some(registry));
        let source = new_bytes_source("inline-context-window.yaml", data.as_str());
        let err = load_with_config(&Context::background(), &source, &rc, opts)
            .await
            .err()
            .unwrap_or_else(|| panic!("{}: expected an error", case.name));
        match case.want_err {
            Some(needle) => {
                assert!(chain_contains(&err, needle), "{}: {err:?}", case.name);
                // Go: NotErrorIs(constructed) — invalid inline defaults must
                // fail before any provider is built.
                assert!(
                    !chain_contains(&err, "provider construction reached"),
                    "{}: {err:?}",
                    case.name
                );
            }
            None => assert!(
                chain_contains(&err, "provider construction reached"),
                "{}: {err:?}",
                case.name
            ),
        }
    }
}

// Go `TestLoadValidatesEnvironmentModelContextWindowCap` (:104) — NOT
// PORTED YET.
//
// Go's pipeline cap check skips models whose name carries env refs
// (context_window_cap.go:28 — Rust mirrors this), so the
// "context_window 200000 exceeds the context window of openai/gpt-4o"
// error only fires at Go's factory boundary: `createDirectProvider`
// (factory.go:124) expands `${env.MODEL}` and validates the cap before
// calling the leaf factory. ruagent-model's `create_direct_provider` has no
// such check yet (validation lives only at the router boundary,
// factory.rs:147); the model port ledger already defers the factory-
// construction integration rows until the `Registry::New` pipeline lands
// (docs/port/model.md, `provider/context_window.go` row). The gap belongs
// to ruagent-model, outside this slice — revisit when it lands.

/// Go `TestLoadContextWindowOptionalCandidates` (:229): first_available
/// candidates whose environment refs do not resolve stay unavailable; only
/// the selected candidate is constructed, with its own base_url.
///
/// Deviation: Go's factory builds a real `openai.NewClient` after asserting
/// the base_url; the port records the base_url and returns a Noop.
#[tokio::test]
async fn context_window_optional_candidates() {
    for (name, remote) in [
        (
            "model endpoint",
            "    provider: openai\n    model: custom\n    base_url: ${REMOTE_URL}\n",
        ),
        (
            "inherited endpoint",
            "    provider: remote\n    model: custom\n",
        ),
        (
            "model identity",
            "    provider: openai\n    model: ${REMOTE_MODEL}\n    base_url: http://remote.test/v1\n",
        ),
    ] {
        let data = format!(
            "version: \"16\"\nmodels:\n  pick:\n    first_available: [remote, local]\n  remote:\n{}    context_window: 8192\n  local:\n    provider: openai\n    model: custom\n    base_url: http://local.test/v1\n    context_window: 8192\nagents:\n  root:\n    model: pick\n    instruction: test\n",
            remote
        );
        let calls: Arc<Mutex<Vec<String>>> = Arc::default();
        let registry = Registry::new(HashMap::from([(
            "openai".to_string(),
            base_url_factory(Arc::clone(&calls)),
        )]));
        let mut rc = run_config_with_env(&[("OPENAI_API_KEY", "test")]);
        rc.config.providers = Some(BTreeMap::from([(
            "remote".to_string(),
            ProviderConfig {
                provider: "openai".into(),
                base_url: "${REMOTE_URL}".into(),
                ..Default::default()
            },
        )]));
        rc.models_dev_store_override = Some(Arc::new(Store::new()));
        let opts = LoadOptions::new().with_provider_registry(Some(registry));
        let source = new_bytes_source("optional-context-window.yaml", data.as_str());
        let res = load_with_config(&Context::background(), &source, &rc, opts)
            .await
            .unwrap_or_else(|e| panic!("{name}: {e:?}"));
        assert!(res.team.is_some(), "{name}");
        let calls = calls.lock().unwrap();
        assert_eq!(
            calls.len(),
            1,
            "{name}: only the selected candidate should be constructed"
        );
        assert_eq!(calls[0], "http://local.test/v1", "{name}");
    }
}

/// Go `TestAuxiliaryModelContextWindowValidation` (context_window_test.go:139)
/// drives the staged `get_*_for_agent` seams directly.
///
/// Ported: the "unused auxiliary is not traversed" declaration for all three
/// kinds — references on an auxiliary model are not recursively constructed
/// (one leaf factory call, no error).
///
/// Skipped: the six "inline legacy default" / "named over cap" subtests. Go
/// validates context-window declarations inside `createDirectProvider`
/// (factory.go:124); ruagent-model validates only at the router boundary
/// (`new_with_models`, factory.rs:147) — `create_direct_provider` has no
/// such check, so the sibling-construction leg has nothing to assert yet.
/// The Load-level path is covered by the pipeline preflight (`resolve_models`
/// → `validate_context_windows` / `validate_context_window_caps`); the
/// factory-boundary gap belongs to ruagent-model, outside this slice.
#[tokio::test]
async fn auxiliary_models_unused_references_not_traversed() {
    for kind in ["fallback", "title", "compaction"] {
        let calls: Arc<Mutex<usize>> = Arc::default();
        let registry = Registry::new(HashMap::from([
            ("openai".to_string(), counting_factory(Arc::clone(&calls))),
            ("dmr".to_string(), counting_factory(Arc::clone(&calls))),
        ]));

        let mut primary = ModelConfig {
            provider: "dmr".into(),
            model: "main".into(),
            ..Default::default()
        };
        if kind == "title" {
            primary.title_model = "aux".into();
        }
        let mut agent = AgentConfig {
            name: "root".into(),
            model: "primary".into(),
            ..Default::default()
        };
        match kind {
            "fallback" => {
                agent.fallback = Some(FallbackConfig {
                    models: vec!["aux".to_string()],
                    ..Default::default()
                });
            }
            "compaction" => agent.compaction_model = "aux".into(),
            _ => {}
        }
        // `Config` carries a private field, so it is built via Default +
        // assignment rather than a struct literal.
        let mut cfg = Config::default();
        cfg.models = BTreeMap::from([
            ("primary".to_string(), primary),
            (
                "aux".to_string(),
                ModelConfig {
                    provider: "dmr".into(),
                    model: "unused".into(),
                    title_model: "local/invalid".into(),
                    compaction_model: "local/invalid".into(),
                    ..Default::default()
                },
            ),
        ]);
        cfg.providers = BTreeMap::from([(
            "local".to_string(),
            ProviderConfig {
                provider: "openai".into(),
                provider_opts: BTreeMap::from([(
                    "context_size".to_string(),
                    serde_json::json!(8192),
                )]),
                ..Default::default()
            },
        )]);
        let mut rc = RuntimeConfig::default();
        rc.env_provider_override = Some(Arc::new(MapEnvProvider::new([
            ("MODEL", "gpt-4o"),
            ("OPENAI_API_KEY", "test"),
        ])));
        rc.models_dev_store_override = Some(Arc::new(Store::new().with_model(
            new_id("openai", "gpt-4o"),
            CatalogModel {
                limit: Limit {
                    context: 128000,
                    ..Default::default()
                },
                ..Default::default()
            },
        )));

        let built = match kind {
            "fallback" => get_fallback_models_for_agent(
                &Context::background(),
                &cfg,
                &agent,
                &rc,
                &registry,
                &[],
            )
            .await
            .map(|models| models.len()),
            "title" => {
                get_title_model_for_agent(&Context::background(), &cfg, &agent, &rc, &registry, &[])
                    .await
                    .map(|model| usize::from(model.is_some()))
            }
            _ => get_compaction_model_for_agent(
                &Context::background(),
                &cfg,
                &agent,
                &rc,
                &registry,
                &[],
            )
            .await
            .map(|model| usize::from(model.is_some())),
        };
        assert_eq!(built.expect(kind), 1, "{kind}");
        assert_eq!(
            *calls.lock().unwrap(),
            1,
            "{kind}: references on an auxiliary model are not recursively constructed"
        );
    }
}

/// Go `TestLoadWithConfig_AppliesUserConfigAnthropicSpeed`
/// (anthropic_speed_test.go:26): provider-level `provider_opts.speed` applies
/// to every anthropic model a load resolves — by custom provider name, by
/// built-in name, to named and inline refs — with model-level opts winning
/// and `default_model` feeding `auto`.
///
/// Deviation: Go reads the speed off the built client's BaseConfig; the port
/// captures the resolved ModelConfig at the factory boundary.
#[tokio::test]
async fn applies_user_config_anthropic_speed() {
    fn speed_provider(speed: &str) -> ProviderConfig {
        ProviderConfig {
            provider: "anthropic".into(),
            provider_opts: BTreeMap::from([("speed".to_string(), serde_json::json!(speed))]),
            ..Default::default()
        }
    }
    let auto_agent = "agents:\n  root:\n    model: auto\n    instruction: test\n";
    let direct_agent =
        "agents:\n  root:\n    model: anthropic/claude-opus-5-5\n    instruction: test\n";
    let named_agent = "models:\n  m:\n    provider: anthropic\n    model: claude-opus-5-5\nagents:\n  root:\n    model: m\n    instruction: test\n";
    let standard_agent = "models:\n  m:\n    provider: anthropic\n    model: claude-opus-5-5\n    provider_opts:\n      speed: standard\nagents:\n  root:\n    model: m\n    instruction: test\n";

    struct Case {
        name: &'static str,
        agent: &'static str,
        providers: BTreeMap<String, ProviderConfig>,
        default_model: Option<ModelConfig>,
        overrides: Vec<String>,
        want: &'static str,
    }
    let cases = vec![
        Case {
            name: "custom provider selected with --model",
            agent: auto_agent,
            providers: BTreeMap::from([("fast-claude".to_string(), speed_provider("fast"))]),
            default_model: None,
            overrides: vec!["fast-claude/claude-opus-5-5".to_string()],
            want: "fast",
        },
        Case {
            name: "built-in provider name applies to provider/model refs",
            agent: direct_agent,
            providers: BTreeMap::from([("anthropic".to_string(), speed_provider("fast"))]),
            default_model: None,
            overrides: vec![],
            want: "fast",
        },
        Case {
            name: "built-in provider name applies to named models",
            agent: named_agent,
            providers: BTreeMap::from([("anthropic".to_string(), speed_provider("fast"))]),
            default_model: None,
            overrides: vec![],
            want: "fast",
        },
        Case {
            name: "model-level standard overrides the global fast",
            agent: standard_agent,
            providers: BTreeMap::from([("anthropic".to_string(), speed_provider("fast"))]),
            default_model: None,
            overrides: vec![],
            want: "standard",
        },
        Case {
            name: "default_model applies to auto",
            agent: auto_agent,
            providers: BTreeMap::new(),
            default_model: Some(ModelConfig {
                provider: "anthropic".into(),
                model: "claude-opus-5-5".into(),
                provider_opts: BTreeMap::from([("speed".to_string(), serde_json::json!("fast"))]),
                ..Default::default()
            }),
            overrides: vec![],
            want: "fast",
        },
    ];
    for case in cases {
        let captured: Captured = Arc::default();
        let registry = Registry::new(HashMap::from([(
            "anthropic".to_string(),
            capture_factory(Arc::clone(&captured)),
        )]));
        let mut rc = run_config_with_env(&[("ANTHROPIC_API_KEY", "test-key")]);
        rc.models_dev_store_override = Some(Arc::new(Store::new()));
        if !case.providers.is_empty() {
            rc.config.providers = Some(case.providers);
        }
        rc.config.default_model = case.default_model;
        let mut opts = LoadOptions::new().with_provider_registry(Some(registry));
        if !case.overrides.is_empty() {
            opts = opts.with_model_overrides(case.overrides);
        }
        let source = new_bytes_source("agent.yaml", case.agent);
        let res = load_with_config(&Context::background(), &source, &rc, opts)
            .await
            .unwrap_or_else(|e| panic!("{}: {e:?}", case.name));
        assert!(res.team.is_some(), "{}", case.name);
        let snaps = captured.lock().unwrap();
        assert_eq!(snaps.len(), 1, "{}", case.name);
        let snap = &snaps[0];
        assert_eq!(snap.provider, "anthropic", "{}", case.name);
        assert_eq!(
            snap.provider_opts.get("speed"),
            Some(&serde_json::json!(case.want)),
            "{}",
            case.name
        );
    }
}

/// Go `TestLoadWithConfig_RejectsInvalidUserConfigAnthropicSpeed` (:63): an
/// invalid `speed` fails at anthropic client construction (the real default
/// registry validates it there).
///
/// Deviation: Go additionally asserts the default_model subtest's error is
/// an `*config.AutoModelFallbackError`; that error type is not ported
/// (TODO loader.rs:1222), so only the message is asserted.
#[tokio::test]
async fn rejects_invalid_user_config_anthropic_speed() {
    async fn assert_speed_rejected(
        name: &str,
        agent: &str,
        rc: RuntimeConfig,
        overrides: Vec<String>,
    ) {
        let mut opts = LoadOptions::new().with_provider_registry(Some(new_default_registry()));
        if !overrides.is_empty() {
            opts = opts.with_model_overrides(overrides);
        }
        let source = new_bytes_source("agent.yaml", agent);
        let err = load_with_config(&Context::background(), &source, &rc, opts)
            .await
            .err()
            .unwrap_or_else(|| panic!("{name}: expected rejection"));
        assert!(
            chain_contains(&err, "anthropic: speed must be fast or standard"),
            "{name}: {err:?}"
        );
    }

    let invalid_turbo = || ProviderConfig {
        provider: "anthropic".into(),
        provider_opts: BTreeMap::from([("speed".to_string(), serde_json::json!("turbo"))]),
        ..Default::default()
    };
    let rc_with = |providers: Option<BTreeMap<String, ProviderConfig>>,
                   default_model: Option<ModelConfig>| {
        let mut rc = run_config_with_env(&[("ANTHROPIC_API_KEY", "test-key")]);
        rc.models_dev_store_override = Some(Arc::new(Store::new()));
        rc.config.providers = providers;
        rc.config.default_model = default_model;
        rc
    };

    // Built-in provider name.
    assert_speed_rejected(
        "built-in provider name",
        "agents:\n  root:\n    model: anthropic/claude-opus-5-5\n    instruction: test\n",
        rc_with(
            Some(BTreeMap::from([("anthropic".to_string(), invalid_turbo())])),
            None,
        ),
        vec![],
    )
    .await;

    // Custom provider name, selected with --model.
    assert_speed_rejected(
        "custom provider name",
        "agents:\n  root:\n    model: auto\n    instruction: test\n",
        rc_with(
            Some(BTreeMap::from([(
                "fast-claude".to_string(),
                invalid_turbo(),
            )])),
            None,
        ),
        vec!["fast-claude/claude-opus-5-5".to_string()],
    )
    .await;

    // default_model feeding auto.
    assert_speed_rejected(
        "default_model",
        "agents:\n  root:\n    model: auto\n    instruction: test\n",
        rc_with(
            None,
            Some(ModelConfig {
                provider: "anthropic".into(),
                model: "claude-opus-5-5".into(),
                provider_opts: BTreeMap::from([("speed".to_string(), serde_json::json!("turbo"))]),
                ..Default::default()
            }),
        ),
        vec![],
    )
    .await;
}

/// Go `TestConfigVersionsAndExternalInheritance` (config_versions_test.go:11),
/// external=false half: the config-versions opt is replace-on-set — unset and
/// explicit nil both reject legacy `version: '2'`; setting the legacy
/// registrar toggles it, and a later `nil` resets it back.
///
/// Skipped: the external=true half — external agent references
/// (`sub_agents: [child:example/child]`) need the source resolver + external
/// agent loading owned by qw-e3's slice. Go's `Dispose()` cleanup has no
/// Rust counterpart (LoadResult owns no dispose handle).
#[tokio::test]
async fn config_versions_matrix() {
    const AGENT: &str =
        "agents:\n  root:\n    model: anthropic/test-model\n    instruction: hello\n";
    for (name, want_legacy) in [
        ("default", false),
        ("nil", false),
        ("legacy", true),
        ("reset", false),
        ("enable", true),
    ] {
        let mut opts = LoadOptions::new().with_provider_registry(Some(new_default_registry()));
        match name {
            "default" => {}
            "nil" => opts = opts.with_config_versions(None),
            "legacy" => opts = opts.with_config_versions(Some(legacy::register)),
            "reset" => {
                opts = opts
                    .with_config_versions(Some(legacy::register))
                    .with_config_versions(None)
            }
            "enable" => {
                opts = opts
                    .with_config_versions(None)
                    .with_config_versions(Some(legacy::register))
            }
            _ => unreachable!(),
        }
        let mut rc =
            run_config_with_env(&[("ANTHROPIC_API_KEY", "dummy"), ("OPENAI_API_KEY", "dummy")]);
        rc.models_dev_store_override = Some(Arc::new(Store::new()));
        let source = new_bytes_source("root.yaml", format!("version: '2'\n{AGENT}").as_str());
        match want_legacy {
            true => {
                let res = load_with_config(&Context::background(), &source, &rc, opts)
                    .await
                    .unwrap_or_else(|e| panic!("{name}: {e:?}"));
                assert!(res.team.is_some(), "{name}");
            }
            false => {
                let err = load_with_config(&Context::background(), &source, &rc, opts)
                    .await
                    .err()
                    .unwrap_or_else(|| panic!("{name}: expected rejection"));
                assert!(
                    chain_contains(&err, "unsupported config version: 2"),
                    "{name}: {err:?}"
                );
            }
        }
    }
}

// ===========================================================================
// 1:1 ports of the docker-agent `pkg/teamloader` workspace tests
// (workspace_test.go, workspace_graph_test.go, workspace_disposal_test.go,
// workspace_recovery_test.go). Deferred halves (docs/port/teamloader.md):
// skills toolsets (`PreservesToolAndSkillFilters`,
// `InitialSkillsDefaultToProcessDirectory`, `RejectsForkToolCreationWarnings`,
// the fork half of the disposal test, the "fork warning" rollback subtest),
// `RejectsPostLoadToolChanges` (Rust `Agent` is immutable — there is no
// post-load mutation to invalidate) and the "code mode" recovery subtest
// (`codemode.Wrap` not ported).
// ===========================================================================

use std::any::{Any, TypeId};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

use ruagent_config::GoDuration;
use ruagent_core::Result;
use ruagent_core::tools::{NoopRuntime, ToolAnnotations, ToolCall, ToolCallResult, as_cap};
use ruagent_tools::builtin::filesystem::FilesystemToolSet;
use ruagent_tools::capabilities::{Closer, Restartable, StartReporter, Startable};
use ruagent_tools::graph;

/// Go `filesystem.Creator` (builtin/filesystem/creator.go): the YAML
/// declaration plus the runtime config's working dir build the set.
fn filesystem_creator() -> ToolsetCreator {
    Arc::new(|_ctx, toolset, _parent_dir, run_config, _agent_name| {
        let toolset = toolset.clone();
        let working_dir = run_config.working_dir.clone();
        Box::pin(async move {
            match FilesystemToolSet::new_from_config(&toolset, &working_dir) {
                Ok(ts) => Ok(ts as Arc<dyn ToolSet>),
                Err(e) => Err(Error::Other(anyhow::anyhow!(e))),
            }
        })
    })
}

/// Go `workspaceResource` (workspace_disposal_test.go:19): a toolset whose
/// Close counts calls.
struct ResourceFixture {
    closes: AtomicUsize,
}

#[async_trait]
impl ToolSet for ResourceFixture {
    async fn tools(&self, _ctx: &Context) -> Result<Vec<Tool>> {
        Ok(Vec::new())
    }
    fn provide(self: Arc<Self>, cap: TypeId) -> Option<Box<dyn Any + Send + Sync>> {
        ruagent_tools::provide_caps!(self, cap, dyn Closer)
    }
}

#[async_trait]
impl Closer for ResourceFixture {
    async fn close(&self) -> Result<()> {
        self.closes.fetch_add(1, Ordering::SeqCst);
        Ok(())
    }
}

/// Go `workspaceFilesystem` (workspace_disposal_test.go:36): counts Close
/// and delegates to the inner filesystem toolset. Opaque to disposal
/// traversal (no `unwrap_toolset`), mirroring Go's embedded non-Unwrapper
/// struct — the counter sees exactly the wrapper's own close.
struct CountingFilesystem {
    inner: Arc<FilesystemToolSet>,
    closes: AtomicUsize,
}

#[async_trait]
impl ToolSet for CountingFilesystem {
    async fn tools(&self, ctx: &Context) -> Result<Vec<Tool>> {
        self.inner.tools(ctx).await
    }
    fn provide(self: Arc<Self>, cap: TypeId) -> Option<Box<dyn Any + Send + Sync>> {
        ruagent_tools::provide_caps!(self, cap, dyn Closer)
    }
}

#[async_trait]
impl Closer for CountingFilesystem {
    async fn close(&self) -> Result<()> {
        self.closes.fetch_add(1, Ordering::SeqCst);
        self.inner.close().await
    }
}

/// Go `workspaceRecoveringTool` (workspace_recovery_test.go:12): a
/// Startable + StartReporter + Restartable toolset counting starts and
/// restarts; `healthy` is the reported started state.
#[derive(Default)]
struct RecoveringToolSet {
    healthy: AtomicBool,
    starts: AtomicUsize,
    restarts: AtomicUsize,
}

#[async_trait]
impl ToolSet for RecoveringToolSet {
    async fn tools(&self, _ctx: &Context) -> Result<Vec<Tool>> {
        Ok(vec![Tool {
            name: "recovering".into(),
            annotations: ToolAnnotations {
                read_only_hint: Some(true),
                ..Default::default()
            },
            ..Default::default()
        }])
    }
    fn provide(self: Arc<Self>, cap: TypeId) -> Option<Box<dyn Any + Send + Sync>> {
        ruagent_tools::provide_caps!(self, cap, dyn Startable, dyn StartReporter, dyn Restartable)
    }
}

#[async_trait]
impl Startable for RecoveringToolSet {
    async fn start(&self, _ctx: &Context) -> Result<()> {
        self.starts.fetch_add(1, Ordering::SeqCst);
        self.healthy.store(true, Ordering::SeqCst);
        Ok(())
    }
    async fn stop(&self, _ctx: &Context) -> Result<()> {
        self.healthy.store(false, Ordering::SeqCst);
        Ok(())
    }
}

#[async_trait]
impl StartReporter for RecoveringToolSet {
    async fn is_started(&self) -> bool {
        self.healthy.load(Ordering::SeqCst)
    }
}

#[async_trait]
impl Restartable for RecoveringToolSet {
    async fn restart(&self, _ctx: &Context) -> Result<()> {
        self.restarts.fetch_add(1, Ordering::SeqCst);
        self.healthy.store(true, Ordering::SeqCst);
        Ok(())
    }
}

/// Go `callWorkspaceTool` (workspace_test.go:224): list the agent's tools,
/// find `name` and call it with the JSON args.
async fn call_workspace_tool(a: &Agent, name: &str, args_json: &str) -> ToolCallResult {
    let ctx = Context::background();
    let listed = a.tools(&ctx).await.expect("tools list");
    let tool = listed
        .iter()
        .find(|t| t.name == name)
        .unwrap_or_else(|| panic!("missing tool {name}"));
    let handler = tool.handler.clone().expect("tool has a handler");
    handler
        .call(
            &ctx,
            &ToolCall::function("1", name, args_json),
            &NoopRuntime,
        )
        .await
        .expect("call ok")
}

/// Go `TestWorkspaceLoaderRebindsEveryAgent` (workspace_graph_test.go:12).
#[tokio::test]
async fn workspace_loader_rebinds_every_agent() {
    let yaml = "agents:
  root:
    model: openai/gpt-4o
    instruction: root instruction
    sub_agents: [worker]
    hooks:
      before_agent_run:
        - type: command
          command: 'echo {}'
    routing:
      allowed_agents: [worker, target]
      default_agent: worker
  worker:
    model: openai/gpt-4o-mini
    instruction: worker instruction
    handoffs: [target]
  target:
    model: openai/gpt-4o
    instruction: target instruction
    force_handoff: final
  final:
    model: openai/gpt-4o
    instruction: final instruction
";
    let source = new_bytes_source("graph.yaml", yaml);
    let rc = run_config_with_env(&[("OPENAI_API_KEY", "dummy")]);
    let opts = LoadOptions::new().with_provider_registry(Some(new_default_registry()));
    let res = load_with_config(&Context::background(), &source, &rc, opts)
        .await
        .expect("loads");
    let tm = res.team.unwrap();
    let dir = tempfile::tempdir().unwrap();
    let workspace = tm
        .for_working_dir(
            &Context::background(),
            dir.path().to_string_lossy().to_string(),
        )
        .await
        .expect("rebinds");
    let root = workspace.agent("root").unwrap();
    let worker = workspace.agent("worker").unwrap();
    let target = workspace.agent("target").unwrap();
    let root_subs = root.sub_agents();
    assert_eq!(root_subs.len(), 1);
    assert!(Arc::ptr_eq(&worker, &root_subs[0]));
    let worker_handoffs = worker.handoffs();
    assert_eq!(worker_handoffs.len(), 1);
    assert!(Arc::ptr_eq(&target, &worker_handoffs[0]));
    let final_ = workspace.agent("final").unwrap();
    assert!(Arc::ptr_eq(&final_, &target.force_handoff().unwrap()));
    assert_eq!(
        root.routing().allowed_agents,
        vec!["worker", "target"],
        "routing survives the rebind"
    );
    for name in workspace.agent_names() {
        let original = tm.agent(&name).unwrap();
        let rebuilt = workspace.agent(&name).unwrap();
        assert!(
            !Arc::ptr_eq(&original, &rebuilt),
            "{name}: rebuilt is a new agent"
        );
        assert_eq!(original.instruction(), rebuilt.instruction(), "{name}");
        // Go counts provider builds through a wrapped registry factory; the
        // ptr-equality on the shared model handles is the stronger check.
        assert!(
            Arc::ptr_eq(&original.model().unwrap(), &rebuilt.model().unwrap()),
            "{name}: workspace copies must not rebuild provider clients"
        );
    }
}

/// Go `TestWorkspaceIsolatesShellFilesystemAndReusesModels`
/// (workspace_test.go:31). Go counts provider builds through a wrapped
/// registry factory (`modelBuilds == 1`); the ptr-equality on the shared
/// model handles below is the stronger, counter-free equivalent.
#[tokio::test]
async fn workspace_isolates_shell_filesystem_and_reuses_models() {
    let original_dir = tempfile::tempdir().unwrap();
    let workspace_dir = tempfile::tempdir().unwrap();
    let nested_dir = tempfile::tempdir().unwrap();
    let yaml = "runtime:
  stream_idle_timeout: 37s
agents:
  root:
    model: openai/gpt-4o
    instruction: test
    toolsets:
      - type: shell
      - type: filesystem
";
    let creators = HashMap::from([
        ("shell".to_string(), crate::testutil::shell_creator()),
        ("filesystem".to_string(), filesystem_creator()),
    ]);
    let mut rc = run_config_with_env(&[("OPENAI_API_KEY", "dummy")]);
    rc.config.working_dir = original_dir.path().to_string_lossy().to_string();
    let opts = LoadOptions::new()
        .with_provider_registry(Some(new_default_registry()))
        .with_toolset_registry(new_toolset_registry(creators));
    let res = load_with_config(
        &Context::background(),
        &new_bytes_source("workspace.yaml", yaml),
        &rc,
        opts,
    )
    .await
    .expect("loads");
    let tm = res.team.unwrap();
    let original = tm.default_agent().unwrap();
    let workspace = tm
        .for_working_dir(
            &Context::background(),
            workspace_dir.path().to_string_lossy().to_string(),
        )
        .await
        .expect("workspace rebinds");
    let rebuilt = workspace.default_agent().unwrap();
    let nested = rebuilt
        .clone()
        .for_working_dir(
            &Context::background(),
            nested_dir.path().to_string_lossy().to_string(),
        )
        .await
        .expect("nested rebinds");

    for a in [&original, &rebuilt, &nested] {
        let sit = a.stream_idle_timeout().expect("stream idle timeout set");
        assert_eq!(sit.0, GoDuration::from_secs(37));
    }
    let original_model = original.model().unwrap();
    let rebuilt_model = rebuilt.model().unwrap();
    let nested_model = nested.model().unwrap();
    assert!(Arc::ptr_eq(&original_model, &rebuilt_model));
    assert!(Arc::ptr_eq(&rebuilt_model, &nested_model));
    // The shared runtime config keeps the caller's working dir.
    assert_eq!(
        rc.config.working_dir,
        original_dir.path().to_string_lossy().to_string()
    );

    for (a, dir) in [
        (original.clone(), original_dir.path()),
        (rebuilt.clone(), workspace_dir.path()),
        (nested.clone(), nested_dir.path()),
    ] {
        let r = call_workspace_tool(&a, "shell", r#"{"cmd": "echo shell > shell.txt"}"#).await;
        assert!(!r.is_error, "{}", r.output);
        // Go writes `a.Name()` as the file content.
        let r = call_workspace_tool(
            &a,
            "write_file",
            &format!(r#"{{"path": "filesystem.txt", "content": "{}"}}"#, a.name()),
        )
        .await;
        assert!(!r.is_error, "{}", r.output);
        let shell_content = std::fs::read_to_string(dir.join("shell.txt")).expect("shell.txt");
        assert!(shell_content.contains("shell"), "{shell_content}");
        let fs_content =
            std::fs::read_to_string(dir.join("filesystem.txt")).expect("filesystem.txt");
        assert_eq!(fs_content, a.name());
    }

    // Go compares `ToolSets()` index-wise with NotSame; Rust has no plain
    // toolsets getter, so the (toolsets ++ owned) list is compared — the
    // duplicate owners make it twice as long, still index-aligned.
    let original_tools = original.disposable_tool_sets();
    let copy_tools = rebuilt.disposable_tool_sets();
    assert_eq!(original_tools.len(), copy_tools.len());
    for (i, (o, c)) in original_tools.iter().zip(&copy_tools).enumerate() {
        assert!(
            !Arc::ptr_eq(o, c),
            "toolset {i} must be rebuilt per workspace, not shared"
        );
    }

    // Go t.Cleanup (LIFO): nested, workspace, then the original team stop.
    nested
        .stop_tool_sets(&Context::background().without_cancel())
        .await
        .expect("nested stops");
    workspace
        .stop_tool_sets(&Context::background().without_cancel())
        .await
        .expect("workspace team stops");
    tm.stop_tool_sets(&Context::background().without_cancel())
        .await
        .expect("original team stops");
}

/// Go `TestWorkspaceRejectsToolCreationWarnings` (workspace_test.go:171):
/// the initial load permits tool creation warnings, the workspace rebuild
/// rejects them.
#[tokio::test]
async fn workspace_rejects_tool_creation_warnings() {
    let yaml = "agents:
  root:
    model: openai/gpt-4o
    instruction: test
    toolsets:
      - type: broken
";
    let broken: ToolsetCreator =
        Arc::new(|_ctx, _toolset, _parent_dir, _run_config, _agent_name| {
            Box::pin(async {
                Err(Error::Other(anyhow::anyhow!(
                    "cannot create workspace tool"
                )))
            })
        });
    let registry = new_toolset_registry(HashMap::from([("broken".to_string(), broken)]));
    let rc = run_config_with_env(&[("OPENAI_API_KEY", "dummy")]);
    let opts = LoadOptions::new()
        .with_provider_registry(Some(new_default_registry()))
        .with_toolset_registry(registry);
    let res = load_with_config(
        &Context::background(),
        &new_bytes_source("warning.yaml", yaml),
        &rc,
        opts,
    )
    .await
    .expect("initial load still permits tool creation warnings");
    let tm = res.team.unwrap();
    let a = tm.default_agent().unwrap();
    assert!(!a.drain_warnings().is_empty());
    let dir = tempfile::tempdir().unwrap();
    let err = tm
        .for_working_dir(
            &Context::background(),
            dir.path().to_string_lossy().to_string(),
        )
        .await
        .err()
        .unwrap_or_else(|| panic!("workspace rebuild rejects tool creation warnings"));
    // Go ErrorContains walks the anyhow chain; the factory error surfaces
    // as a warning turned hard error inside `agent_tool_options`.
    let aerr: anyhow::Error = err.into();
    assert!(
        chain_contains(&aerr, "cannot create workspace tool"),
        "{aerr:#}"
    );
}

/// Go `TestWorkspaceConcurrentFactories` (workspace_test.go:194): 8
/// concurrent `ForWorkingDir` calls on one team.
#[tokio::test(flavor = "multi_thread")]
async fn workspace_concurrent_factories() {
    let yaml = "agents:
  root:
    model: openai/gpt-4o
    instruction: test
    toolsets:
      - type: filesystem
";
    let rc = run_config_with_env(&[("OPENAI_API_KEY", "dummy")]);
    let opts = LoadOptions::new()
        .with_provider_registry(Some(new_default_registry()))
        .with_toolset_registry(new_toolset_registry(HashMap::from([(
            "filesystem".to_string(),
            filesystem_creator(),
        )])));
    let res = load_with_config(
        &Context::background(),
        &new_bytes_source("concurrent.yaml", yaml),
        &rc,
        opts,
    )
    .await
    .expect("loads");
    let tm = res.team.unwrap();
    let mut dirs = Vec::new();
    let mut set = tokio::task::JoinSet::new();
    for _ in 0..8 {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().to_string_lossy().to_string();
        dirs.push(dir);
        let tm = Arc::clone(&tm);
        set.spawn(async move {
            let rebuilt = tm
                .for_working_dir(&Context::background(), path)
                .await
                .expect("concurrent rebind");
            rebuilt
                .stop_tool_sets(&Context::background())
                .await
                .expect("concurrent stop");
        });
    }
    while let Some(joined) = set.join_next().await {
        joined.expect("task ok");
    }
}

/// Go `TestWorkspaceDisposesNeverStartedFilesystemAndFork`
/// (workspace_disposal_test.go:33), filesystem half only: the fork half
/// (inline-skill toolsets) is deferred with skillstool.
#[tokio::test]
async fn workspace_disposes_never_started_tools() {
    let dir = tempfile::tempdir().unwrap();
    let wd = dir.path().to_string_lossy().to_string();
    let files: Arc<Mutex<Vec<Arc<CountingFilesystem>>>> = Arc::new(Mutex::new(Vec::new()));
    let f = files.clone();
    let filesystem_counter: ToolsetCreator = Arc::new(
        move |_ctx, _toolset, _parent_dir, run_config, _agent_name| {
            let f = f.clone();
            let wd = run_config.working_dir.clone();
            Box::pin(async move {
                let ts_cfg = ruagent_config::latest::Toolset {
                    allow_list: vec![wd.clone()],
                    ..Default::default()
                };
                let inner = FilesystemToolSet::new_from_config(&ts_cfg, &wd)
                    .map_err(|e| Error::Other(anyhow::anyhow!(e)))?;
                let wrapper = Arc::new(CountingFilesystem {
                    inner,
                    closes: AtomicUsize::new(0),
                });
                f.lock().unwrap().push(wrapper.clone());
                Ok(wrapper as Arc<dyn ToolSet>)
            })
        },
    );
    let yaml = "agents:
  root:
    model: openai/gpt-4o
    instruction: test
    toolsets:
      - type: filesystem
";
    let mut rc = run_config_with_env(&[("OPENAI_API_KEY", "dummy")]);
    rc.config.working_dir = wd.clone();
    let opts = LoadOptions::new()
        .with_provider_registry(Some(new_default_registry()))
        .with_toolset_registry(new_toolset_registry(HashMap::from([(
            "filesystem".to_string(),
            filesystem_counter,
        )])));
    let res = load_with_config(
        &Context::background(),
        &new_bytes_source("dispose.yaml", yaml),
        &rc,
        opts,
    )
    .await
    .expect("loads");
    let tm = res.team.unwrap();
    let workspace = tm
        .for_working_dir(&Context::background(), wd.clone())
        .await
        .expect("workspace rebinds");
    assert_eq!(
        files.lock().unwrap().len(),
        2,
        "load + workspace each build one"
    );
    let a = workspace.default_agent().unwrap();
    for ts in a.disposable_tool_sets() {
        let owner = as_cap::<ruagent_tools::startable::StartableToolSet>(&ts)
            .expect("loader toolsets carry a Startable owner");
        assert!(
            !owner.try_is_started().await,
            "never-started toolsets stay unstarted through the workspace"
        );
    }
    workspace
        .dispose(&Context::background())
        .await
        .expect("dispose");
    workspace
        .dispose(&Context::background())
        .await
        .expect("dispose is idempotent");
    {
        let files = files.lock().unwrap();
        assert_eq!(files[1].closes.load(Ordering::SeqCst), 1);
        assert_eq!(
            files[0].closes.load(Ordering::SeqCst),
            0,
            "the original team's toolsets stay alive"
        );
    }
    // Go t.Cleanup: the original team releases its own tools.
    tm.dispose(&Context::background().without_cancel())
        .await
        .expect("original team disposes");
}

/// Go `TestWorkspaceConstructionRollback` (workspace_disposal_test.go:78):
/// the "ordinary warning" and "wrapping error" subtests. The "fork warning"
/// subtest is deferred with skills. Go forces `o.toon = nil`; Rust
/// `LoadOptions::new()` already defaults to `None`.
#[tokio::test]
async fn workspace_construction_rollback() {
    for (name, tail, want_load_err) in [
        ("ordinary warning", "      - type: broken\n", false),
        (
            "wrapping error",
            "      - type: resource\n        toon: all\n",
            true,
        ),
    ] {
        let created: Arc<Mutex<Vec<Arc<ResourceFixture>>>> = Arc::new(Mutex::new(Vec::new()));
        let c = created.clone();
        let resource_creator: ToolsetCreator = Arc::new(
            move |_ctx, _toolset, _parent_dir, _run_config, _agent_name| {
                let c = c.clone();
                Box::pin(async move {
                    let r = Arc::new(ResourceFixture {
                        closes: AtomicUsize::new(0),
                    });
                    c.lock().unwrap().push(r.clone());
                    Ok(r as Arc<dyn ToolSet>)
                })
            },
        );
        let broken_creator: ToolsetCreator =
            Arc::new(|_ctx, _toolset, _parent_dir, _run_config, _agent_name| {
                Box::pin(async { Err(Error::Other(anyhow::anyhow!("unavailable"))) })
            });
        let registry = new_toolset_registry(HashMap::from([
            ("resource".to_string(), resource_creator),
            ("broken".to_string(), broken_creator),
        ]));
        let data = format!(
            "toolsets:\n  extra:\n    type: resource\n  unavailable:\n    type: broken\nagents:\n  root:\n    model: openai/gpt-4o\n    instruction: test\n    toolsets:\n      - type: resource\n{tail}"
        );
        let rc = run_config_with_env(&[("OPENAI_API_KEY", "dummy")]);
        let opts = LoadOptions::new()
            .with_provider_registry(Some(new_default_registry()))
            .with_toolset_registry(registry);
        let source = new_bytes_source("rollback.yaml", data.clone());
        let loaded = load_with_config(&Context::background(), &source, &rc, opts).await;
        if want_load_err {
            let err = loaded
                .err()
                .unwrap_or_else(|| panic!("{name}: load must fail"));
            assert!(
                chain_contains(&err, "toolset toon needs LoadOptions::with_toon"),
                "{name}: {err:#}"
            );
            // Every toolset created before the failure is rolled back.
            let created = created.lock().unwrap();
            assert!(!created.is_empty(), "{name}: the load created toolsets");
            for r in created.iter() {
                assert_eq!(r.closes.load(Ordering::SeqCst), 1, "{name}");
            }
            continue;
        }
        let res = loaded.unwrap_or_else(|e| panic!("{name}: load succeeds with warnings: {e:#}"));
        let tm = res.team.unwrap();
        let original = created.lock().unwrap().len();
        let dir = tempfile::tempdir().unwrap();
        let err = tm
            .for_working_dir(
                &Context::background(),
                dir.path().to_string_lossy().to_string(),
            )
            .await
            .err()
            .unwrap_or_else(|| panic!("{name}: the rebuild must fail"));
        // Go require.Error (no needle); the broken creator's message must
        // surface somewhere in the chain.
        let aerr: anyhow::Error = err.into();
        assert!(chain_contains(&aerr, "unavailable"), "{name}: {aerr:#}");
        {
            // Scoped so the guard cannot be alive across the dispose await.
            let snapshots = created.lock().unwrap();
            assert!(
                snapshots.len() > original,
                "{name}: the rebuild created toolsets"
            );
            for r in &snapshots[..original] {
                assert_eq!(
                    r.closes.load(Ordering::SeqCst),
                    0,
                    "{name}: load-time toolsets stay alive"
                );
            }
            for r in &snapshots[original..] {
                assert_eq!(r.closes.load(Ordering::SeqCst), 1, "{name}");
            }
        }
        // Go t.Cleanup: tm.Dispose(WithoutCancel) — the load-time toolsets
        // release here (asserts already pinned their pre-dispose state).
        tm.dispose(&Context::background().without_cancel())
            .await
            .unwrap_or_else(|e| panic!("{name}: original team disposes: {e}"));
    }
}

/// Go `TestWorkspaceNestedOwnersRecoverUnhealthyTools`
/// (workspace_recovery_test.go:31), "plain" subtest only: the "code mode"
/// subtest is deferred (`codemode.Wrap` not ported). Go reads `a.ToolSets()`
/// (ordinary only); Rust takes the first entry of the (toolsets ++ owned)
/// list — the ordinary wrapped toolset — and reaches the Startable owner
/// through the wrapper chain with [`graph::as_`] (Go's outermost type
/// assertion works because Go wraps at agent construction, Rust at
/// toolset creation).
#[tokio::test]
async fn workspace_nested_owners_recover_unhealthy_tools() {
    let raw: Arc<Mutex<Vec<Arc<RecoveringToolSet>>>> = Arc::new(Mutex::new(Vec::new()));
    let r = raw.clone();
    let recovering_creator: ToolsetCreator = Arc::new(
        move |_ctx, _toolset, _parent_dir, _run_config, _agent_name| {
            let r = r.clone();
            Box::pin(async move {
                let ts = Arc::new(RecoveringToolSet::default());
                r.lock().unwrap().push(ts.clone());
                Ok(ts as Arc<dyn ToolSet>)
            })
        },
    );
    let yaml = "agents:
  root:
    model: openai/gpt-4o
    toolsets:
      - type: recovering
        tools: [recovering]
        readonly: true
";
    let rc = run_config_with_env(&[("OPENAI_API_KEY", "dummy")]);
    let opts = LoadOptions::new()
        .with_provider_registry(Some(new_default_registry()))
        .with_toolset_registry(new_toolset_registry(HashMap::from([(
            "recovering".to_string(),
            recovering_creator,
        )])));
    let res = load_with_config(
        &Context::background(),
        &new_bytes_source("recovery.yaml", yaml),
        &rc,
        opts,
    )
    .await
    .expect("loads");
    let tm = res.team.unwrap();
    let a = tm.default_agent().unwrap();
    let dir = tempfile::tempdir().unwrap();
    let rebuilt = a
        .clone()
        .for_working_dir(
            &Context::background(),
            dir.path().to_string_lossy().to_string(),
        )
        .await
        .expect("agent rebinds");
    assert_eq!(raw.lock().unwrap().len(), 2, "load + rebind each build one");
    let ctx = Context::background();
    for (i, agent) in [a.clone(), rebuilt.clone()].into_iter().enumerate() {
        let ts = agent
            .disposable_tool_sets()
            .into_iter()
            .next()
            .expect("one toolset");
        let owner = graph::as_::<ruagent_tools::startable::StartableToolSet>(&ts)
            .expect("ordinary toolset carries a Startable owner");
        owner.start(&ctx).await.expect("start");
        raw.lock().unwrap()[i]
            .healthy
            .store(false, Ordering::SeqCst);
        assert!(
            !owner.try_is_healthy().await,
            "an unhealthy reporter is detected"
        );
        owner.start(&ctx).await.expect("start recovers");
        assert!(owner.try_is_healthy().await, "restart restores health");
        assert_eq!(raw.lock().unwrap()[i].starts.load(Ordering::SeqCst), 1);
        assert_eq!(raw.lock().unwrap()[i].restarts.load(Ordering::SeqCst), 1);
    }
    // Go t.Cleanup (LIFO): rebuilt first, then the team.
    rebuilt
        .dispose(&Context::background().without_cancel())
        .await
        .expect("rebuilt disposes");
    tm.dispose(&Context::background().without_cancel())
        .await
        .expect("team disposes");
}
