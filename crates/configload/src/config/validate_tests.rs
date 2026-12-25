//! Ports of the loader/validation tests in `pkg/config/config_test.go` and
//! `pkg/config/validation_test.go`. Tests needing `legacy.Register` are kept
//! but ignored until `ruagent_config::legacy` lands.

use std::collections::BTreeMap;

use ruagent_config::latest::{
    AgentConfig, Agents, Config, HarnessConfig, InlineSkill, ModelConfig, ProviderConfig,
    SkillsConfig, VERSION,
};
use ruagent_core::Context;

use super::*;
use crate::config::{load, new_bytes_source, new_file_source, LoadOptions};

fn agent(name: &str, model: &str) -> AgentConfig {
    AgentConfig {
        name: name.into(),
        model: model.into(),
        ..Default::default()
    }
}

fn with_subs(mut a: AgentConfig, subs: &[&str]) -> AgentConfig {
    a.sub_agents = subs.iter().map(|s| s.to_string()).collect();
    a
}

fn with_handoffs(mut a: AgentConfig, hs: &[&str]) -> AgentConfig {
    a.handoffs = hs.iter().map(|s| s.to_string()).collect();
    a
}

fn with_force(mut a: AgentConfig, target: &str) -> AgentConfig {
    a.force_handoff = target.into();
    a
}

fn agents_config(agents: Vec<AgentConfig>) -> Config {
    // Config has a private field, so struct-update syntax is unavailable.
    let mut cfg = Config::default();
    cfg.agents = Agents(agents);
    cfg
}

fn harness(kind: &str, effort: &str) -> HarnessConfig {
    HarnessConfig {
        r#type: kind.into(),
        effort: effort.into(),
        ..Default::default()
    }
}

async fn load_file(path: &str) -> crate::error::Result<Config> {
    let src = new_file_source(path);
    load(&Context::background(), &*src, LoadOptions::new()).await
}

async fn load_bytes(name: &str, yaml: &str) -> crate::error::Result<Config> {
    let src = new_bytes_source(name, yaml.as_bytes().to_vec());
    load(&Context::background(), &*src, LoadOptions::new()).await
}

fn legacy_opts() -> LoadOptions {
    LoadOptions::new().with_versions(Some(ruagent_config::legacy::register))
}

async fn load_file_legacy(path: &str) -> crate::error::Result<Config> {
    let src = new_file_source(path);
    load(&Context::background(), &*src, legacy_opts()).await
}

async fn load_bytes_legacy(name: &str, yaml: &str) -> crate::error::Result<Config> {
    let src = new_bytes_source(name, yaml.as_bytes().to_vec());
    load(&Context::background(), &*src, legacy_opts()).await
}

fn assert_err_contains<T: std::fmt::Debug>(r: crate::error::Result<T>, want: &str, label: &str) {
    let err = r.expect_err(label).to_string();
    assert!(err.contains(want), "{label}: {err:?} should contain {want:?}");
}

// ---- config_test.go: auto-registration and alloys ----

#[tokio::test]
async fn test_auto_register_models() {
    let cfg = load_file("testdata/autoregister.yaml").await.unwrap();
    assert_eq!(cfg.models.len(), 2);
    assert_eq!(cfg.models["openai/gpt-4o"].provider, "openai");
    assert_eq!(cfg.models["openai/gpt-4o"].model, "gpt-4o");
    assert_eq!(cfg.models["anthropic/claude-sonnet-4-0"].provider, "anthropic");
    assert_eq!(cfg.models["anthropic/claude-sonnet-4-0"].model, "claude-sonnet-4-0");
}

#[tokio::test]
async fn test_auto_register_alloy() {
    let cfg = load_file("testdata/autoregister_alloy.yaml").await.unwrap();
    assert_eq!(cfg.models.len(), 2);
    assert_eq!(cfg.models["openai/gpt-4o"].provider, "openai");
    assert_eq!(cfg.models["openai/gpt-4o"].model, "gpt-4o");
    assert_eq!(cfg.models["anthropic/claude-sonnet-4-0"].provider, "anthropic");
    assert_eq!(cfg.models["anthropic/claude-sonnet-4-0"].model, "claude-sonnet-4-0");
}

#[tokio::test]
async fn test_alloy_model_composition() {
    let cfg = load_file("testdata/alloy_model_composition.yaml").await.unwrap();
    assert_eq!(cfg.agents.first().model, "opus,gpt");
    assert_eq!(cfg.models["opus"].provider, "anthropic");
    assert_eq!(cfg.models["opus"].model, "claude-opus-4-5");
    assert_eq!(cfg.models["gpt"].provider, "openai");
    assert_eq!(cfg.models["gpt"].model, "gpt-5.2");
}

#[tokio::test]
async fn test_alloy_model_nested_composition() {
    let cfg = load_file("testdata/alloy_model_nested.yaml").await.unwrap();
    assert_eq!(cfg.agents.first().model, "opus,gpt,gemini");
    assert_eq!(cfg.models["opus"].provider, "anthropic");
    assert_eq!(cfg.models["gpt"].provider, "openai");
    assert_eq!(cfg.models["gemini"].provider, "google");
}

// ---- config_test.go: legacy migrations ----

#[tokio::test]
async fn test_migrate_v0_v1_provider() {
    let cfg = load_file_legacy("testdata/provider_v0.yaml").await.unwrap();
    assert_eq!(cfg.models["gpt"].provider, "openai");
}

#[tokio::test]
async fn test_migrate_v1_provider() {
    let cfg = load_file_legacy("testdata/provider_v1.yaml").await.unwrap();
    assert_eq!(cfg.models["gpt"].provider, "openai");
}

async fn assert_migrated_todo(path: &str, shared: bool) {
    let cfg = load_file_legacy(path).await.unwrap();
    let ts = &cfg.agents.first().toolsets;
    assert_eq!(ts.len(), 2, "{path}");
    assert_eq!(ts[0].r#type, "todo", "{path}");
    assert_eq!(ts[0].shared, shared, "{path}");
    assert_eq!(ts[1].r#type, "mcp", "{path}");
}

#[tokio::test]
async fn test_migrate_v0_v1_todo() {
    assert_migrated_todo("testdata/todo_v0.yaml", false).await;
}

#[tokio::test]
async fn test_migrate_v1_todo() {
    assert_migrated_todo("testdata/todo_v1.yaml", false).await;
}

#[tokio::test]
async fn test_migrate_v0_v1_shared_todo() {
    assert_migrated_todo("testdata/shared_todo_v0.yaml", true).await;
}

#[tokio::test]
async fn test_migrate_v1_shared_todo() {
    assert_migrated_todo("testdata/shared_todo_v1.yaml", true).await;
}

async fn assert_migrated_think(path: &str) {
    let cfg = load_file_legacy(path).await.unwrap();
    let ts = &cfg.agents.first().toolsets;
    assert_eq!(ts.len(), 2, "{path}");
    assert_eq!(ts[0].r#type, "think", "{path}");
    assert_eq!(ts[1].r#type, "mcp", "{path}");
}

#[tokio::test]
async fn test_migrate_v0_v1_think() {
    assert_migrated_think("testdata/think_v0.yaml").await;
}

#[tokio::test]
async fn test_migrate_v1_think() {
    assert_migrated_think("testdata/think_v1.yaml").await;
}

async fn assert_migrated_memory(path: &str) {
    let cfg = load_file_legacy(path).await.unwrap();
    let ts = &cfg.agents.first().toolsets;
    assert_eq!(ts.len(), 2, "{path}");
    assert_eq!(ts[0].r#type, "memory", "{path}");
    assert_eq!(ts[0].path, "dev_memory.db", "{path}");
    assert_eq!(ts[1].r#type, "mcp", "{path}");
}

#[tokio::test]
async fn test_migrate_v0_v1_memory() {
    assert_migrated_memory("testdata/memory_v0.yaml").await;
}

#[tokio::test]
async fn test_migrate_v1_memory() {
    assert_migrated_memory("testdata/memory_v1.yaml").await;
}

#[tokio::test]
async fn test_migrate_v1() {
    load_file_legacy("testdata/v1.yaml").await.unwrap();
}

// ---- config_test.go: validateConfig ----

#[test]
fn test_validate_config_harness_agents_skip_model_validation() {
    let mut cfg = agents_config(vec![
        with_subs(agent("root", "openai/gpt-4o"), &["coder"]),
        AgentConfig {
            name: "coder".into(),
            harness: Some(harness("codex", "")),
            ..Default::default()
        },
    ]);
    validate_config(&mut cfg).unwrap();
    assert!(!cfg.models.contains_key(""));
}

#[test]
fn test_validate_config_harness_validation() {
    for (name, h, want_err) in [
        ("valid claude code", harness("claude-code", "high"), None),
        ("missing type", HarnessConfig::default(), Some("harness.type is required")),
        ("bad type", harness("vim", ""), Some("unsupported harness.type")),
        ("bad effort", harness("claude-code", "ultra"), Some("harness.effort must be one of")),
    ] {
        let cfg = agents_config(vec![AgentConfig {
            name: "root".into(),
            harness: Some(h),
            ..Default::default()
        }]);
        let res = cfg.validate();
        match want_err {
            Some(want) => {
                let err = res.expect_err(name).to_string();
                assert!(err.contains(want), "{name}: {err:?} should contain {want:?}");
            }
            None => res.unwrap_or_else(|e| panic!("{name}: {e}")),
        }
    }
}

#[test]
fn test_validate_config_external_sub_agent_references() {
    let m = "openai/gpt-4o";
    let cases: Vec<(&str, Vec<AgentConfig>, Option<&str>)> = vec![
        (
            "OCI reference in sub_agents is allowed",
            vec![with_subs(agent("root", m), &["myorg/agent:tag"])],
            None,
        ),
        (
            "OCI reference with tag in sub_agents is allowed",
            vec![with_subs(agent("root", m), &["docker.io/myorg/myagent:v1"])],
            None,
        ),
        (
            "mix of local and external sub_agents",
            vec![with_subs(agent("root", m), &["helper", "myorg/agent:tag"]), agent("helper", m)],
            None,
        ),
        (
            "non-existent local sub_agent still fails",
            vec![with_subs(agent("root", m), &["does_not_exist"])],
            Some("non-existent sub-agent 'does_not_exist'"),
        ),
        (
            "URL reference in sub_agents is allowed",
            vec![with_subs(agent("root", m), &["https://example.com/agent.yaml"])],
            None,
        ),
        (
            "OCI reference in handoffs is allowed",
            vec![with_handoffs(agent("root", m), &["myorg/agent:tag"])],
            None,
        ),
        (
            "non-existent local handoff fails",
            vec![with_handoffs(agent("root", m), &["does_not_exist"])],
            Some("non-existent handoff agent 'does_not_exist'"),
        ),
        (
            "named OCI reference in sub_agents is allowed",
            vec![with_subs(agent("root", m), &["reviewer:myorg/review-pr"])],
            None,
        ),
        (
            "named URL reference in sub_agents is allowed",
            vec![with_subs(agent("root", m), &["myagent:https://example.com/agent.yaml"])],
            None,
        ),
        (
            "named OCI reference in handoffs is allowed",
            vec![with_handoffs(agent("root", m), &["reviewer:myorg/review-pr"])],
            None,
        ),
        (
            "external sub-agent name collides with local agent",
            vec![with_subs(agent("root", m), &["agent", "myorg/agent:tag"]), agent("agent", m)],
            Some("conflicts with a locally-defined agent"),
        ),
        (
            "named external sub-agent collides with local agent",
            vec![with_subs(agent("root", m), &["helper", "helper:myorg/review-pr"]), agent("helper", m)],
            Some("conflicts with a locally-defined agent"),
        ),
        (
            "external handoff name collides with local agent",
            vec![with_handoffs(agent("root", m), &["myorg/agent:tag"]), agent("agent", m)],
            Some("conflicts with a locally-defined agent"),
        ),
        (
            "local handoff to another agent passes",
            vec![with_handoffs(agent("root", m), &["helper"]), agent("helper", m)],
            None,
        ),
        (
            "force_handoff to another local agent passes",
            vec![with_force(agent("root", m), "helper"), agent("helper", m)],
            None,
        ),
        (
            "force_handoff chain passes",
            vec![with_force(agent("a", m), "b"), with_force(agent("b", m), "c"), agent("c", m)],
            None,
        ),
        (
            "force_handoff to non-existent agent fails",
            vec![with_force(agent("root", m), "does_not_exist")],
            Some("non-existent force_handoff agent 'does_not_exist'"),
        ),
        (
            "force_handoff to self fails",
            vec![with_force(agent("root", m), "root")],
            Some("cannot force_handoff to itself"),
        ),
        (
            "force_handoff cycle fails",
            vec![with_force(agent("a", m), "b"), with_force(agent("b", m), "a")],
            Some("force_handoff cycle detected"),
        ),
        (
            "force_handoff three-agent cycle fails",
            vec![
                with_force(agent("a", m), "b"),
                with_force(agent("b", m), "c"),
                with_force(agent("c", m), "a"),
            ],
            Some("force_handoff cycle detected"),
        ),
        (
            "external force_handoff reference is allowed",
            vec![with_force(agent("root", m), "myorg/agent:tag")],
            None,
        ),
        (
            "external force_handoff name collides with local agent",
            vec![with_force(agent("root", m), "myorg/agent:tag"), agent("agent", m)],
            Some("conflicts with a locally-defined agent"),
        ),
    ];

    for (name, agents, want_err) in cases {
        let mut cfg = agents_config(agents);
        let res = validate_config(&mut cfg);
        match want_err {
            Some(want) => assert_err_contains(res, want, name),
            None => res.unwrap_or_else(|e| panic!("{name}: {e}")),
        }
    }
}

#[test]
fn test_providers_validation() {
    let p = |api_type: &str, base_url: &str, token_key: &str, provider: &str| ProviderConfig {
        api_type: api_type.into(),
        base_url: base_url.into(),
        token_key: token_key.into(),
        provider: provider.into(),
        ..Default::default()
    };
    let url = "https://api.example.com/v1";
    let cases: Vec<(&str, &str, ProviderConfig, Option<&str>)> = vec![
        ("valid provider", "my_provider", p("openai_chatcompletions", url, "MY_API_KEY", ""), None),
        (
            "valid provider with responses api_type",
            "responses_provider",
            p("openai_responses", url, "", ""),
            None,
        ),
        ("valid provider with empty api_type", "default_provider", p("", url, "", ""), None),
        (
            "missing base_url",
            "no_base_url",
            p("openai_chatcompletions", "", "", ""),
            Some("base_url is required"),
        ),
        (
            "invalid api_type",
            "bad_provider",
            p("invalid_api_type", url, "", ""),
            Some("invalid api_type 'invalid_api_type'"),
        ),
        (
            "provider name with slash",
            "bad/name",
            p("openai_chatcompletions", url, "", ""),
            Some("name cannot contain '/'"),
        ),
        (
            "valid anthropic provider without base_url",
            "my_anthropic",
            p("", "", "MY_ANTHROPIC_KEY", "anthropic"),
            None,
        ),
        ("valid google provider with defaults", "my_google", p("", "", "", "google"), None),
        (
            "openai provider without base_url requires it",
            "my_openai",
            p("", "", "", "openai"),
            Some("base_url is required"),
        ),
        (
            "provider with model defaults",
            "my_anthropic",
            ProviderConfig {
                max_tokens: Some(0),
                temperature: Some(0.0),
                ..p("", "", "MY_KEY", "anthropic")
            },
            None,
        ),
        // Edge cases beyond the Go table.
        (
            "provider name with surrounding whitespace",
            " padded ",
            p("", url, "", ""),
            Some("name cannot have leading or trailing whitespace"),
        ),
        ("empty provider name", "", p("", url, "", ""), Some("name cannot be empty")),
        ("whitespace-only provider name", " \t", p("", url, "", ""), Some("name cannot be empty")),
        ("unicode provider name", "プロバイダ", p("", url, "", ""), None),
        (
            "malformed base_url escape",
            "bad_url",
            p("", "https://example.com/%zz", "", ""),
            Some("invalid base_url 'https://example.com/%zz'"),
        ),
    ];

    for (name, prov_name, prov, want_err) in cases {
        let mut cfg = agents_config(vec![agent("root", "openai/gpt-4o")]);
        cfg.providers.insert(prov_name.to_string(), prov);
        let res = validate_config(&mut cfg);
        match want_err {
            Some(want) => assert_err_contains(res, want, name),
            None => res.unwrap_or_else(|e| panic!("{name}: {e}")),
        }
    }
}

#[test]
fn test_merge_global_providers() {
    let base = |u: &str| ProviderConfig {
        base_url: u.into(),
        ..Default::default()
    };
    let global: BTreeMap<String, ProviderConfig> = [
        (
            "myprovider".to_string(),
            ProviderConfig {
                token_key: "MY_KEY".into(),
                ..base("https://global.example.com/v1")
            },
        ),
        ("other".to_string(), base("https://other.example.com/v1")),
    ]
    .into();

    // adds global providers
    let mut cfg = Config::default();
    merge_global_providers(&mut cfg, &global);
    assert_eq!(cfg.providers.len(), 2);
    assert_eq!(cfg.providers["myprovider"].base_url, "https://global.example.com/v1");

    // agent file definition wins
    let mut cfg = Config::default();
    cfg.providers.insert("myprovider".into(), base("https://file.example.com/v1"));
    merge_global_providers(&mut cfg, &global);
    assert_eq!(cfg.providers["myprovider"].base_url, "https://file.example.com/v1");
    assert_eq!(cfg.providers["other"].base_url, "https://other.example.com/v1");

    // invalid global provider is skipped
    let mut cfg = Config::default();
    let mixed: BTreeMap<String, ProviderConfig> = [
        (
            "no-base-url".to_string(),
            ProviderConfig {
                api_type: "openai_chatcompletions".into(),
                ..Default::default()
            },
        ),
        ("valid".to_string(), base("https://ok.example.com/v1")),
    ]
    .into();
    merge_global_providers(&mut cfg, &mixed);
    assert_eq!(cfg.providers.len(), 1);
    assert!(cfg.providers.contains_key("valid"));

    // no global providers leaves config untouched (Go: Providers stays nil)
    let mut cfg = Config::default();
    merge_global_providers(&mut cfg, &BTreeMap::new());
    assert!(cfg.providers.is_empty());
}

// ---- config_test.go: version hints ----

#[tokio::test]
async fn test_load_unknown_key_from_newer_version_hint() {
    let yaml = "version: \"10\"\nagents:\n  root:\n    model: openai/gpt-4o\n    instruction_file: prompt.md\n";
    let err = load_bytes_legacy("test.yaml", yaml).await.unwrap_err().to_string();
    assert!(err.contains(r#"unknown field "instruction_file""#), "{err}");
    assert!(err.contains("supported by config version 11"), "{err}");
    assert!(err.contains("currently 10"), "{err}");
}

#[tokio::test]
async fn test_load_unknown_key_no_newer_version_no_hint() {
    let yaml = format!(
        "version: \"{VERSION}\"\nagents:\n  root:\n    model: openai/gpt-4o\n    instruction: test\n    not_a_real_key: true\n"
    );
    let err = load_bytes("test.yaml", &yaml).await.unwrap_err().to_string();
    assert!(err.contains(r#"unknown field "not_a_real_key""#), "{err}");
    assert!(!err.contains("hint:"), "{err}");
}

#[tokio::test]
async fn test_load_removed_field_hint() {
    let yaml = "agents:\n  root:\n    model: openai/gpt-4o\n    instruction: test\n    toolsets:\n      - type: shell\n        safer: true\n";
    let err = load_bytes_legacy("test.yaml", yaml).await.unwrap_err().to_string();
    assert!(err.contains(r#"unknown field "safer""#), "{err}");
    assert!(err.contains("config version 14"), "{err}");
    assert!(err.contains("delete it from your config"), "{err}");
}

#[tokio::test]
async fn test_load_newer_version_hint_numeric_ordering() {
    let yaml = "version: \"2\"\nagents:\n  root:\n    model: openai/gpt-4o\n    instruction: test\n    force_handoff: root\n";
    let err = load_bytes_legacy("test.yaml", yaml).await.unwrap_err().to_string();
    assert!(err.contains(r#"unknown field "force_handoff""#), "{err}");
    assert!(err.contains("supported by config version 10"), "{err}");
    assert!(err.contains("currently 2"), "{err}");
}

// ---- validation_test.go ----

#[tokio::test]
async fn test_load_config_invalid_path() {
    let tmp = tempfile::TempDir::new().unwrap();
    let valid = tmp.path().join("valid.yaml");
    std::fs::write(&valid, "version: 1\nagents:\n  root:\n    model: \"openai/gpt-4\"\n").unwrap();
    load_file_legacy(valid.to_str().unwrap()).await.unwrap();

    let bad = tmp.path().join("../../../etc/passwd");
    assert!(load_file_legacy(bad.to_str().unwrap()).await.is_err());
}

/// Latest-version variant of `TestLoadConfig_InvalidPath` that runs without legacy.
#[tokio::test]
async fn test_load_config_invalid_path_latest() {
    let tmp = tempfile::TempDir::new().unwrap();
    let valid = tmp.path().join("valid.yaml");
    std::fs::write(&valid, "agents:\n  root:\n    model: \"openai/gpt-4\"\n").unwrap();
    load_file(valid.to_str().unwrap()).await.unwrap();

    let bad = tmp.path().join("../../../etc/passwd");
    assert!(load_file(bad.to_str().unwrap()).await.is_err());
}

#[tokio::test]
async fn test_validation_errors() {
    for (name, path) in [
        ("memory toolset missing path", "missing_memory_path_v2.yaml"),
        ("path in non memory toolset", "invalid_path_v2.yaml"),
        ("post_edit in non filesystem toolset", "invalid_post_edit_v2.yaml"),
        ("lsp toolset missing command", "invalid_lsp_missing_command.yaml"),
    ] {
        assert!(load_file_legacy(&format!("testdata/{path}")).await.is_err(), "{name}");
    }
}

/// Latest-version equivalents of the `TestValidationErrors` fixtures. The
/// memory row is dropped: latest makes `path` optional for memory toolsets.
#[tokio::test]
async fn test_validation_errors_latest() {
    for (name, toolset, want) in [
        (
            "path in non memory toolset",
            "      - type: mcp\n        command: x\n        path: invalid-tool-type\n",
            "path can only be used with type 'memory' or 'tasks'",
        ),
        (
            "post_edit in non filesystem toolset",
            "      - type: mcp\n        command: x\n        post_edit:\n          - path: /path\n",
            "post_edit can only be used with type 'filesystem' or 'file'",
        ),
        ("lsp toolset missing command", "      - type: lsp\n", "lsp toolset requires a command to be set"),
    ] {
        let yaml = format!("agents:\n  root:\n    model: openai/gpt-4o\n    toolsets:\n{toolset}");
        assert_err_contains(load_bytes("test", &yaml).await, want, name);
    }

    let yaml = "agents:\n  root:\n    model: openai/gpt-4o\n    toolsets:\n      - type: memory\n";
    load_bytes("test", yaml).await.expect("memory without path is valid in latest");
}

#[test]
fn test_compaction_threshold_validation() {
    for (name, threshold, want_err) in [
        ("valid low", 0.1, false),
        ("valid default", 0.9, false),
        ("valid max", 1.0, false),
        ("zero rejected", 0.0, true),
        ("negative rejected", -0.5, true),
        ("above one rejected", 1.5, true),
    ] {
        let mut cfg = Config::default();
        cfg.models.insert(
            "primary".into(),
            ModelConfig {
                provider: "openai".into(),
                model: "gpt-4o".into(),
                compaction_threshold: Some(threshold),
                ..Default::default()
            },
        );
        let res = cfg.validate();
        if want_err {
            let err = res.expect_err(name).to_string();
            assert!(
                err.contains("models.primary: compaction_threshold must be greater than 0 and at most 1"),
                "model {name}: {err}"
            );
        } else {
            res.unwrap_or_else(|e| panic!("model {name}: {e}"));
        }

        let mut a = agent("root", "openai/gpt-4o");
        a.compaction_threshold = Some(threshold);
        let res = agents_config(vec![a]).validate();
        if want_err {
            let err = res.expect_err(name).to_string();
            assert!(
                err.contains("agents.root: compaction_threshold must be greater than 0 and at most 1"),
                "agent {name}: {err}"
            );
        } else {
            res.unwrap_or_else(|e| panic!("agent {name}: {e}"));
        }
    }
}

#[test]
fn test_validate_add_prompt_files_depth() {
    for (name, depth, want_err) in [("disabled", 0, false), ("positive", 3, false), ("negative rejected", -1, true)] {
        let mut a = agent("root", "openai/gpt-4o");
        a.add_prompt_files_depth = depth;
        let res = agents_config(vec![a]).validate();
        if want_err {
            let err = res.expect_err(name).to_string();
            assert!(err.contains("agents.root: add_prompt_files_depth must be >= 0, got -1"), "{name}: {err}");
        } else {
            res.unwrap_or_else(|e| panic!("{name}: {e}"));
        }
    }
}

#[tokio::test]
async fn test_load_config_unsupported_version() {
    let yaml = "version: \"99\"\nagents:\n  root:\n    model: openai/gpt-4\n";
    let err = load_bytes_legacy("test", yaml).await.unwrap_err().to_string();
    assert!(err.contains("unsupported config version: 99"), "{err}");
    assert!(err.contains("valid versions"), "{err}");
    assert!(err.contains('1'), "{err}");
    assert!(err.contains('2'), "{err}");
}

/// Latest-only variant: without legacy only the latest version is valid.
#[tokio::test]
async fn test_load_config_unsupported_version_latest() {
    let yaml = "version: \"99\"\nagents:\n  root:\n    model: openai/gpt-4\n";
    let err = load_bytes("test", yaml).await.unwrap_err().to_string();
    assert!(err.contains("unsupported config version: 99"), "{err}");
    assert!(err.contains(&format!("(valid versions: {VERSION})")), "{err}");
}

#[tokio::test]
async fn test_load_config_requires_at_least_one_agent() {
    let yaml = "version: \"12\"\nmodels:\n  fast:\n    provider: openai\n    model: gpt-4o-mini\n";
    let err = load_bytes_legacy("test", yaml).await.unwrap_err().to_string();
    assert!(err.contains("at least one agent must be configured"), "{err}");
}

/// Latest-version variant of `TestLoadConfig_RequiresAtLeastOneAgent`.
#[tokio::test]
async fn test_load_config_requires_at_least_one_agent_latest() {
    for yaml in [
        "models:\n  fast:\n    provider: openai\n    model: gpt-4o-mini\n".to_string(),
        format!("version: \"{VERSION}\"\nagents: {{}}\n"),
        String::new(),
    ] {
        let err = load_bytes("test", &yaml).await.unwrap_err().to_string();
        assert!(err.contains("at least one agent must be configured"), "{yaml:?}: {err}");
    }
}

#[test]
fn edge_validate_config_empty_agents() {
    let err = validate_config(&mut Config::default()).unwrap_err();
    assert_eq!(
        err.to_string(),
        "at least one agent must be configured (add an entry under 'agents')"
    );
}

#[test]
fn edge_validate_config_unicode_agent_names() {
    let m = "openai/gpt-4o";
    let mut cfg = agents_config(vec![
        with_force(with_subs(agent("根", m), &["ヘルパー"]), "ヘルパー"),
        agent("ヘルパー", m),
    ]);
    validate_config(&mut cfg).unwrap();

    let mut cfg = agents_config(vec![with_subs(agent("根", m), &["不存在"])]);
    assert_eq!(
        validate_config(&mut cfg).unwrap_err().to_string(),
        "agent '根' references non-existent sub-agent '不存在'"
    );
}

#[tokio::test]
async fn test_valid_skills_configuration() {
    for (name, path) in [
        ("skills with all filesystem tools", "skills_valid_all_tools.yaml"),
        ("skills with explicit read_file tool", "skills_valid_explicit_tools.yaml"),
        ("skills disabled", "skills_disabled.yaml"),
        ("skills with remote sources", "skills_with_remote.yaml"),
        ("skills enabled without filesystem toolset is fine", "skills_missing_filesystem.yaml"),
    ] {
        load_file_legacy(&format!("testdata/{path}"))
            .await
            .unwrap_or_else(|e| panic!("{name}: {e}"));
    }
}

#[tokio::test]
async fn test_skills_config_rejects_empty_entry() {
    let yaml = "version: \"5\"\nagents:\n  root:\n    model: openai/gpt-4o\n    skills:\n      - local\n      - \"\"\n    toolsets:\n      - type: filesystem\n";
    assert_err_contains(load_bytes_legacy("test", yaml).await, "empty skills entry", "empty entry");
}

/// Latest-version variant of `TestSkillsConfigRejectsEmptyEntry`.
#[tokio::test]
async fn test_skills_config_rejects_empty_entry_latest() {
    for entry in ["\"\"", "\"   \""] {
        let yaml = format!(
            "agents:\n  root:\n    model: openai/gpt-4o\n    skills:\n      - local\n      - {entry}\n    toolsets:\n      - type: filesystem\n"
        );
        assert_err_contains(load_bytes("test", &yaml).await, "empty skills entry", entry);
    }
}

#[tokio::test]
async fn test_inline_skills_valid() {
    let yaml = format!(
        r#"version: "{VERSION}"
agents:
  root:
    model: openai/gpt-4o
    instruction: test
    skills:
      - local
      - name: changelog
        description: Write a changelog entry.
        instructions: Do the thing.
      - name: triage
        description: Triage a bug.
        context: fork
        instructions: Triage it.
"#
    );
    let cfg = load_bytes("test", &yaml).await.unwrap();
    let agent = cfg.agents.lookup("root").expect("root agent");
    assert_eq!(agent.skills.inline.len(), 2);
    assert_eq!(agent.skills.inline[0].name, "changelog");
    assert_eq!(agent.skills.inline[1].context, "fork");
}

#[tokio::test]
async fn test_inline_skills_validation_errors() {
    for (name, skills, want) in [
        ("missing description", "      - name: foo\n        instructions: do it\n", "missing a description"),
        ("missing instructions", "      - name: foo\n        description: a foo\n", "missing instructions"),
        (
            "invalid context",
            "      - name: foo\n        description: a foo\n        instructions: do it\n        context: nope\n",
            "invalid context",
        ),
        (
            "duplicate inline skill",
            "      - name: foo\n        description: a foo\n        instructions: do it\n      - name: foo\n        description: another foo\n        instructions: do it again\n",
            "duplicate inline skill",
        ),
    ] {
        let yaml = format!(
            "version: \"{VERSION}\"\nagents:\n  root:\n    model: openai/gpt-4o\n    instruction: test\n    skills:\n{skills}"
        );
        assert_err_contains(load_bytes("test", &yaml).await, want, name);
    }
}

#[tokio::test]
async fn test_fork_skill_toolsets() {
    // valid fork skill with toolset reference
    let yaml = format!(
        r#"version: "{VERSION}"
toolsets:
  web:
    type: fetch
agents:
  root:
    model: openai/gpt-4o
    instruction: test
    skills:
      - name: research
        description: Research a topic.
        context: fork
        toolsets:
          - web
        instructions: Do research.
"#
    );
    let cfg = load_bytes("test", &yaml).await.unwrap();
    let agent = cfg.agents.lookup("root").expect("root agent");
    assert_eq!(agent.skills.inline.len(), 1);
    assert_eq!(agent.skills.inline[0].toolsets, vec!["web".to_string()]);

    // valid fork skill with allowed_tools
    let yaml = format!(
        r#"version: "{VERSION}"
agents:
  root:
    model: openai/gpt-4o
    instruction: test
    skills:
      - name: audit
        description: Audit the repo.
        context: fork
        allowed_tools:
          - read_file
        instructions: Inspect only.
"#
    );
    let cfg = load_bytes("test", &yaml).await.unwrap();
    let agent = cfg.agents.lookup("root").expect("root agent");
    assert_eq!(agent.skills.inline.len(), 1);
    assert_eq!(agent.skills.inline[0].allowed_tools, vec!["read_file".to_string()]);

    // toolsets on non-fork skill is rejected
    let yaml = format!(
        r#"version: "{VERSION}"
toolsets:
  web:
    type: fetch
agents:
  root:
    model: openai/gpt-4o
    instruction: test
    skills:
      - name: research
        description: Research a topic.
        toolsets:
          - web
        instructions: Do research.
"#
    );
    assert_err_contains(load_bytes("test", &yaml).await, "not a fork skill", "toolsets on non-fork");

    // allowed_tools on non-fork skill is rejected
    let yaml = format!(
        r#"version: "{VERSION}"
agents:
  root:
    model: openai/gpt-4o
    instruction: test
    skills:
      - name: audit
        description: Audit the repo.
        allowed_tools:
          - read_file
        instructions: Inspect only.
"#
    );
    assert_err_contains(load_bytes("test", &yaml).await, "not a fork skill", "allowed_tools on non-fork");

    // unknown toolset reference is rejected
    let yaml = format!(
        r#"version: "{VERSION}"
agents:
  root:
    model: openai/gpt-4o
    instruction: test
    skills:
      - name: research
        description: Research a topic.
        context: fork
        toolsets:
          - nonexistent
        instructions: Do research.
"#
    );
    assert_err_contains(load_bytes("test", &yaml).await, "non-existent toolset", "unknown toolset");
}

#[tokio::test]
async fn test_skills_name_filter() {
    let yaml = "version: \"7\"\nagents:\n  root:\n    model: openai/gpt-4o\n    skills:\n      - git\n      - docker\n    toolsets:\n      - type: filesystem\n";
    let cfg = load_bytes_legacy("test", yaml).await.unwrap();
    let agent = cfg.agents.lookup("root").expect("root agent");
    assert!(agent.skills.enabled());
    assert!(agent.skills.has_local());
    assert_eq!(agent.skills.include, vec!["git".to_string(), "docker".to_string()]);
}

/// Latest-version variant of `TestSkillsNameFilter`.
#[tokio::test]
async fn test_skills_name_filter_latest() {
    let yaml = "agents:\n  root:\n    model: openai/gpt-4o\n    skills:\n      - git\n      - docker\n    toolsets:\n      - type: filesystem\n";
    let cfg = load_bytes("test", yaml).await.unwrap();
    let agent = cfg.agents.lookup("root").expect("root agent");
    assert!(agent.skills.enabled());
    assert!(agent.skills.has_local());
    assert_eq!(agent.skills.include, vec!["git".to_string(), "docker".to_string()]);
}

// ---- validate_skills edge cases ----

fn inline(name: &str) -> InlineSkill {
    InlineSkill {
        name: name.into(),
        description: "d".into(),
        instructions: "i".into(),
        ..Default::default()
    }
}

#[test]
fn edge_validate_skills_inline_names() {
    let label = "agent 'root'";
    let check = |skill: InlineSkill| {
        validate_skills(
            label,
            &SkillsConfig {
                inline: vec![skill],
                ..Default::default()
            },
        )
    };
    check(inline("résumé-スキル")).unwrap();
    assert_eq!(
        check(inline("  ")).unwrap_err().to_string(),
        "agent 'root' has an inline skill with no name"
    );
    // U+3000 is Unicode whitespace for both Go unicode.IsSpace and Rust.
    assert_eq!(
        check(inline("a\u{3000}b")).unwrap_err().to_string(),
        "agent 'root' inline skill 'a\u{3000}b' must not have whitespace in its name: it doubles as the /a\u{3000}b command"
    );
    let mut s = inline("x");
    s.description = " \n".into();
    assert_eq!(
        check(s).unwrap_err().to_string(),
        "agent 'root' inline skill 'x' is missing a description"
    );
}

#[test]
fn edge_validate_skills_sources() {
    let label = "skill group 'base'";
    let check = |sources: &[&str]| {
        validate_skills(
            label,
            &SkillsConfig {
                sources: sources.iter().map(|s| s.to_string()).collect(),
                ..Default::default()
            },
        )
    };
    check(&["local", "https://skills.example.com", "http://x"]).unwrap();
    assert_eq!(
        check(&["ftp://x"]).unwrap_err().to_string(),
        "skill group 'base' has unknown skills source 'ftp://x' (must be 'local' or an HTTP/HTTPS URL)"
    );
    assert!(check(&["https://bad/%zz"])
        .unwrap_err()
        .to_string()
        .starts_with("skill group 'base' has invalid skills source URL 'https://bad/%zz': "));
}
