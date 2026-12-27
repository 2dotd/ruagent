//! Port of `cmd/root/run_config_propagation_test.go`.
//!
//! Ported: `TestCLIRuntimeConfig_SelectedAgentSessionDefaultsAndWorkingDir`.
//!
//! Deferred — the runtime features they exercise are not ported yet (see
//! docs/port/cli.md):
//! - `TestCLIRuntimeConfig_ModelSwitchingPropagatesLoadedConfiguration`:
//!   `LocalRuntime::set_agent_model` only clears stored overrides (a model
//!   ref returns unsupported) and there is no `AvailableModels` catalog.
//! - `TestCLIRuntimeConfig_EnforcesManifestRunAndNamedBudgets`: pkg/budget
//!   is not ported; the runtime's Budget* events are opaque placeholders.
//! - The ChatGPT login tests (`TestLoadInteractiveChatGPTAgentWithoutStoredLogin`,
//!   `TestStartupLogoutWithoutLogin`, `TestStartupSetup*`,
//!   `TestInteractiveRuntimeRestoresSavedChatGPTOverrideBeforeLogin`):
//!   pkg/chatgpt deferred-auth is not ported.

use std::collections::HashMap;
use std::sync::Arc;

use async_trait::async_trait;
use ruagent_config::latest::Toolset;
use ruagent_configload::config::new_bytes_source;
use ruagent_configload::config::RuntimeConfig as LoaderRuntimeConfig;
use ruagent_core::tools::{NoopRuntime, Tool, ToolCall, ToolCallResult, ToolHandler, ToolRuntime, ToolSet};
use ruagent_core::Context;
use ruagent_model::provider::providers::new_default_registry;
use ruagent_platform::environment::MapEnvProvider;
use ruagent_runtime::runtime::payload::CreateSessionRequest;
use ruagent_runtime::runtime::Runtime;
use ruagent_runtime::session::store::{InMemorySessionStore, Store};
use ruagent_runtime::session::SafetyPolicy;
use ruagent_teamloader::load::load_with_config;
use ruagent_teamloader::loader::LoadOptions;
use ruagent_teamloader::registry::{new_toolset_registry, ToolsetCreator, ToolsetRegistry};

use super::run_exec::create_local_runtime_and_session;

/// Go `cliRuntimeConfigYAML` (run_config_propagation_test.go:30).
/// Deviation: Go formats the provider `base_url` from its httptest gateway
/// server; the ported Rust OpenAI client rejects a configured models
/// gateway, so the fixture points at the same unreachable dummy address
/// the teamloader tests use (the test never reaches a provider).
fn cli_runtime_config_yaml() -> String {
    r#"agents:
  root:
    model: primary
    instruction: Be helpful.
    safety: balanced
    max_iterations: 7
    max_consecutive_tool_calls: 3
    max_old_tool_call_tokens: 1100
    max_tool_result_tokens: 900
    toolsets:
      - type: filesystem
  reviewer:
    model: secondary
    instruction: Review carefully.
    max_iterations: 9
    max_consecutive_tool_calls: 4
    max_old_tool_call_tokens: 1200
    max_tool_result_tokens: 1000
    toolsets:
      - type: filesystem
models:
  primary:
    provider: openai
    model: gpt-4o
    temperature: 0.3
    max_tokens: 456
  secondary:
    provider: private
    model: gpt-4o
    temperature: 0.2
    max_tokens: 321
    cost:
      input: 3
      output: 9
    context_window: 8192
    provider_opts:
      test_option: model
providers:
  private:
    provider: openai
    base_url: http://127.0.0.1:9/v1
    token_key: CLI_RUNTIME_TEST_TOKEN
    api_type: openai_chatcompletions
    temperature: 0.7
    max_tokens: 600
    top_p: 0.8
    parallel_tool_calls: false
    provider_opts:
      test_option: provider
      inherited_option: retained
runtime:
  safety: strict
"#
    .to_string()
}

/// Stand-in for the Go `filesystem` toolset: a `read_file` tool that reads
/// `<working_dir>/<path>`, so the assertions can observe the directory the
/// toolsets were built with (run_config.working_dir at construction).
struct MarkerFilesystem {
    working_dir: String,
}

struct ReadFileHandler {
    working_dir: Arc<String>,
}

#[async_trait]
impl ToolHandler for ReadFileHandler {
    async fn call(
        &self,
        _ctx: &Context,
        call: &ToolCall,
        _rt: &dyn ToolRuntime,
    ) -> ruagent_core::Result<ToolCallResult> {
        let args: serde_json::Value =
            serde_json::from_str(&call.function.arguments).unwrap_or_default();
        let path = args.get("path").and_then(|v| v.as_str()).unwrap_or("");
        match std::fs::read_to_string(std::path::Path::new(&*self.working_dir).join(path)) {
            Ok(out) => Ok(ToolCallResult::success(out)),
            Err(e) => Ok(ToolCallResult::error(format!("{e}"))),
        }
    }
}

#[async_trait]
impl ToolSet for MarkerFilesystem {
    async fn tools(&self, _ctx: &Context) -> ruagent_core::Result<Vec<Tool>> {
        Ok(vec![Tool {
            name: "read_file".into(),
            handler: Some(Arc::new(ReadFileHandler {
                working_dir: Arc::new(self.working_dir.clone()),
            }) as Arc<dyn ToolHandler>),
            ..Default::default()
        }])
    }
}

/// Go's loader builds toolsets through the registry with the run config in
/// hand; the stub registry registers a `filesystem` creator that captures the
/// working directory the same way the real toolsets do.
fn marker_filesystem_registry() -> Arc<dyn ToolsetRegistry> {
    let create: ToolsetCreator = Arc::new(
        |_ctx: &Context,
         _toolset: &Toolset,
         _parent_dir: &str,
         run_config: &LoaderRuntimeConfig,
         _agent_name: &str| {
            let working_dir = run_config.config.working_dir.clone();
            Box::pin(async move {
                Ok(Arc::new(MarkerFilesystem { working_dir }) as Arc<dyn ToolSet>)
            })
        },
    );
    new_toolset_registry(HashMap::from([("filesystem".to_string(), create)]))
}

/// Go `newCLIRuntimeConfig` minus the models.dev override, the models
/// gateway and the HTTP server: the ported Rust OpenAI client rejects a
/// configured gateway, the test never reaches a provider, and the embedded
/// models.dev fallback covers capability resolution offline.
fn cli_runtime_config(working_dir: &str) -> LoaderRuntimeConfig {
    let mut rc = LoaderRuntimeConfig::default();
    rc.config.working_dir = working_dir.to_string();
    rc.env_provider_override = Some(Arc::new(MapEnvProvider::new([
        ("OPENAI_API_KEY", "dummy-openai-key"),
        ("CLI_RUNTIME_TEST_TOKEN", "isolated-provider-token"),
    ])));
    rc
}

// Port of TestCLIRuntimeConfig_SelectedAgentSessionDefaultsAndWorkingDir:
// the selected agent's YAML defaults (safety, limits) seed a fresh session,
// an explicit user policy wins, and the tools run inside the session's
// working directory.
#[tokio::test]
async fn selected_agent_session_defaults_and_working_dir() {
    type Row = (
        &'static str,
        &'static str,
        &'static str,
        &'static str,
        SafetyPolicy,
        [i32; 4],
    );
    let rows: Vec<Row> = vec![
        (
            "team default",
            "",
            "",
            "root",
            SafetyPolicy::Balanced,
            [7, 3, 1100, 900],
        ),
        (
            "selected agent",
            "reviewer",
            "",
            "reviewer",
            SafetyPolicy::Strict,
            [9, 4, 1200, 1000],
        ),
        (
            "explicit safety",
            "reviewer",
            "autonomous",
            "reviewer",
            SafetyPolicy::Autonomous,
            [9, 4, 1200, 1000],
        ),
    ];
    for (name, selected, explicit, want_agent, want_policy, want_limits) in rows {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("marker.txt"), name).unwrap();
        let working_dir = dir.path().to_string_lossy().to_string();
        let rc = cli_runtime_config(&working_dir);
        let source = new_bytes_source("agent.yaml", cli_runtime_config_yaml());
        let opts = LoadOptions::new()
            .with_provider_registry(Some(new_default_registry()))
            .with_toolset_registry(marker_filesystem_registry());
        let loaded =
            load_with_config(&Context::background(), &source, &rc, opts).await.unwrap();
        let team = loaded.team.expect("loaded team");

        let req = CreateSessionRequest {
            agent_name: selected.into(),
            safety_policy: if explicit.is_empty() {
                SafetyPolicy::Legacy
            } else {
                SafetyPolicy::parse(explicit)
            },
            working_dir: working_dir.clone(),
            ..Default::default()
        };
        let store: Arc<dyn Store> = Arc::new(InMemorySessionStore::new());
        let (rt, sess) =
            create_local_runtime_and_session(&team, &req, store, false).await.unwrap();

        let gctx = Context::background();
        assert_eq!(rt.current_agent_name(&gctx), want_agent, "{name}");
        assert_eq!(sess.get_safety_policy(), want_policy, "{name}");
        assert_eq!(sess.working_dir, working_dir, "{name}");
        assert_eq!(
            [
                sess.max_iterations,
                sess.max_consecutive_tool_calls,
                sess.max_old_tool_call_tokens,
                sess.max_tool_result_tokens
            ],
            want_limits,
            "{name}"
        );

        let available = rt.current_agent_tools(&gctx).await.unwrap();
        let tool = available
            .iter()
            .find(|t| t.name == "read_file")
            .unwrap_or_else(|| panic!("{name}: read_file missing from CLI runtime tools"));
        let result = tool
            .handler
            .as_ref()
            .unwrap()
            .call(
                &gctx,
                &ToolCall::function("1", "read_file", r#"{"path":"marker.txt"}"#),
                &NoopRuntime,
            )
            .await
            .unwrap();
        assert!(!result.is_error, "{name}: {}", result.output);
        assert_eq!(result.output, name, "{name}");
    }
}