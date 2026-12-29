//! Load-level ports of docker-agent `pkg/teamloader/strict_test.go`.
//!
//! Every test enters through [`load_with_config`]. The external-agent test
//! uses the real think toolset and TOON wrapper. Its instruction expression
//! is `${env.REGION}` rather than Go's `${env.REGION || 'nowhere'}` because
//! ruagent has no `pkg/js.NewJsExpander` counterpart; the explicit
//! [`EnvExpander`] factory still verifies that custom expander options are
//! inherited by nested loads.

use std::collections::HashMap;
use std::sync::Arc;

use ruagent_configload::config::new_bytes_source;
use ruagent_configload::config::requirements::{Feature, UnsupportedError};
use ruagent_core::tools::ToolSet;
use ruagent_model::provider::factory::Registry;
use ruagent_model::provider::providers::default_factories;
use ruagent_platform::environment::{MapEnvProvider, Provider};
use ruagent_tools::builtin::think::ThinkToolSet;

use crate::expander::EnvExpander;
use crate::loader::{ExpanderFactory, LoadOptions, SourceResolver, ToonWrap};
use crate::registry::{creator, new_toolset_registry, ToolsetRegistry};

use super::*;

const STRICT_YAML: &str = r#"
models:
  main:
    provider: anthropic
    model: claude-sonnet-5-5
agents:
  root:
    model: main
    instruction: hi
    toolsets:
      - type: think
      - type: shell
    fallback:
      models: [openai/gpt-4o]
    hooks:
      pre_tool_use:
        - matcher: shell
          hooks:
            - type: command
              command: echo
"#;

fn anthropic_only_registry() -> Arc<Registry> {
    let mut factories = default_factories();
    factories.retain(|name, _| name == "anthropic");
    Registry::new(factories)
}

fn think_only_registry() -> Arc<dyn ToolsetRegistry> {
    new_toolset_registry(HashMap::from([(
        "think".to_string(),
        creator(|| async {
            let toolset: Arc<dyn ToolSet> = ThinkToolSet::new();
            Ok(toolset)
        }),
    )]))
}

fn strict_opts(features: impl IntoIterator<Item = Feature>) -> LoadOptions {
    LoadOptions::new()
        .with_provider_registry(Some(anthropic_only_registry()))
        .with_toolset_registry(think_only_registry())
        .with_strict(features)
}

fn run_config(vars: &[(&str, &str)]) -> RuntimeConfig {
    let mut rc = RuntimeConfig::default();
    rc.env_provider_for_tests =
        Some(Arc::new(MapEnvProvider::new(vars.iter().copied())) as Arc<dyn Provider>);
    rc
}

async fn load_yaml(
    name: &str,
    yaml: &str,
    rc: &RuntimeConfig,
    opts: LoadOptions,
) -> anyhow::Result<LoadResult> {
    let source = new_bytes_source(name, yaml);
    load_with_config(&Context::background(), &source, rc, opts).await
}

fn chain_contains(err: &anyhow::Error, needle: &str) -> bool {
    err.chain().any(|cause| cause.to_string().contains(needle))
}

#[tokio::test]
async fn load_strict_rejects_everything_unsupported_at_once() {
    let rc = run_config(&[("ANTHROPIC_API_KEY", "dummy"), ("OPENAI_API_KEY", "dummy")]);
    let err = load_yaml(
        "agent.yaml",
        STRICT_YAML,
        &rc,
        strict_opts(std::iter::empty()),
    )
    .await
    .err()
    .expect("strict loading must reject every unsupported capability");

    assert!(err.downcast_ref::<UnsupportedError>().is_some(), "{err:#}");
    let text = format!("{err:#}");
    assert!(
        text.contains(r#"provider "openai" at agents.root.fallback.models[0]"#),
        "{text}"
    );
    assert!(
        text.contains(r#"toolset type "shell" at agents.root.toolsets[1]"#),
        "{text}"
    );
    assert!(
        text.contains(r#"feature "hooks" at agents.root.hooks"#),
        "{text}"
    );
    assert!(!text.contains(r#"provider "anthropic""#), "{text}");
    assert!(!text.contains(r#"toolset type "think""#), "{text}");
}

#[tokio::test]
async fn load_strict_passes_when_everything_is_enabled() {
    let yaml = r#"
models:
  main:
    provider: anthropic
    model: claude-sonnet-5-5
agents:
  root:
    model: main
    instruction: hi
    toolsets:
      - type: think
    hooks:
      pre_tool_use:
        - matcher: shell
          hooks:
            - type: command
              command: echo
"#;
    let rc = run_config(&[("ANTHROPIC_API_KEY", "dummy")]);
    let loaded = load_yaml("agent.yaml", yaml, &rc, strict_opts([Feature::Hooks]))
        .await
        .expect("every used capability is enabled");
    assert!(loaded.team.is_some());
}

#[tokio::test]
async fn load_non_strict_unknown_toolset_is_only_a_warning() {
    let yaml = r#"
models:
  main:
    provider: anthropic
    model: claude-sonnet-5-5
agents:
  root:
    model: main
    instruction: hi
    toolsets:
      - type: shell
"#;
    let rc = run_config(&[("ANTHROPIC_API_KEY", "dummy")]);
    let opts = LoadOptions::new()
        .with_provider_registry(Some(anthropic_only_registry()))
        .with_toolset_registry(think_only_registry());
    let loaded = load_yaml("agent.yaml", yaml, &rc, opts)
        .await
        .expect("non-strict loading keeps toolset creation failures as warnings");
    let root = loaded.team.expect("team").agent("root").expect("root");
    let warnings = root.drain_warnings();
    assert_eq!(warnings.len(), 1, "{warnings:?}");
    assert!(
        warnings[0].contains("unknown toolset type: shell"),
        "{warnings:?}"
    );
}

#[tokio::test]
async fn load_strict_resolves_auto_model_provider() {
    let yaml = r#"
agents:
  root:
    model: auto
    instruction: hi
"#;
    let rc = run_config(&[("OPENAI_API_KEY", "dummy")]);
    let err = load_yaml("agent.yaml", yaml, &rc, strict_opts(std::iter::empty()))
        .await
        .err()
        .expect("auto must resolve before the strict provider audit");
    assert!(
        chain_contains(
            &err,
            r#"provider "openai" at agents.root.model (auto → openai/"#
        ),
        "{err:#}"
    );
}

#[tokio::test]
async fn load_external_agent_inherits_loader_options() {
    const HELPER_YAML: &str = r#"
models:
  main:
    provider: anthropic
    model: claude-sonnet-5-5
agents:
  root:
    model: main
    instruction: helper in ${env.REGION}
    toolsets:
      - type: think
        toon: ".*"
"#;
    const ROOT_YAML: &str = r#"
models:
  main:
    provider: anthropic
    model: claude-sonnet-5-5
agents:
  root:
    model: main
    instruction: root
    sub_agents: [myorg/helper]
"#;

    let resolver: SourceResolver = Arc::new(|reference, _env| {
        if reference != "myorg/helper" {
            return Err(anyhow::anyhow!("unexpected external reference {reference:?}").into());
        }
        Ok(new_bytes_source("helper.yaml", HELPER_YAML))
    });
    let expander: ExpanderFactory =
        Arc::new(|env| Box::new(EnvExpander::new(env)) as Box<dyn crate::expander::Expander>);
    let toon: ToonWrap = Arc::new(|inner, spec| {
        ruagent_tools::toon::wrap(inner, spec).expect("test TOON pattern is valid")
    });
    let rc = run_config(&[("ANTHROPIC_API_KEY", "dummy"), ("REGION", "eu")]);

    let rejected = strict_opts([Feature::ExternalAgents])
        .with_source_resolver(resolver.clone())
        .with_expander(expander.clone());
    let err = load_yaml("root.yaml", ROOT_YAML, &rc, rejected)
        .await
        .err()
        .expect("the child must inherit strict feature gates");
    assert!(chain_contains(&err, r#"feature "toon""#), "{err:#}");

    let enabled = strict_opts([Feature::ExternalAgents, Feature::Toon])
        .with_source_resolver(resolver)
        .with_expander(expander)
        .with_toon(toon);
    let loaded = load_yaml("root.yaml", ROOT_YAML, &rc, enabled)
        .await
        .expect("the child must inherit expander, TOON, and strict options");
    let helper = loaded.team.expect("team").agent("helper").expect("helper");
    assert_eq!(helper.instruction(), "helper in eu");
}

#[tokio::test]
async fn load_strict_unsupported_provider_wins_over_missing_credentials() {
    let yaml = r#"
models:
  main:
    provider: openai
    model: gpt-4o
agents:
  root:
    model: main
    instruction: hi
"#;
    let rc = run_config(&[]);
    let err = load_yaml("agent.yaml", yaml, &rc, strict_opts(std::iter::empty()))
        .await
        .err()
        .expect("strict auditing must run before credential checks");
    assert!(err.downcast_ref::<UnsupportedError>().is_some(), "{err:#}");
    assert!(
        chain_contains(&err, r#"provider "openai" at models.main"#),
        "{err:#}"
    );
}

#[tokio::test]
async fn load_strict_checks_resolved_first_available() {
    let yaml = r#"
models:
  pick:
    first_available:
      - openai/gpt-4o
      - anthropic/claude-sonnet-5-5
agents:
  root:
    model: pick
    instruction: hi
"#;

    let anthropic_rc = run_config(&[("ANTHROPIC_API_KEY", "dummy")]);
    load_yaml(
        "agent.yaml",
        yaml,
        &anthropic_rc,
        strict_opts(std::iter::empty()),
    )
    .await
    .expect("a selector landing on the registered provider must pass");

    let openai_rc = run_config(&[("OPENAI_API_KEY", "dummy"), ("ANTHROPIC_API_KEY", "dummy")]);
    let err = load_yaml(
        "agent.yaml",
        yaml,
        &openai_rc,
        strict_opts(std::iter::empty()),
    )
    .await
    .err()
    .expect("a selector landing on an unregistered provider must fail");
    assert!(
        chain_contains(
            &err,
            r#"provider "openai" at models.pick (first_available → openai/gpt-4o)"#
        ),
        "{err:#}"
    );
}
