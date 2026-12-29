//! Load-level ports of the assigned model-resolution rows from
//! docker-agent `pkg/teamloader/teamloader_test.go`.

use std::ffi::OsString;
use std::sync::{Arc, Mutex, OnceLock};

use async_trait::async_trait;
use ruagent_configload::config::{new_bytes_source, AutoModelFallbackError, RuntimeConfig};
use ruagent_core::Context;
use ruagent_model::provider::dmr::dmrmodels::docker::{with_docker_cli, DockerCli, DockerCliError};
use ruagent_model::provider::providers::new_default_registry;
use ruagent_platform::environment::{MapEnvProvider, NoEnvProvider, Provider};

use crate::loader::{LoadOptions, LoadResult};

use super::*;

fn run_config(vars: &[(&str, &str)]) -> RuntimeConfig {
    let mut rc = RuntimeConfig::default();
    rc.env_provider_for_tests =
        Some(Arc::new(MapEnvProvider::new(vars.iter().copied())) as Arc<dyn Provider>);
    rc
}

async fn load_yaml(
    ctx: &Context,
    name: &str,
    yaml: &str,
    rc: &RuntimeConfig,
) -> anyhow::Result<LoadResult> {
    let source = new_bytes_source(name, yaml);
    let opts = LoadOptions::new().with_provider_registry(Some(new_default_registry()));
    load_with_config(ctx, &source, rc, opts).await
}

fn model_ids(models: &[Arc<dyn ruagent_core::provider::Provider>]) -> Vec<String> {
    models.iter().map(|model| model.id().to_string()).collect()
}

#[tokio::test]
async fn title_model_resolution() {
    struct Case {
        name: &'static str,
        yaml: &'static str,
        title: Option<&'static str>,
        configured: &'static [&'static str],
    }

    let cases = [
        Case {
            name: "named title model",
            yaml: r#"models:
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
"#,
            title: Some("openai/gpt-4o-mini"),
            configured: &["anthropic/claude-sonnet-5-5"],
        },
        Case {
            name: "inline title model",
            yaml: r#"models:
  primary:
    provider: anthropic
    model: claude-sonnet-5-5
    title_model: openai/gpt-4o-mini
agents:
  root:
    model: primary
    instruction: test
"#,
            title: Some("openai/gpt-4o-mini"),
            configured: &["anthropic/claude-sonnet-5-5"],
        },
        Case {
            name: "first_available title model",
            yaml: r#"models:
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
"#,
            title: Some("openai/gpt-4o-mini"),
            configured: &["openai/gpt-5"],
        },
        Case {
            name: "no title model",
            yaml: r#"agents:
  root:
    model: openai/gpt-4o
    instruction: test
"#,
            title: None,
            configured: &["openai/gpt-4o"],
        },
    ];

    let rc = run_config(&[("OPENAI_API_KEY", "dummy"), ("ANTHROPIC_API_KEY", "dummy")]);
    for case in cases {
        let loaded = load_yaml(&Context::background(), "title.yaml", case.yaml, &rc)
            .await
            .unwrap_or_else(|err| panic!("{}: {err:#}", case.name));
        let root = loaded.team.expect("team").agent("root").expect("root");
        assert_eq!(
            root.title_model().map(|model| model.id().to_string()),
            case.title.map(str::to_string),
            "{}",
            case.name
        );
        assert_eq!(
            model_ids(root.configured_models()),
            case.configured,
            "{}: the agent model pool is the title fallback input",
            case.name
        );
    }
}

#[tokio::test]
async fn title_model_resolution_from_selected_candidate() {
    let cases = [
        (
            "selected candidate title selector is resolved",
            "title-selected.yaml",
            r#"models:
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
"#,
        ),
        (
            "unused fallback title selector needs no credentials",
            "title-unused.yaml",
            r#"models:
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
"#,
        ),
    ];

    let rc = run_config(&[("OPENAI_API_KEY", "dummy")]);
    for (case, name, yaml) in cases {
        let loaded = load_yaml(&Context::background(), name, yaml, &rc)
            .await
            .unwrap_or_else(|err| panic!("{case}: {err:#}"));
        let root = loaded.team.expect("team").agent("root").expect("root");
        assert_eq!(
            root.title_model()
                .expect("selected title model")
                .id()
                .to_string(),
            "openai/gpt-4o-mini",
            "{case}"
        );
    }
}

#[tokio::test]
async fn compaction_model_resolution() {
    struct Case {
        name: &'static str,
        yaml: &'static str,
        compaction: Option<&'static str>,
        primary: Option<&'static str>,
        error: Option<&'static str>,
    }

    let cases = [
        Case {
            name: "named compaction model",
            yaml: r#"models:
  primary:
    provider: anthropic
    model: claude-sonnet-5-5
    compaction_model: fast
  fast:
    provider: openai
    model: gpt-4o-mini
agents:
  root:
    model: primary
    instruction: test
"#,
            compaction: Some("openai/gpt-4o-mini"),
            primary: Some("anthropic/claude-sonnet-5-5"),
            error: None,
        },
        Case {
            name: "inline compaction model",
            yaml: r#"models:
  primary:
    provider: anthropic
    model: claude-sonnet-5-5
    compaction_model: openai/gpt-4o-mini
agents:
  root:
    model: primary
    instruction: test
"#,
            compaction: Some("openai/gpt-4o-mini"),
            primary: None,
            error: None,
        },
        Case {
            name: "agent-level compaction model",
            yaml: r#"models:
  fast:
    provider: openai
    model: gpt-4o-mini
agents:
  root:
    model: anthropic/claude-sonnet-5-5
    compaction_model: fast
    instruction: test
"#,
            compaction: Some("openai/gpt-4o-mini"),
            primary: None,
            error: None,
        },
        Case {
            name: "agent-level inline compaction model",
            yaml: r#"agents:
  root:
    model: anthropic/claude-sonnet-5-5
    compaction_model: openai/gpt-4o-mini
    instruction: test
"#,
            compaction: Some("openai/gpt-4o-mini"),
            primary: None,
            error: None,
        },
        Case {
            name: "unknown agent-level compaction model fails the load",
            yaml: r#"agents:
  root:
    model: anthropic/claude-sonnet-5-5
    compaction_model: typo
    instruction: test
"#,
            compaction: None,
            primary: None,
            error: Some("compaction model 'typo' not found"),
        },
        Case {
            name: "agent-level compaction model overrides model-level",
            yaml: r#"models:
  primary:
    provider: anthropic
    model: claude-sonnet-5-5
    compaction_model: openai/gpt-4o-mini
agents:
  root:
    model: primary
    compaction_model: openai/gpt-4o
    instruction: test
"#,
            compaction: Some("openai/gpt-4o"),
            primary: None,
            error: None,
        },
        Case {
            name: "provider-level compaction model is the default",
            yaml: r#"providers:
  myanthropic:
    provider: anthropic
    compaction_model: openai/gpt-4o-mini
models:
  primary:
    provider: myanthropic
    model: claude-sonnet-5-5
agents:
  root:
    model: primary
    instruction: test
"#,
            compaction: Some("openai/gpt-4o-mini"),
            primary: None,
            error: None,
        },
        Case {
            name: "provider-level compaction model referencing a named model",
            yaml: r#"providers:
  myanthropic:
    provider: anthropic
    compaction_model: fast
models:
  primary:
    provider: myanthropic
    model: claude-sonnet-5-5
  fast:
    provider: openai
    model: gpt-4o-mini
agents:
  root:
    model: primary
    instruction: test
"#,
            compaction: Some("openai/gpt-4o-mini"),
            primary: None,
            error: None,
        },
        Case {
            name: "model-level compaction model overrides provider-level",
            yaml: r#"providers:
  myanthropic:
    provider: anthropic
    compaction_model: openai/gpt-4o
models:
  primary:
    provider: myanthropic
    model: claude-sonnet-5-5
    compaction_model: openai/gpt-4o-mini
agents:
  root:
    model: primary
    instruction: test
"#,
            compaction: Some("openai/gpt-4o-mini"),
            primary: None,
            error: None,
        },
        Case {
            name: "no compaction model",
            yaml: r#"agents:
  root:
    model: openai/gpt-4o
    instruction: test
"#,
            compaction: None,
            primary: None,
            error: None,
        },
    ];

    let rc = run_config(&[("OPENAI_API_KEY", "dummy"), ("ANTHROPIC_API_KEY", "dummy")]);
    for case in cases {
        let loaded = load_yaml(&Context::background(), "compaction.yaml", case.yaml, &rc).await;
        if let Some(needle) = case.error {
            let err = loaded
                .err()
                .unwrap_or_else(|| panic!("{}: expected an error", case.name));
            assert!(
                err.chain().any(|cause| cause.to_string().contains(needle)),
                "{}: {err:#}",
                case.name
            );
            continue;
        }

        let root = loaded
            .unwrap_or_else(|err| panic!("{}: {err:#}", case.name))
            .team
            .expect("team")
            .agent("root")
            .expect("root");
        assert_eq!(
            root.compaction_model().map(|model| model.id().to_string()),
            case.compaction.map(str::to_string),
            "{}",
            case.name
        );
        if let Some(primary) = case.primary {
            assert_eq!(
                root.model().expect("primary model").id().to_string(),
                primary,
                "{}: compaction selection must not replace the primary model",
                case.name
            );
        }
    }
}

struct BrokenDocker;

#[async_trait]
impl DockerCli for BrokenDocker {
    async fn run(&self, _ctx: &Context, args: &[String]) -> Result<String, DockerCliError> {
        Err(DockerCliError {
            args: args.to_vec(),
            stderr: "unknown flag: --json\n\nUsage:  docker [OPTIONS] COMMAND [ARG...]\n\nRun 'docker --help' for more information\n".into(),
            exit: "exit status 1".into(),
        })
    }
}

struct EnvGuard {
    key: &'static str,
    previous: Option<OsString>,
}

impl EnvGuard {
    fn set(key: &'static str, value: &str) -> Self {
        let previous = std::env::var_os(key);
        std::env::set_var(key, value);
        Self { key, previous }
    }
}

impl Drop for EnvGuard {
    fn drop(&mut self) {
        match self.previous.take() {
            Some(value) => std::env::set_var(self.key, value),
            None => std::env::remove_var(self.key),
        }
    }
}

fn env_lock() -> std::sync::MutexGuard<'static, ()> {
    static LOCK: OnceLock<Mutex<()>> = OnceLock::new();
    LOCK.get_or_init(|| Mutex::new(())).lock().unwrap()
}

#[allow(clippy::await_holding_lock)]
#[tokio::test]
async fn auto_model_fallback_error() {
    let _lock = env_lock();
    let _host = EnvGuard::set("MODEL_RUNNER_HOST", "");
    let ctx = with_docker_cli(&Context::background(), Arc::new(BrokenDocker));
    let mut rc = RuntimeConfig::default();
    rc.env_provider_for_tests = Some(Arc::new(NoEnvProvider::new()) as Arc<dyn Provider>);
    let err = load_yaml(
        &ctx,
        "auto-model.yaml",
        "agents:\n  root:\n    model: auto\n    instruction: Test agent with auto model selection\n",
        &rc,
    )
    .await
    .err()
    .expect("auto selection must fail without cloud credentials or DMR");

    let auto = err
        .downcast_ref::<AutoModelFallbackError>()
        .expect("the failure must preserve AutoModelFallbackError in its chain");
    assert!(auto.cause.is_some(), "the provider failure is retained");
}
