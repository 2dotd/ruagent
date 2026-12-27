//! Port of docker-agent `pkg/creator/agent_test.go`.
//!
//! Go's `main_test.go` runs the suite with a temp home
//! (`testutil.RunWithTempHome`); the Rust suite injects the env provider
//! per test instead, so no developer configuration is read or written.
//!
//! Deviation: the Go tests assert the custom-provider guidance mentions
//! `docker agent models --provider <name>`; ruagent renamed the CLI, so the
//! ported guidance (and assertion) says `ruagent models --provider <name>`.

use std::collections::BTreeMap;
use std::sync::Arc;

use ruagent_config::latest::ProviderConfig;
use ruagent_configload::config::{
    LoadOptions as ManifestLoadOptions, RunConfig, RuntimeConfig, load as load_manifest,
    new_bytes_source,
};
use ruagent_core::Context;
use ruagent_platform::environment::{MapEnvProvider, Provider as EnvProvider};

use super::*;

/// Go `config.NewBytesSource` + `config.Load`: parse the generated manifest.
async fn load_manifest_bytes(data: Vec<u8>) -> ruagent_config::latest::Config {
    let source = new_bytes_source("test", data);
    load_manifest(&Context::background(), &*source, ManifestLoadOptions::new())
        .await
        .unwrap()
}

/// Go `TestBuildCreatorConfigYAML`.
#[tokio::test]
async fn test_build_creator_config_yaml() {
    let instructions = "Test instructions for the agent builder";

    let data = build_creator_config_yaml(instructions).unwrap();

    // Verify it can be loaded by the config loader
    let cfg = load_manifest_bytes(data).await;

    // Verify the config structure
    assert_eq!(cfg.agents.0.len(), 1);
    let agent = &cfg.agents.0[0];
    assert_eq!(agent.name, "root");
    assert_eq!(agent.model, "auto");
    assert_eq!(agent.welcome_message, CREATOR_WELCOME_MESSAGE);
    assert_eq!(agent.instruction, instructions);
    assert_eq!(agent.toolsets.len(), 2);
    assert_eq!(agent.toolsets[0].r#type, "shell");
    assert_eq!(agent.toolsets[1].r#type, "filesystem");
}

/// Go `TestBuildInstructions`.
#[tokio::test]
async fn test_build_instructions() {
    let dir = tempfile::tempdir().unwrap();
    let run_config = RuntimeConfig::from(RunConfig {
        working_dir: dir.path().to_string_lossy().into_owned(),
        ..Default::default()
    });

    let instructions = build_instructions(&Context::background(), &run_config, "").await;

    // Verify the instructions contain the base instructions
    assert!(instructions.contains(AGENT_BUILDER_INSTRUCTIONS));

    // Verify the instructions contain provider guidance
    assert!(instructions.contains("Preferred model providers to use:"));
    assert!(instructions.contains("models:"));
}

/// The `TestBuildInstructions_CustomProviders` fixture: one provider with a
/// resolvable token key and one whose key is unset.
fn custom_provider_run_config() -> (tempfile::TempDir, RuntimeConfig) {
    let dir = tempfile::tempdir().unwrap();
    let cfg = RunConfig {
        working_dir: dir.path().to_string_lossy().into_owned(),
        providers: Some(BTreeMap::from([
            (
                "myprovider".to_string(),
                ProviderConfig {
                    base_url: "https://llm.corp.example.com/v1".to_string(),
                    api_type: "openai_chatcompletions".to_string(),
                    token_key: "MYPROVIDER_API_KEY".to_string(),
                    ..Default::default()
                },
            ),
            (
                "no-creds".to_string(),
                ProviderConfig {
                    base_url: "https://other.example.com/v1".to_string(),
                    token_key: "UNSET_KEY".to_string(),
                    ..Default::default()
                },
            ),
        ])),
        ..Default::default()
    };
    let mut run_config = RuntimeConfig::from(cfg);
    run_config.env_provider_for_tests = Some(Arc::new(MapEnvProvider::new([(
        "MYPROVIDER_API_KEY",
        "dummy",
    )])) as Arc<dyn EnvProvider>);
    (dir, run_config)
}

/// Go `TestBuildInstructions_CustomProviders/without_model_override`.
#[tokio::test]
async fn test_build_instructions_custom_providers_without_model_override() {
    let (_dir, run_config) = custom_provider_run_config();

    let instructions = build_instructions(&Context::background(), &run_config, "").await;

    assert!(instructions.contains("custom providers"));
    assert!(instructions.contains("base_url: https://llm.corp.example.com/v1"));
    assert!(instructions.contains("api_type: openai_chatcompletions"));
    assert!(instructions.contains("token_key: MYPROVIDER_API_KEY"));
    assert!(instructions.contains("ruagent models --provider myprovider"));
    assert!(
        !instructions.contains("no-creds"),
        "providers without credentials are excluded"
    );
}

/// Go `TestBuildInstructions_CustomProviders/with_model_override`.
#[tokio::test]
async fn test_build_instructions_custom_providers_with_model_override() {
    let (_dir, run_config) = custom_provider_run_config();

    let instructions =
        build_instructions(&Context::background(), &run_config, "myprovider/corp-model").await;

    assert!(instructions.contains("model: corp-model"));
    assert!(!instructions.contains("REPLACE_WITH_MODEL_ID"));
}

/// Go `TestLoad`.
#[tokio::test]
async fn test_load() {
    let dir = tempfile::tempdir().unwrap();

    // Create a runtime config with a mock env provider that has a dummy API
    // key so the auto model can resolve to a provider without needing real
    // credentials
    let cfg = RunConfig {
        working_dir: dir.path().to_string_lossy().into_owned(),
        ..Default::default()
    };
    let mut run_config = RuntimeConfig::from(cfg);
    run_config.env_provider_for_tests = Some(Arc::new(MapEnvProvider::new([(
        "OPENAI_API_KEY",
        "dummy-key-for-testing",
    )])) as Arc<dyn EnvProvider>);

    // The auto model will be resolved based on available providers
    let result = load(&Context::background(), &run_config, "").await.unwrap();
    let team = result.team.as_ref().expect("team");

    // Verify the team has a root agent
    let root_agent = team.default_agent().unwrap();
    assert_eq!(root_agent.name(), "root");

    // Verify the welcome message
    assert!(
        root_agent
            .welcome_message()
            .contains("Hello! I'm here to create agents for you.")
    );

    // Verify tools are available
    let tools = root_agent.tools(&Context::background()).await.unwrap();
    assert!(!tools.is_empty());

    // Check that both shell and filesystem tools are available
    let tool_names: Vec<&str> = tools.iter().map(|t| t.name.as_str()).collect();
    assert!(tool_names.contains(&"shell"));
    // Filesystem tool provides multiple tools
    assert!(tool_names.contains(&"read_file"));
    assert!(tool_names.contains(&"write_file"));
}

/// Go `TestBuildCreatorConfigYAML_MultilineStrings`.
#[tokio::test]
async fn test_build_creator_config_yaml_multiline_strings() {
    // Test with instructions containing newlines to ensure proper YAML
    // formatting
    let instructions = "Line 1\n\nLine 2\n\nLine 3";

    let data = build_creator_config_yaml(instructions).unwrap();

    // The YAML should properly indent multi-line strings
    let yaml_str = String::from_utf8(data.clone()).unwrap();
    // Go t.Logf parity: diagnostics only.
    eprintln!("YAML output:\n{yaml_str}");

    // Verify the YAML can be parsed
    let cfg = load_manifest_bytes(data).await;

    // Verify the instruction is preserved correctly
    assert_eq!(cfg.agents.0[0].instruction, instructions);

    // Also verify welcome message with newlines is preserved
    assert!(
        cfg.agents.0[0].welcome_message.contains('\n'),
        "welcome message should contain newlines"
    );
}

/// Rust-only edge case: the real `build_instructions` output ends with a
/// newline (every emitted block does) and embeds tab-indented YAML of its
/// own; pin the serde_yaml round trip for trailing newlines and tabs, which
/// Go's MapSlice emitter also preserves verbatim.
#[tokio::test]
async fn test_build_creator_config_yaml_roundtrips_trailing_newline() {
    let instructions = "Preferred model providers to use: openai\n\t\tmodels:\n\t\t\topenai:\n";

    let data = build_creator_config_yaml(instructions).unwrap();

    let cfg = load_manifest_bytes(data).await;

    assert_eq!(cfg.agents.0[0].instruction, instructions);
}
