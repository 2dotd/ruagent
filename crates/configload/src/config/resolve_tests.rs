//! Ports of docker-agent `pkg/config/{mcps,commands,skills_config,
//! shared_definitions,shared_toolsets,expansion_warnings,max_tokens_warning,
//! toolset_validate}_test.go`.

use std::collections::BTreeMap;

use ruagent_config::latest::{
    self, APIToolConfig, AgentConfig, Agents, Config, HookDefinition, HookDefinitions,
    HookMatcherConfig, HookMatcherConfigs, HooksConfig, InlineSkill, ModelConfig,
    ProviderConfig, ScriptShellToolConfig, SkillsConfig, Toolset,
};
use ruagent_config::types::{Command, Commands};
use ruagent_core::Context;
use serde_json::json;

use super::expansion_warnings::expansion_mismatches;
use super::max_tokens_warning::max_tokens_vs_context_window;
use super::warning::{render, Warning};
use super::{commands, mcps, rags, skills, toolsets, validate};
use super::{load, new_bytes_source, new_file_source, LoadOptions};

fn ctx() -> Context {
    Context::background()
}

async fn load_file(path: &str) -> crate::error::Result<Config> {
    let src = new_file_source(path);
    load(&ctx(), &*src, LoadOptions::new().with_versions(Some(ruagent_config::legacy::register))).await
}

async fn load_err(path: &str) -> String {
    match load_file(path).await {
        Ok(_) => panic!("{path}: expected an error"),
        Err(e) => e.to_string(),
    }
}

fn strs(v: &[&str]) -> Vec<String> {
    v.iter().map(|s| s.to_string()).collect()
}

fn smap(v: &[(&str, &str)]) -> BTreeMap<String, String> {
    v.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect()
}

/// Go `Command.DisplayText` (not ported to `ruagent_config::types` yet).
fn display_text(c: &Command) -> &str {
    if !c.description.is_empty() {
        &c.description
    } else {
        &c.instruction
    }
}

fn agent(name: &str) -> AgentConfig {
    AgentConfig {
        name: name.into(),
        ..Default::default()
    }
}

fn cfg_with(agents: Vec<AgentConfig>) -> Config {
    // Struct-literal syntax is unavailable: `Config` has a crate-private field.
    let mut cfg = Config::default();
    cfg.agents = Agents(agents);
    cfg
}

// ---------------------------------------------------------------------------
// mcps_test.go

#[tokio::test]
async fn mcp_definitions_basic_ref() {
    let cfg = load_file("testdata/mcp_definitions.yaml").await.unwrap();

    let root = cfg.agents.lookup("root").expect("root");
    assert_eq!(root.toolsets.len(), 2);

    let ts0 = &root.toolsets[0];
    assert_eq!(ts0.r#type, "mcp");
    assert_eq!(ts0.r#ref, "docker:context7");

    let ts1 = &root.toolsets[1];
    assert_eq!(ts1.r#type, "mcp");
    assert_eq!(ts1.command, "my-mcp-server");
    assert_eq!(ts1.args, strs(&["--port", "8080"]));
    assert_eq!(ts1.env, smap(&[("MY_VAR", "my_value")]));
    assert!(ts1.r#ref.is_empty());

    let other = cfg.agents.lookup("other").expect("other");
    assert_eq!(other.toolsets.len(), 1);
    assert_eq!(other.toolsets[0].r#ref, "docker:context7");
}

#[tokio::test]
async fn mcp_definitions_override_fields() {
    let cfg = load_file("testdata/mcp_definitions_override.yaml")
        .await
        .unwrap();
    let root = cfg.agents.lookup("root").expect("root");
    assert_eq!(root.toolsets.len(), 1);

    let ts = &root.toolsets[0];
    assert_eq!(ts.r#ref, "docker:github");
    assert_eq!(ts.tools, strs(&["create_issue"]));
    assert_eq!(ts.instruction, "Use this for GitHub operations");
    assert_eq!(ts.name, "GitHub MCP");
    assert_eq!(ts.env["GITHUB_TOKEN"], "token123");
    assert_eq!(ts.env["EXTRA_VAR"], "extra");
}

#[tokio::test]
async fn mcp_definitions_invalid_ref() {
    let err = load_err("testdata/mcp_definitions_invalid_ref.yaml").await;
    assert!(
        err.contains("non-existent MCP definition 'nonexistent'"),
        "{err}"
    );
}

#[tokio::test]
async fn mcp_definitions_invalid_definition() {
    let err = load_err("testdata/mcp_definitions_invalid_def.yaml").await;
    assert!(
        err.contains("either command, remote or ref must be set"),
        "{err}"
    );
}

#[tokio::test]
async fn mcp_definitions_remote() {
    let cfg = load_file("testdata/mcp_definitions_remote.yaml")
        .await
        .unwrap();

    let root = cfg.agents.lookup("root").expect("root");
    assert_eq!(root.toolsets.len(), 1);
    let ts = &root.toolsets[0];
    assert_eq!(ts.remote.url, "https://mcp.example.com/mcp");
    assert_eq!(ts.remote.headers["Authorization"], "Bearer token123");
    assert!(ts.allow_private_ips_enabled());
    assert!(ts.r#ref.is_empty());

    let ov = cfg.agents.lookup("override").expect("override");
    assert_eq!(ov.toolsets.len(), 1);
    let ts = &ov.toolsets[0];
    assert!(ts.allow_private_ips.is_some());
    assert!(!ts.allow_private_ips_enabled());
}

#[tokio::test]
async fn mcp_definitions_no_mcps_section() {
    let cfg = load_file("testdata/autoregister.yaml").await.unwrap();
    // Go asserts a nil map; an empty BTreeMap is the Rust equivalent.
    assert!(cfg.mcps.is_empty());
}

#[tokio::test]
async fn mcp_definitions_rejects_nonsense_fields() {
    let err = load_err("testdata/mcp_definitions_invalid_fields.yaml").await;
    assert!(
        err.contains("shared can only be used with type 'todo'"),
        "{err}"
    );
}

#[tokio::test]
async fn mcp_definitions_rejects_multiple_sources() {
    let err = load_err("testdata/mcp_definitions_multiple_sources.yaml").await;
    assert!(
        err.contains("either command, remote or ref must be set, but only one of those"),
        "{err}"
    );
}

#[tokio::test]
async fn mcp_definitions_env_merge() {
    let cfg = load_file("testdata/mcp_definitions_env_merge.yaml")
        .await
        .unwrap();
    let root = cfg.agents.lookup("root").expect("root");
    assert_eq!(root.toolsets.len(), 1);
    let ts = &root.toolsets[0];
    assert_eq!(ts.env["KEY"], "from_toolset");
    assert_eq!(ts.env["SHARED"], "from_definition");
    assert_eq!(ts.env["EXTRA"], "from_toolset");
}

#[tokio::test]
async fn mcp_definitions_working_dir() {
    let cfg = load_file("testdata/mcp_definitions_working_dir.yaml")
        .await
        .unwrap();

    let root = cfg.agents.lookup("root").expect("root");
    assert_eq!(root.toolsets.len(), 1);
    assert_eq!(root.toolsets[0].command, "my-mcp-server");
    assert_eq!(root.toolsets[0].working_dir, "./tools/mcp");

    let ov = cfg.agents.lookup("override").expect("override");
    assert_eq!(ov.toolsets.len(), 1);
    assert_eq!(ov.toolsets[0].working_dir, "./override/path");
}

fn mcp_ts(r: &str) -> Toolset {
    Toolset {
        r#type: "mcp".into(),
        r#ref: r.into(),
        ..Default::default()
    }
}

#[test]
fn apply_mcp_defaults_clears_ref_for_command_definition() {
    let mut ts = mcp_ts("custom");
    let def = Toolset {
        r#type: "mcp".into(),
        command: "srv".into(),
        ..Default::default()
    };
    mcps::apply_mcp_defaults(&mut ts, &def);
    assert!(ts.r#ref.is_empty());
    assert_eq!(ts.command, "srv");
    assert!(ts.env.is_empty(), "no env on either side stays empty");
}

#[test]
fn apply_mcp_defaults_keeps_toolset_env_when_definition_has_none() {
    let mut ts = mcp_ts("custom");
    ts.env = smap(&[("ÉTÉ", "☀")]);
    let def = Toolset {
        r#ref: "docker:x".into(),
        ..Default::default()
    };
    mcps::apply_mcp_defaults(&mut ts, &def);
    assert_eq!(ts.r#ref, "docker:x");
    assert_eq!(ts.env, smap(&[("ÉTÉ", "☀")]));
}

#[test]
fn resolve_mcp_definitions_rejects_non_docker_definition_ref() {
    let mut cfg = cfg_with(vec![agent("root")]);
    cfg.mcps.insert(
        "bad".into(),
        latest::MCPToolset(Toolset {
            r#type: "mcp".into(),
            r#ref: "github".into(),
            ..Default::default()
        }),
    );
    let err = mcps::resolve_mcp_definitions(&mut cfg).unwrap_err();
    assert_eq!(
        err.to_string(),
        "MCP definition 'bad': only docker refs are supported (e.g., 'docker:context7')"
    );
}

#[test]
fn resolve_mcp_definitions_skips_docker_refs_and_other_types() {
    let mut a = agent("root");
    a.toolsets = vec![
        mcp_ts("docker:context7"),
        Toolset {
            r#type: "rag".into(),
            r#ref: "missing".into(),
            ..Default::default()
        },
    ];
    let mut cfg = cfg_with(vec![a]);
    mcps::resolve_mcp_definitions(&mut cfg).unwrap();
    assert_eq!(cfg.agents[0].toolsets[0].r#ref, "docker:context7");
}

#[test]
fn apply_rag_defaults_names_unnamed_toolset_after_ref() {
    let mut ts = Toolset {
        r#type: "rag".into(),
        r#ref: "docs".into(),
        ..Default::default()
    };
    let def = Toolset {
        r#type: "rag".into(),
        instruction: "search docs".into(),
        ..Default::default()
    };
    rags::apply_rag_defaults(&mut ts, &def, "docs");
    assert!(ts.r#ref.is_empty());
    assert_eq!(ts.name, "docs");
    assert_eq!(ts.instruction, "search docs");
}

#[test]
fn resolve_rag_definitions_missing_definition() {
    let mut a = agent("root");
    a.toolsets = vec![Toolset {
        r#type: "rag".into(),
        r#ref: "nope".into(),
        ..Default::default()
    }];
    let mut cfg = cfg_with(vec![a]);
    let err = rags::resolve_rag_definitions(&mut cfg).unwrap_err();
    assert_eq!(
        err.to_string(),
        "agent 'root' references non-existent RAG definition 'nope'"
    );
}

// ---------------------------------------------------------------------------
// commands_test.go (all need legacy versions)

#[tokio::test]
async fn v2_commands_all_forms() {
    let cfg = load_file("testdata/commands_v2.yaml").await.unwrap();

    let cmds = &cfg.agents[0].commands;
    assert_eq!(cfg.agents[0].name, "root");
    assert_eq!(cmds["df"].instruction, "check disk");
    assert_eq!(cmds["ls"].instruction, "list files");
    assert!(cmds["df"].description.is_empty());

    let cmds = &cfg.agents[1].commands;
    assert_eq!(cfg.agents[1].name, "another_agent");
    assert_eq!(cmds["df"].instruction, "check disk");
    assert_eq!(cmds["ls"].instruction, "list files");

    let cmds = &cfg.agents[2].commands;
    assert_eq!(cfg.agents[2].name, "advanced_agent");
    assert_eq!(
        cmds["fix-lint"].description,
        "Fix linting errors in the codebase"
    );
    assert_eq!(cmds["fix-lint"].instruction, "Fix the lint issues");
    assert_eq!(cmds["analyze"].description, "Analyze the code");
    assert!(cmds["analyze"].instruction.contains("$1"));
    assert!(cmds["analyze"].instruction.contains("$2"));

    assert_eq!(cfg.agents[3].name, "none_agent");
    assert!(cfg.agents[3].commands.is_empty());
}

#[tokio::test]
async fn v2_commands_display_text() {
    let cfg = load_file("testdata/commands_v2.yaml").await.unwrap();
    assert_eq!(cfg.agents[0].name, "root");
    assert_eq!(display_text(&cfg.agents[0].commands["df"]), "check disk");
    assert_eq!(cfg.agents[2].name, "advanced_agent");
    assert_eq!(
        display_text(&cfg.agents[2].commands["fix-lint"]),
        "Fix linting errors in the codebase"
    );
}

async fn assert_migrated_commands(path: &str) {
    let cfg = load_file(path).await.unwrap();
    assert_eq!(cfg.agents[0].name, "root");
    assert_eq!(cfg.agents[0].commands["df"].instruction, "check disk");
    assert_eq!(cfg.agents[0].commands["ls"].instruction, "list files");
    assert_eq!(cfg.agents[1].name, "another_agent");
    assert_eq!(cfg.agents[1].commands["df"].instruction, "check disk");
    assert_eq!(cfg.agents[1].commands["ls"].instruction, "list files");
    assert_eq!(cfg.agents[2].name, "yet_another_agent");
    assert!(cfg.agents[2].commands.is_empty());
}

#[tokio::test]
async fn migrate_v1_commands_all_forms() {
    assert_migrated_commands("testdata/commands_v1.yaml").await;
}

#[tokio::test]
async fn migrate_v0_commands_all_forms() {
    assert_migrated_commands("testdata/commands_v0.yaml").await;
}

#[test]
fn display_text_helper_matches_go() {
    let c = Command {
        description: "d".into(),
        instruction: "i".into(),
        ..Default::default()
    };
    assert_eq!(display_text(&c), "d");
    let c = Command {
        instruction: "i".into(),
        ..Default::default()
    };
    assert_eq!(display_text(&c), "i");
    assert_eq!(display_text(&Command::default()), "");
}

fn cmd(instr: &str) -> Command {
    Command {
        instruction: instr.into(),
        ..Default::default()
    }
}

#[test]
fn resolve_command_definitions_inline_wins_and_unicode_names() {
    let mut a = agent("dev");
    a.commands = Commands(BTreeMap::from([("déployer".to_string(), cmd("inline"))]));
    a.use_commands = strs(&["g1", "g2"]);
    let mut cfg = cfg_with(vec![a]);
    cfg.commands.insert(
        "g1".into(),
        Commands(BTreeMap::from([
            ("déployer".to_string(), cmd("group")),
            ("测试".to_string(), cmd("from g1")),
        ])),
    );
    // A later group never overrides an earlier one.
    cfg.commands.insert(
        "g2".into(),
        Commands(BTreeMap::from([("测试".to_string(), cmd("from g2"))])),
    );
    commands::resolve_command_definitions(&mut cfg).unwrap();
    let c = &cfg.agents[0].commands;
    assert_eq!(c["déployer"].instruction, "inline");
    assert_eq!(c["测试"].instruction, "from g1");
    assert_eq!(c.len(), 2);
}

#[test]
fn resolve_command_definitions_empty_group_and_missing_group() {
    let mut a = agent("dev");
    a.use_commands = strs(&["empty"]);
    let mut cfg = cfg_with(vec![a]);
    cfg.commands.insert("empty".into(), Commands::default());
    commands::resolve_command_definitions(&mut cfg).unwrap();
    assert!(cfg.agents[0].commands.is_empty());

    cfg.agents[0].use_commands.push("nope".into());
    let err = commands::resolve_command_definitions(&mut cfg).unwrap_err();
    assert_eq!(
        err.to_string(),
        "agent 'dev' references non-existent command group 'nope'"
    );
}

// ---------------------------------------------------------------------------
// shared_definitions_test.go

#[tokio::test]
async fn shared_commands_and_skills_resolve() {
    let cfg = load_file("testdata/shared_commands_skills.yaml")
        .await
        .unwrap();

    let dev = cfg.agents.lookup("dev").expect("dev");
    assert_eq!(dev.commands["lint"].instruction, "Run linter");
    assert_eq!(dev.commands["test"].instruction, "Run the tests");
    assert_eq!(
        dev.commands["build-docs"].instruction,
        "Build the documentation"
    );
    assert_eq!(dev.commands["deploy"].instruction, "Custom deploy override");

    assert_eq!(dev.skills.sources, strs(&["local"]));
    let mut include = dev.skills.include.clone();
    include.sort();
    assert_eq!(include, strs(&["docker-skill", "git-skill"]));

    let ops = cfg.agents.lookup("ops").expect("ops");
    assert_eq!(ops.commands["deploy"].instruction, "Deploy the app");
    assert_eq!(ops.commands["test"].instruction, "Run the tests");
    assert_eq!(ops.skills.sources, strs(&["local"]));
    assert_eq!(ops.skills.include, strs(&["git-skill"]));
}

#[tokio::test]
async fn shared_commands_missing_group() {
    let err = load_err("testdata/shared_commands_missing.yaml").await;
    assert!(
        err.contains("non-existent command group 'nonexistent'"),
        "{err}"
    );
}

#[tokio::test]
async fn shared_skills_missing_group() {
    let err = load_err("testdata/shared_skills_missing.yaml").await;
    assert!(
        err.contains("non-existent skill group 'nonexistent'"),
        "{err}"
    );
}

#[tokio::test]
async fn shared_skills_invalid_group_validated() {
    let err = load_err("testdata/shared_skills_invalid_group.yaml").await;
    assert!(
        err.contains("skill group 'bad' inline skill 'broken' is missing a description"),
        "{err}"
    );
}

fn inline_skill(name: &str, desc: &str) -> InlineSkill {
    InlineSkill {
        name: name.into(),
        description: desc.into(),
        instructions: "Do it.".into(),
        ..Default::default()
    }
}

#[test]
fn merge_skills_unions_in_order_and_agent_inline_wins() {
    let mut dst = SkillsConfig {
        sources: strs(&["https://a.example.com"]),
        include: strs(&["git"]),
        inline: vec![inline_skill("triage", "agent")],
    };
    let src = SkillsConfig {
        sources: strs(&["local", "https://a.example.com"]),
        include: strs(&["docker", "git"]),
        inline: vec![inline_skill("triage", "group"), inline_skill("résumé", "group")],
    };
    skills::merge_skills(&mut dst, &src);
    assert_eq!(dst.sources, strs(&["https://a.example.com", "local"]));
    assert_eq!(dst.include, strs(&["git", "docker"]));
    assert_eq!(dst.inline.len(), 2);
    assert_eq!(dst.inline[0].description, "agent");
    assert_eq!(dst.inline[1].name, "résumé");
}

#[test]
fn merge_skills_empty_source_is_noop() {
    let mut dst = SkillsConfig::default();
    skills::merge_skills(&mut dst, &SkillsConfig::default());
    assert_eq!(dst, SkillsConfig::default());
}

#[test]
fn resolve_skill_definitions_validates_unreferenced_groups() {
    let mut cfg = cfg_with(vec![agent("root")]);
    cfg.skills.insert(
        "g".into(),
        SkillsConfig {
            sources: strs(&["ftp://nope"]),
            ..Default::default()
        },
    );
    let err = skills::resolve_skill_definitions(&mut cfg).unwrap_err();
    assert_eq!(
        err.to_string(),
        "skill group 'g' has unknown skills source 'ftp://nope' (must be 'local' or an HTTP/HTTPS URL)"
    );
}

// ---------------------------------------------------------------------------
// shared_toolsets_test.go

#[tokio::test]
async fn shared_toolsets_resolve() {
    let cfg = load_file("testdata/shared_toolsets.yaml").await.unwrap();

    let dev = cfg.agents.lookup("dev").expect("dev");
    assert_eq!(dev.toolsets.len(), 3);
    assert_eq!(dev.toolsets[0].r#type, "think");
    assert_eq!(dev.toolsets[1].r#type, "filesystem");
    assert_eq!(dev.toolsets[2].r#type, "fetch");
    assert_eq!(dev.toolsets[2].allowed_domains, strs(&["docker.com"]));

    let ops = cfg.agents.lookup("ops").expect("ops");
    assert_eq!(ops.toolsets.len(), 1);
    assert_eq!(ops.toolsets[0].r#type, "filesystem");
}

#[tokio::test]
async fn shared_toolsets_missing_definition() {
    let err = load_err("testdata/shared_toolsets_missing.yaml").await;
    assert!(err.contains("non-existent toolset 'nonexistent'"), "{err}");
}

#[tokio::test]
async fn shared_toolsets_invalid_definition_validated() {
    let err = load_err("testdata/shared_toolsets_invalid.yaml").await;
    assert!(
        err.contains("allow_list can only be used with type 'filesystem'"),
        "{err}"
    );
}

#[test]
fn resolve_toolset_definitions_appends_in_use_order() {
    let mut a = agent("dev");
    a.use_toolsets = strs(&["b", "a", "b"]);
    let mut cfg = cfg_with(vec![a, agent("idle")]);
    for (name, ty) in [("a", "think"), ("b", "fetch")] {
        cfg.toolsets.insert(
            name.into(),
            Toolset {
                r#type: ty.into(),
                ..Default::default()
            },
        );
    }
    toolsets::resolve_toolset_definitions(&mut cfg).unwrap();
    let types: Vec<&str> = cfg.agents[0]
        .toolsets
        .iter()
        .map(|t| t.r#type.as_str())
        .collect();
    // Duplicates are appended as-is, like Go.
    assert_eq!(types, ["fetch", "think", "fetch"]);
    assert!(cfg.agents[1].toolsets.is_empty());
}

#[test]
fn resolve_toolset_definitions_missing_with_unicode_name() {
    let mut a = agent("agént");
    a.use_toolsets = strs(&["工具"]);
    let mut cfg = cfg_with(vec![a]);
    let err = toolsets::resolve_toolset_definitions(&mut cfg).unwrap_err();
    assert_eq!(
        err.to_string(),
        "agent 'agént' references non-existent toolset '工具'"
    );
}

// ---------------------------------------------------------------------------
// skills_config_test.go

#[test]
fn skills_config_unmarshal_yaml() {
    let cases: &[(&str, &str, Option<SkillsConfig>)] = &[
        ("boolean true", "true", Some(sc(&["local"], &[]))),
        ("boolean false", "false", Some(SkillsConfig::default())),
        ("list with local only", r#"["local"]"#, Some(sc(&["local"], &[]))),
        (
            "list with HTTPS URL",
            r#"["https://example.com/skills"]"#,
            Some(sc(&["https://example.com/skills"], &[])),
        ),
        (
            "list with HTTP URL",
            r#"["http://example.com/skills"]"#,
            Some(sc(&["http://example.com/skills"], &[])),
        ),
        (
            "list with multiple sources",
            r#"["local", "https://example.com/skills"]"#,
            Some(sc(&["local", "https://example.com/skills"], &[])),
        ),
        ("empty list", "[]", Some(SkillsConfig::default())),
        (
            "list with skill names",
            r#"["git", "docker"]"#,
            Some(sc(&["local"], &["git", "docker"])),
        ),
        (
            "list with mixed sources and names",
            r#"["local", "https://example.com/skills", "git"]"#,
            Some(sc(&["local", "https://example.com/skills"], &["git"])),
        ),
        ("invalid integer", "42", None),
        ("invalid object", "{key: value}", None),
    ];
    for (name, input, want) in cases {
        let got = serde_yaml::from_str::<SkillsConfig>(input);
        match want {
            None => assert!(got.is_err(), "{name}: expected error, got {got:?}"),
            Some(w) => assert_eq!(&got.unwrap_or_else(|e| panic!("{name}: {e}")), w, "{name}"),
        }
    }
}

fn sc(sources: &[&str], include: &[&str]) -> SkillsConfig {
    SkillsConfig {
        sources: strs(sources),
        include: strs(include),
        inline: Vec::new(),
    }
}

#[test]
fn skills_config_marshal_yaml() {
    let cases: &[(&str, SkillsConfig, &str)] = &[
        ("empty", SkillsConfig::default(), "false\n"),
        ("local only", sc(&["local"], &[]), "true\n"),
        (
            "single URL",
            sc(&["https://example.com/skills"], &[]),
            "- https://example.com/skills\n",
        ),
        (
            "multiple sources",
            sc(&["local", "https://example.com/skills"], &[]),
            "- local\n- https://example.com/skills\n",
        ),
        (
            "with includes",
            sc(&["local"], &["git", "docker"]),
            "- git\n- docker\n",
        ),
        (
            "explicit local with includes",
            sc(&["local", "https://example.com/skills"], &["git"]),
            "- local\n- https://example.com/skills\n- git\n",
        ),
    ];
    for (name, input, want) in cases {
        assert_eq!(serde_yaml::to_string(input).unwrap(), *want, "{name}");
    }
}

#[test]
fn skills_config_unmarshal_json() {
    let cases: &[(&str, &str, Option<SkillsConfig>)] = &[
        ("boolean true", "true", Some(sc(&["local"], &[]))),
        ("boolean false", "false", Some(SkillsConfig::default())),
        ("list with local only", r#"["local"]"#, Some(sc(&["local"], &[]))),
        (
            "list with HTTPS URL",
            r#"["https://example.com/skills"]"#,
            Some(sc(&["https://example.com/skills"], &[])),
        ),
        (
            "list with mixed sources and names",
            r#"["local", "https://example.com/skills", "git"]"#,
            Some(sc(&["local", "https://example.com/skills"], &["git"])),
        ),
        ("empty list", "[]", Some(SkillsConfig::default())),
        ("invalid integer", "42", None),
        ("invalid object", r#"{"key": "value"}"#, None),
    ];
    for (name, input, want) in cases {
        let got = serde_json::from_str::<SkillsConfig>(input);
        match want {
            None => assert!(got.is_err(), "{name}: expected error, got {got:?}"),
            Some(w) => assert_eq!(&got.unwrap_or_else(|e| panic!("{name}: {e}")), w, "{name}"),
        }
    }
}

#[test]
fn skills_config_marshal_json() {
    let cases: &[(&str, SkillsConfig, &str)] = &[
        ("empty", SkillsConfig::default(), "false"),
        ("local only", sc(&["local"], &[]), "true"),
        (
            "single URL",
            sc(&["https://example.com/skills"], &[]),
            r#"["https://example.com/skills"]"#,
        ),
        (
            "multiple sources",
            sc(&["local", "https://example.com/skills"], &[]),
            r#"["local","https://example.com/skills"]"#,
        ),
        (
            "with includes",
            sc(&["local"], &["git", "docker"]),
            r#"["git","docker"]"#,
        ),
    ];
    for (name, input, want) in cases {
        assert_eq!(serde_json::to_string(input).unwrap(), *want, "{name}");
    }
}

#[test]
fn skills_config_enabled() {
    assert!(!SkillsConfig::default().enabled());
    assert!(sc(&["local"], &[]).enabled());
    assert!(sc(&["https://example.com"], &[]).enabled());
    assert!(sc(&["local", "https://example.com"], &[]).enabled());
}

#[test]
fn skills_config_has_local() {
    assert!(!SkillsConfig::default().has_local());
    assert!(sc(&["local"], &[]).has_local());
    assert!(!sc(&["https://example.com"], &[]).has_local());
    assert!(sc(&["local", "https://example.com"], &[]).has_local());
}

#[test]
fn skills_config_remote_urls() {
    // Go returns nil for "none"; Rust returns an empty Vec.
    assert!(SkillsConfig::default().remote_urls().is_empty());
    assert!(sc(&["local"], &[]).remote_urls().is_empty());
    assert_eq!(
        sc(&["https://example.com"], &[]).remote_urls(),
        strs(&["https://example.com"])
    );
    assert_eq!(
        sc(
            &["local", "http://internal.example.com", "https://example.com"],
            &[]
        )
        .remote_urls(),
        strs(&["http://internal.example.com", "https://example.com"])
    );
}

#[test]
fn skills_config_json_round_trip() {
    let cases: &[(&str, SkillsConfig)] = &[
        ("empty", SkillsConfig::default()),
        ("local only", sc(&["local"], &[])),
        ("URL only", sc(&["https://example.com/skills"], &[])),
        (
            "multiple sources",
            sc(&["local", "https://example.com/skills"], &[]),
        ),
        ("with includes", sc(&["local"], &["git", "docker"])),
        ("unicode include", sc(&["local"], &["café", "技能"])),
    ];
    for (name, input) in cases {
        let data = serde_json::to_string(input).unwrap();
        let got: SkillsConfig = serde_json::from_str(&data).unwrap();
        assert_eq!(&got, input, "{name}");
    }
}

fn agent_yaml(y: &str) -> AgentConfig {
    serde_yaml::from_str(y).unwrap_or_else(|e| panic!("{e}"))
}

#[test]
fn skills_config_in_agent_config() {
    let a = agent_yaml(
        "model: openai/gpt-4o\ninstruction: test\nskills:\n  - local\n  - https://example.com/skills\n",
    );
    assert!(a.skills.enabled());
    assert!(a.skills.has_local());
    assert_eq!(
        a.skills.sources,
        strs(&["local", "https://example.com/skills"])
    );
}

#[test]
fn skills_config_in_agent_config_bool() {
    let a = agent_yaml("model: openai/gpt-4o\ninstruction: test\nskills: true\n");
    assert!(a.skills.enabled());
    assert!(a.skills.has_local());
    assert_eq!(a.skills.sources, strs(&["local"]));
}

#[test]
fn skills_config_in_agent_config_include_only() {
    let a = agent_yaml("model: openai/gpt-4o\ninstruction: test\nskills:\n  - git\n  - docker\n");
    assert!(a.skills.enabled());
    assert!(a.skills.has_local());
    assert_eq!(a.skills.sources, strs(&["local"]));
    assert_eq!(a.skills.include, strs(&["git", "docker"]));
}

#[test]
fn skills_config_in_agent_config_mixed_sources_and_includes() {
    let a = agent_yaml(
        "model: openai/gpt-4o\ninstruction: test\nskills:\n  - local\n  - https://example.com/skills\n  - git\n",
    );
    assert_eq!(
        a.skills.sources,
        strs(&["local", "https://example.com/skills"])
    );
    assert_eq!(a.skills.include, strs(&["git"]));
}

#[test]
fn skills_config_empty_list_is_disabled() {
    let a = agent_yaml("model: openai/gpt-4o\ninstruction: test\nskills: []\n");
    assert!(!a.skills.enabled());
    assert!(!a.skills.has_local());
}

#[test]
fn skills_config_inline_skills() {
    let a = agent_yaml(
        r#"
model: openai/gpt-4o
instruction: test
skills:
  - local
  - changelog
  - name: triage
    description: Triage a bug report.
    context: fork
    model: openai/gpt-4o-mini
    instructions: |
      Restate the problem and propose next steps.
    allowed_tools:
      - read_file
  - name: summary
    description: Summarize a diff.
    instructions: Write a concise summary.
"#,
    );
    assert_eq!(a.skills.sources, strs(&["local"]));
    assert_eq!(a.skills.include, strs(&["changelog"]));
    assert_eq!(a.skills.inline.len(), 2);
    let t = &a.skills.inline[0];
    assert_eq!(t.name, "triage");
    assert_eq!(t.description, "Triage a bug report.");
    assert_eq!(t.context, "fork");
    assert_eq!(t.model, "openai/gpt-4o-mini");
    assert_eq!(t.allowed_tools, strs(&["read_file"]));
    assert!(t.instructions.contains("Restate the problem"));
    assert_eq!(a.skills.inline[1].name, "summary");
    assert!(a.skills.enabled());
}

#[test]
fn skills_config_inline_only_enabled_without_sources() {
    let a = agent_yaml(
        "model: openai/gpt-4o\ninstruction: test\nskills:\n  - name: only\n    description: The only skill.\n    instructions: Do the thing.\n",
    );
    assert!(a.skills.enabled());
    assert!(a.skills.sources.is_empty());
    assert!(a.skills.include.is_empty());
    assert_eq!(a.skills.inline.len(), 1);
    assert_eq!(a.skills.inline[0].name, "only");
}

#[test]
fn skills_config_inline_json_round_trip() {
    let input = SkillsConfig {
        sources: strs(&["local"]),
        include: strs(&["changelog"]),
        inline: vec![InlineSkill {
            name: "triage".into(),
            description: "d".into(),
            instructions: "i".into(),
            context: "fork".into(),
            ..Default::default()
        }],
    };
    let data = serde_json::to_string(&input).unwrap();
    let got: SkillsConfig = serde_json::from_str(&data).unwrap();
    assert_eq!(got, input);
}

#[tokio::test]
async fn skills_config_inline_invalid_field_error() {
    let cfg = format!(
        "version: \"{}\"\nagents:\n  root:\n    model: openai/gpt-4o\n    instruction: test\n    skills:\n      - name: foo\n        description: bar\n        instructionz: oops\n",
        latest::VERSION
    );
    let src = new_bytes_source("test", cfg.into_bytes());
    let err = load(&ctx(), &*src, LoadOptions::new())
        .await
        .expect_err("unknown inline-skill field must fail");
    assert!(err.to_string().contains("instructionz"), "{err}");
}

#[test]
fn skills_config_unmarshal_resets_receiver() {
    // Adapted: serde always builds a fresh value, so "reset" means the new
    // decode carries nothing over from the previous one.
    let mut skills = sc(&["local", "https://old.example.com"], &[]);
    assert!(skills.enabled());
    skills = serde_yaml::from_str("false").unwrap();
    assert!(!skills.enabled());
    assert!(skills.sources.is_empty());
    skills = serde_yaml::from_str(r#"["https://new.example.com"]"#).unwrap();
    assert_eq!(skills.sources, strs(&["https://new.example.com"]));
}

#[test]
fn validate_skills_inline_skill_name() {
    let cases: &[(&str, &str, &str)] = &[
        ("simple", "changelog", ""),
        ("dashes and underscores", "bump-go_deps", ""),
        ("digits and dots", "v2.check", ""),
        ("non ascii", "café", ""),
        ("colon", "release:v2", ""),
        ("leading dot", ".hidden", ""),
        ("empty", "", "has an inline skill with no name"),
        ("blank", "   ", "has an inline skill with no name"),
        ("space", "code review", "must not have whitespace in its name"),
        ("tab", "code\treview", "must not have whitespace in its name"),
        ("trailing space", "review ", "must not have whitespace in its name"),
        // Extra: non-ASCII whitespace also splits the slash command.
        ("ideographic space", "code\u{3000}review", "must not have whitespace in its name"),
    ];
    for (name, skill_name, want) in cases {
        let s = SkillsConfig {
            inline: vec![InlineSkill {
                name: skill_name.to_string(),
                description: "A skill.".into(),
                instructions: "Do the thing.".into(),
                ..Default::default()
            }],
            ..Default::default()
        };
        let res = validate::validate_skills("agent 'root'", &s);
        if want.is_empty() {
            assert!(res.is_ok(), "{name}: {res:?}");
        } else {
            let err = res.expect_err(name).to_string();
            assert!(err.contains(want), "{name}: {err}");
        }
    }
}

#[test]
fn validate_skills_duplicate_inline() {
    let s = SkillsConfig {
        inline: vec![inline_skill("dup", "a"), inline_skill("dup", "b")],
        ..Default::default()
    };
    let err = validate::validate_skills("agent 'root'", &s).unwrap_err();
    assert_eq!(err.to_string(), "agent 'root' has duplicate inline skill 'dup'");
}

// ---------------------------------------------------------------------------
// expansion_warnings_test.go (Go `captureWarnings` -> `render`)

fn expansion_out(cfg: &Config) -> String {
    render(&expansion_mismatches(cfg))
}

#[test]
fn warn_expansion_mismatches_shell_syntax_in_js_field() {
    let mut a = agent("root");
    a.description = "Hi ${USER}".into();
    a.welcome_message = "Welcome ${HOME}".into();
    a.commands = Commands(BTreeMap::from([(
        "deploy".to_string(),
        cmd("Deploy ${PROJECT}"),
    )]));
    let out = expansion_out(&cfg_with(vec![a]));
    for want in ["USER", "HOME", "PROJECT", "shell-style"] {
        assert!(out.contains(want), "missing {want}: {out}");
    }
}

#[test]
fn warn_expansion_mismatches_lower_case_shell_ident() {
    let mut a = agent("root");
    a.description = "Hi ${user}".into();
    let out = expansion_out(&cfg_with(vec![a]));
    assert!(out.contains("user"), "{out}");
    assert!(out.contains("shell-style"), "{out}");
}

#[test]
fn warn_expansion_mismatches_js_env_in_path_and_env_no_longer_warns() {
    let mut a = agent("root");
    a.toolsets = vec![
        Toolset {
            r#type: "mcp".into(),
            command: "x".into(),
            working_dir: "${env.HOME}/work".into(),
            env: smap(&[("MEM_DIR", "${env.MEM_DIR}/db")]),
            ..Default::default()
        },
        Toolset {
            r#type: "memory".into(),
            path: "${env.MEM_DIR}/db".into(),
            ..Default::default()
        },
    ];
    let out = expansion_out(&cfg_with(vec![a]));
    assert!(!out.contains("WARN"), "{out}");
}

#[test]
fn warn_expansion_mismatches_no_false_positives() {
    let mut a = agent("root");
    a.description = "Hello ${env.USER || 'guest'}".into();
    a.instruction = "Use ${env.PROJECT} carefully".into();
    a.commands = Commands(BTreeMap::from([(
        "greet".to_string(),
        cmd("Hello ${env.USER}"),
    )]));
    a.toolsets = vec![
        Toolset {
            r#type: "mcp".into(),
            command: "x".into(),
            working_dir: "~/work/${PROJECT}".into(),
            headers: smap(&[("Authorization", "Bearer ${env.TOKEN}")]),
            env: smap(&[("FOO", "${BAR}")]),
            ..Default::default()
        },
        Toolset {
            r#type: "memory".into(),
            path: "$HOME/db".into(),
            ..Default::default()
        },
    ];
    let out = expansion_out(&cfg_with(vec![a]));
    assert!(!out.contains("WARN"), "unexpected warnings emitted: {out}");
}

#[test]
fn warn_expansion_mismatches_header_mixed_with_env() {
    let mut a = agent("root");
    a.toolsets = vec![Toolset {
        r#type: "openapi".into(),
        url: "https://x".into(),
        headers: smap(&[("X", "${env.A} ${B}")]),
        ..Default::default()
    }];
    let out = expansion_out(&cfg_with(vec![a]));
    assert!(!out.contains("WARN"), "{out}");
}

#[test]
fn warn_expansion_mismatches_api_config_headers() {
    let mut a = agent("root");
    a.toolsets = vec![Toolset {
        r#type: "api".into(),
        api_config: APIToolConfig {
            endpoint: "https://api.example.com/${USER_ID}".into(),
            headers: smap(&[("Authorization", "Bearer ${TOKEN}")]),
            ..Default::default()
        },
        ..Default::default()
    }];
    let out = expansion_out(&cfg_with(vec![a]));
    for want in ["USER_ID", "TOKEN", "shell-style"] {
        assert!(out.contains(want), "missing {want}: {out}");
    }
}

#[test]
fn warn_expansion_mismatches_script_shell_tool_no_longer_warns() {
    let mut a = agent("root");
    a.toolsets = vec![Toolset {
        r#type: "script".into(),
        shell: BTreeMap::from([(
            "build".to_string(),
            ScriptShellToolConfig {
                cmd: "make".into(),
                working_dir: "${env.WORK}/repo".into(),
                env: smap(&[("FOO", "${env.BAR}")]),
                ..Default::default()
            },
        )]),
        ..Default::default()
    }];
    assert_eq!(expansion_out(&cfg_with(vec![a])), "");
}

#[test]
fn warn_expansion_mismatches_hooks_no_longer_warns() {
    let mut a = agent("root");
    a.hooks = Some(HooksConfig {
        pre_tool_use: HookMatcherConfigs(vec![HookMatcherConfig {
            matcher: "*".into(),
            hooks: HookDefinitions(vec![HookDefinition {
                r#type: "command".into(),
                command: "echo".into(),
                working_dir: "${env.HOME}/hooks".into(),
                env: smap(&[("X", "${env.Y}")]),
                ..Default::default()
            }]),
            ..Default::default()
        }]),
        ..Default::default()
    });
    assert_eq!(expansion_out(&cfg_with(vec![a])), "");
}

#[test]
fn warn_expansion_mismatches_exact_fields_and_locations() {
    let mut a = agent("root");
    a.toolsets = vec![Toolset {
        remote: latest::Remote {
            url: "https://x".into(),
            headers: smap(&[("Authorization", "Bearer ${TOKEN}")]),
            ..Default::default()
        },
        ..Default::default()
    }];
    a.commands = Commands(BTreeMap::from([(
        "ünï".to_string(),
        Command {
            description: "${A}${B}".into(),
            ..Default::default()
        },
    )]));
    let ws = expansion_mismatches(&cfg_with(vec![a]));
    let got: Vec<(String, String, String)> = ws
        .iter()
        .map(|w| (w.attrs[0].1.clone(), w.attrs[1].1.clone(), w.attrs[2].1.clone()))
        .collect();
    let own = |a: &str, b: &str, c: &str| (a.to_string(), b.to_string(), c.to_string());
    assert_eq!(
        got,
        vec![
            own("root", "commands.ünï.description", "A"),
            own("root", "commands.ünï.description", "B"),
            own("agent root toolset[0] (?)", "remote.headers.Authorization", "TOKEN"),
        ]
    );
}

#[test]
fn warn_expansion_mismatches_empty_config() {
    assert!(expansion_mismatches(&Config::default()).is_empty());
    assert_eq!(render(&[]), "");
}

#[test]
fn warning_display_quotes_like_slog_text() {
    let w = Warning {
        message: "m",
        attrs: vec![
            ("plain", "v".into()),
            ("spaced", "a b".into()),
            ("empty", String::new()),
            ("eq", "a=b".into()),
        ],
    };
    assert_eq!(
        w.to_string(),
        r#"level=WARN msg="m" plain=v spaced="a b" empty="" eq="a=b""#
    );
    assert_eq!(render(&[w.clone(), w]).lines().count(), 2);
}

// ---------------------------------------------------------------------------
// max_tokens_warning_test.go

fn max_out(cfg: &Config) -> String {
    render(&max_tokens_vs_context_window(cfg))
}

#[test]
fn warn_max_tokens_exceeds_context_window() {
    let mut cfg = Config::default();
    cfg.providers.insert(
        "my_llm".into(),
        ProviderConfig {
            provider: "dmr".into(),
            max_tokens: Some(262144),
            provider_opts: BTreeMap::from([("context_size".to_string(), json!(262144))]),
            ..Default::default()
        },
    );
    let out = max_out(&cfg);
    for want in ["provider my_llm", "context window", "3387"] {
        assert!(out.contains(want), "missing {want}: {out}");
    }
}

#[test]
fn warn_max_tokens_large_value_without_context_window() {
    let mut cfg = Config::default();
    cfg.providers.insert(
        "my_llm".into(),
        ProviderConfig {
            max_tokens: Some(262144),
            ..Default::default()
        },
    );
    let out = max_out(&cfg);
    assert!(out.contains("provider my_llm"), "{out}");
    assert!(out.contains("context_window"), "{out}");
}

#[test]
fn warn_max_tokens_reasonable_output_cap_is_silent() {
    let mut cfg = Config::default();
    cfg.providers.insert(
        "my_llm".into(),
        ProviderConfig {
            max_tokens: Some(4096),
            ..Default::default()
        },
    );
    cfg.models.insert(
        "main".into(),
        ModelConfig {
            max_tokens: Some(8192),
            context_window: Some(262144),
            ..Default::default()
        },
    );
    assert_eq!(
        max_out(&cfg),
        "",
        "a sensible output cap below the window must not warn"
    );
}

#[test]
fn warn_max_tokens_model_exceeds_context_window() {
    let mut cfg = Config::default();
    cfg.models.insert(
        "main".into(),
        ModelConfig {
            max_tokens: Some(200000),
            context_window: Some(131072),
            ..Default::default()
        },
    );
    let out = max_out(&cfg);
    assert!(out.contains("model main"), "{out}");
    assert!(out.contains("3387"), "{out}");
}

#[test]
fn warn_max_tokens_model_level_context_window() {
    let mut cfg = Config::default();
    cfg.models.insert(
        "my_model".into(),
        ModelConfig {
            max_tokens: Some(262144),
            context_window: Some(262144),
            ..Default::default()
        },
    );
    let out = max_out(&cfg);
    assert!(out.contains("model my_model"), "{out}");
    assert!(out.contains("clamped"), "{out}");
}

#[test]
fn warn_max_tokens_provider_opts_ignored_outside_dmr() {
    let mut cfg = Config::default();
    cfg.models.insert(
        "main".into(),
        ModelConfig {
            provider: "openai".into(),
            max_tokens: Some(262144),
            provider_opts: BTreeMap::from([("context_size".to_string(), json!(262144))]),
            ..Default::default()
        },
    );
    let out = max_out(&cfg);
    assert!(
        out.contains("context_window"),
        "the unknown-window hint must point to context_window: {out}"
    );
    assert!(
        !out.contains("it is >= the context window"),
        "the window must not be read from provider_opts outside DMR: {out}"
    );
}

#[test]
fn warn_max_tokens_boundaries() {
    let cases: &[(&str, Option<i64>, Option<i64>, usize)] = &[
        ("unset", None, None, 0),
        ("zero", Some(0), None, 0),
        ("negative", Some(-5), Some(10), 0),
        ("just below suspicious", Some(99_999), None, 0),
        ("exactly suspicious", Some(100_000), None, 1),
        ("one below window", Some(9), Some(10), 0),
        ("equal to window", Some(10), Some(10), 1),
    ];
    for (name, max, window, want) in cases {
        let mut cfg = Config::default();
        cfg.models.insert(
            "m".into(),
            ModelConfig {
                max_tokens: *max,
                context_window: *window,
                ..Default::default()
            },
        );
        assert_eq!(
            max_tokens_vs_context_window(&cfg).len(),
            *want,
            "{name}"
        );
    }
}

// ---------------------------------------------------------------------------
// toolset_validate_test.go: Go `yaml.Unmarshal` into `latest.Config` runs the
// decode-time validation, which `latest::parse` mirrors.

/// Wraps toolset entries (written with relative indentation) in a root agent.
fn root_toolsets(body: &str) -> String {
    let mut s = String::from("agents:\n  root:\n    model: \"openai/gpt-4\"\n    toolsets:\n");
    for line in body.lines() {
        s.push_str("      ");
        s.push_str(line);
        s.push('\n');
    }
    s
}

fn check_toolset_cases(cases: &[(&str, &str, &str)]) -> Vec<Option<Config>> {
    cases
        .iter()
        .map(|(name, body, want_err)| {
            let res = latest::parse(root_toolsets(body).as_bytes());
            if want_err.is_empty() {
                Some(res.unwrap_or_else(|e| panic!("{name}: unexpected error: {e}")))
            } else {
                let err = match res {
                    Ok(_) => panic!("{name}: expected error containing {want_err:?}"),
                    Err(e) => e.to_string(),
                };
                assert!(err.contains(want_err), "{name}: {err}");
                None
            }
        })
        .collect()
}

#[test]
fn toolset_validate_lsp() {
    check_toolset_cases(&[
        ("valid lsp with command", "- type: lsp\n  command: gopls", ""),
        (
            "lsp missing command",
            "- type: lsp",
            "lsp toolset requires a command to be set",
        ),
        (
            "lsp with args",
            "- type: lsp\n  command: gopls\n  args:\n    - -remote=auto",
            "",
        ),
        (
            "lsp with env",
            "- type: lsp\n  command: gopls\n  env:\n    GOFLAGS: \"-mod=vendor\"",
            "",
        ),
        (
            "lsp with file_types",
            "- type: lsp\n  command: gopls\n  file_types: [\".go\", \".mod\"]",
            "",
        ),
        (
            "file_types on non-lsp toolset",
            "- type: shell\n  file_types: [\".go\"]",
            "file_types can only be used with type 'lsp'",
        ),
        (
            "lsp with working_dir",
            "- type: lsp\n  command: gopls\n  working_dir: ./backend",
            "",
        ),
        (
            "working_dir on non-mcp-lsp toolset is rejected",
            "- type: shell\n  working_dir: ./backend",
            "working_dir can only be used with type 'mcp' or 'lsp'",
        ),
    ]);
}

#[test]
fn toolset_validate_sudo_askpass() {
    check_toolset_cases(&[
        (
            "sudo_askpass on shell is allowed",
            "- type: shell\n  sudo_askpass: true",
            "",
        ),
        (
            "sudo_askpass false on shell is allowed",
            "- type: shell\n  sudo_askpass: false",
            "",
        ),
        (
            "sudo_askpass on unsupported toolset is rejected",
            "- type: filesystem\n  sudo_askpass: true",
            "sudo_askpass can only be used with type 'shell'",
        ),
    ]);
}

#[test]
fn toolset_validate_recall() {
    check_toolset_cases(&[
        (
            "recall on background jobs is allowed",
            "- type: background_jobs\n  recall: true",
            "",
        ),
        (
            "recall false on background jobs is allowed",
            "- type: background_jobs\n  recall: false",
            "",
        ),
        (
            "recall on shell toolset is rejected",
            "- type: shell\n  recall: true",
            "recall can only be used with type 'background_jobs'",
        ),
        (
            "recall on non-background-jobs toolset is rejected",
            "- type: filesystem\n  recall: true",
            "recall can only be used with type 'background_jobs'",
        ),
    ]);
}

#[test]
fn toolset_validate_mcp_working_dir() {
    let cases = [
        (
            "mcp with working_dir",
            "- type: mcp\n  command: my-mcp-server\n  working_dir: ./tools/mcp",
            "",
            "./tools/mcp",
        ),
        (
            "mcp without working_dir defaults to empty",
            "- type: mcp\n  command: my-mcp-server",
            "",
            "",
        ),
        (
            "working_dir on remote mcp is rejected",
            "- type: mcp\n  remote:\n    url: https://mcp.example.com/sse\n  working_dir: ./tools",
            "working_dir is not valid for remote MCP toolsets",
            "",
        ),
    ];
    let rows: Vec<_> = cases.iter().map(|(n, b, e, _)| (*n, *b, *e)).collect();
    for ((name, _, _, want), got) in cases.iter().zip(check_toolset_cases(&rows)) {
        if let Some(cfg) = got {
            assert_eq!(cfg.agents.first().toolsets[0].working_dir, *want, "{name}");
        }
    }
}

const PRIVATE_IPS_ERR: &str =
    "allow_private_ips can only be used with type 'fetch', 'api', 'openapi', 'a2a' or remote MCP toolsets";
const WILDCARD_ERR: &str = "'*' is only allowed as a leading '*.' wildcard";

#[test]
fn toolset_validate_fetch_domains() {
    check_toolset_cases(&[
        (
            "fetch with allowed_domains",
            "- type: fetch\n  allowed_domains:\n    - docker.com\n    - github.com",
            "",
        ),
        (
            "fetch with blocked_domains",
            "- type: fetch\n  blocked_domains:\n    - 169.254.169.254",
            "",
        ),
        (
            "fetch with both is rejected",
            "- type: fetch\n  allowed_domains:\n    - docker.com\n  blocked_domains:\n    - example.com",
            "allowed_domains and blocked_domains are mutually exclusive",
        ),
        (
            "allowed_domains on non-fetch toolset is rejected",
            "- type: shell\n  allowed_domains:\n    - docker.com",
            "allowed_domains can only be used with type 'fetch'",
        ),
        (
            "blocked_domains on non-fetch toolset is rejected",
            "- type: shell\n  blocked_domains:\n    - docker.com",
            "blocked_domains can only be used with type 'fetch'",
        ),
        (
            "allow_private_ips on unsupported toolset is rejected",
            "- type: shell\n  allow_private_ips: true",
            PRIVATE_IPS_ERR,
        ),
        (
            "allow_private_ips on fetch toolset is accepted",
            "- type: fetch\n  allow_private_ips: true",
            "",
        ),
        (
            "allow_private_ips on api toolset is accepted",
            "- type: api\n  allow_private_ips: true\n  api_config:\n    name: probe\n    method: GET\n    endpoint: http://10.0.0.1/health\n    instruction: probe",
            "",
        ),
        (
            "allow_private_ips on openapi toolset is accepted",
            "- type: openapi\n  url: http://10.0.0.1/openapi.json\n  allow_private_ips: true",
            "",
        ),
        (
            "allow_private_ips on a2a toolset is accepted",
            "- type: a2a\n  url: http://10.0.0.1/.well-known/agent-card.json\n  allow_private_ips: true",
            "",
        ),
        (
            "allow_private_ips on remote mcp toolset is accepted",
            "- type: mcp\n  allow_private_ips: true\n  remote:\n    url: \"https://mcp.example.com/mcp\"\n    transport_type: streamable",
            "",
        ),
        (
            "allow_private_ips on local mcp command is rejected",
            "- type: mcp\n  allow_private_ips: true\n  command: docker",
            PRIVATE_IPS_ERR,
        ),
        (
            "empty allowed_domains entry is rejected",
            "- type: fetch\n  allowed_domains:\n    - \"\"\n    - docker.com",
            "allowed_domains[0] must not be empty",
        ),
        (
            "whitespace-only blocked_domains entry is rejected",
            "- type: fetch\n  blocked_domains:\n    - \"   \"",
            "blocked_domains[0] must not be empty",
        ),
        (
            "fetch with wildcard subdomain pattern",
            "- type: fetch\n  allowed_domains:\n    - \"*.example.com\"",
            "",
        ),
        (
            "fetch with ipv4 CIDR pattern",
            "- type: fetch\n  blocked_domains:\n    - 169.254.0.0/16\n    - 10.0.0.0/8",
            "",
        ),
        (
            "fetch with ipv6 CIDR pattern",
            "- type: fetch\n  blocked_domains:\n    - \"fc00::/7\"\n    - \"::1/128\"",
            "",
        ),
        (
            "malformed CIDR is rejected",
            "- type: fetch\n  blocked_domains:\n    - 10.0.0.0/33",
            "not a valid CIDR",
        ),
        (
            "interior wildcard is rejected",
            "- type: fetch\n  allowed_domains:\n    - \"foo.*\"",
            WILDCARD_ERR,
        ),
        (
            "double wildcard is rejected",
            "- type: fetch\n  allowed_domains:\n    - \"*.*.example.com\"",
            WILDCARD_ERR,
        ),
        (
            "bare star is rejected",
            "- type: fetch\n  allowed_domains:\n    - \"*\"",
            WILDCARD_ERR,
        ),
        // Extra: unicode (IDN) domains are plain host patterns.
        (
            "unicode domain is accepted",
            "- type: fetch\n  allowed_domains:\n    - \"bücher.example\"",
            "",
        ),
    ]);
}

#[test]
fn toolset_validate_fetch_headers() {
    check_toolset_cases(&[
        (
            "fetch with headers is accepted",
            "- type: fetch\n  headers:\n    Authorization: \"Bearer token\"\n    X-Api-Key: \"key-123\"",
            "",
        ),
        (
            "openapi with headers is accepted",
            "- type: openapi\n  url: https://api.example.com/openapi.json\n  headers:\n    Authorization: \"Bearer token\"",
            "",
        ),
        (
            "a2a with headers is accepted",
            "- type: a2a\n  url: https://a2a.example.com\n  headers:\n    Authorization: \"Bearer token\"",
            "",
        ),
        (
            "headers on shell toolset is rejected",
            "- type: shell\n  headers:\n    Authorization: \"Bearer token\"",
            "headers can only be used with type 'openapi', 'a2a' or 'fetch'",
        ),
    ]);
}

#[test]
fn toolset_validate_mcp_catalog_server_lists() {
    check_toolset_cases(&[
        (
            "mcp_catalog with allowed_servers",
            "- type: mcp_catalog\n  allowed_servers:\n    - docker-docs\n    - microsoft-learn",
            "",
        ),
        (
            "mcp_catalog with blocked_servers",
            "- type: mcp_catalog\n  blocked_servers:\n    - gitmcp",
            "",
        ),
        (
            "mcp_catalog with both lists is accepted",
            "- type: mcp_catalog\n  allowed_servers:\n    - docker-docs\n    - gitmcp\n  blocked_servers:\n    - gitmcp",
            "",
        ),
        (
            "allowed_servers on non-mcp_catalog toolset is rejected",
            "- type: shell\n  allowed_servers:\n    - docker-docs",
            "allowed_servers can only be used with type 'mcp_catalog'",
        ),
        (
            "blocked_servers on non-mcp_catalog toolset is rejected",
            "- type: shell\n  blocked_servers:\n    - docker-docs",
            "blocked_servers can only be used with type 'mcp_catalog'",
        ),
        (
            "empty allowed_servers entry is rejected",
            "- type: mcp_catalog\n  allowed_servers:\n    - \"\"\n    - docker-docs",
            "allowed_servers[0] must not be empty",
        ),
        (
            "whitespace-only blocked_servers entry is rejected",
            "- type: mcp_catalog\n  blocked_servers:\n    - \"   \"",
            "blocked_servers[0] must not be empty",
        ),
    ]);
}

fn oauth_toolset(redirect: &str) -> String {
    format!(
        "- type: mcp\n  remote:\n    url: https://mcp.example.com/sse\n    oauth:\n      clientId: cid\n      callbackRedirectURL: {redirect}"
    )
}

#[test]
fn toolset_validate_mcp_remote_oauth_callback_redirect_url() {
    let cases = [
        (
            "callbackRedirectURL absolute URL is accepted",
            "https://redirect.example.com/cb",
            "",
        ),
        (
            "callbackRedirectURL with placeholder is accepted",
            "\"https://redirect.example.com/cb?port=${callbackPort}\"",
            "",
        ),
        (
            "http on loopback is accepted",
            "\"http://localhost:${callbackPort}/cb\"",
            "",
        ),
        (
            "http on non-loopback host is rejected",
            "\"http://redirect.example.com/cb\"",
            "must use https for non-loopback hosts",
        ),
        (
            "javascript scheme is rejected",
            "\"javascript:alert(1)\"",
            "must be an absolute URL",
        ),
        (
            "ftp scheme is rejected",
            "\"ftp://example.com/cb\"",
            "scheme must be http or https",
        ),
        (
            "relative callbackRedirectURL is rejected",
            "/just/a/path",
            "oauth callbackRedirectURL must be an absolute URL",
        ),
        (
            "garbage callbackRedirectURL is rejected",
            "\"://bad-url\"",
            "oauth callbackRedirectURL must be an absolute URL",
        ),
    ];
    let bodies: Vec<String> = cases.iter().map(|(_, r, _)| oauth_toolset(r)).collect();
    let rows: Vec<_> = cases
        .iter()
        .zip(&bodies)
        .map(|((n, _, e), b)| (*n, b.as_str(), *e))
        .collect();
    check_toolset_cases(&rows);
}
