//! Go `pkg/config/legacy` has no tests; these pin the document-based port.
//! End-to-end migration tests live in ruagent-configload (Go config_test.go).

use super::*;
use crate::versions::versions;

fn load(data: &str) -> Result<latest::Config> {
    let (parsers, upgraders) = versions(Some(register));
    let v = crate::strict::parse_document(data.as_bytes())
        .ok()
        .and_then(|d| d.get("version").and_then(|v| v.as_str().map(str::to_string)))
        .unwrap_or_else(|| latest::VERSION.to_string());
    let mut c = parsers[&v](data.as_bytes())?;
    for u in &upgraders {
        c = u(c, data.as_bytes())?;
    }
    match c {
        Parsed::Latest(c) => Ok(*c),
        Parsed::Legacy { version, .. } => panic!("stuck at v{version}"),
    }
}

#[test]
fn registers_every_frozen_version() {
    let (parsers, upgraders) = versions(Some(register));
    let keys: Vec<&str> = parsers.keys().map(String::as_str).collect();
    let mut want: Vec<String> = (0..=15).map(|n| n.to_string()).collect();
    want.push(latest::VERSION.to_string());
    want.sort();
    assert_eq!(keys, want);
    assert_eq!(upgraders.len(), 17);
}

#[test]
fn v0_flags_become_toolsets() {
    let cfg = load(
        "version: \"0\"\nmodels:\n  gpt:\n    type: openai\n    model: gpt-4o\nagents:\n  root:\n    model: gpt\n    todo:\n      shared: true\n    think: true\n    memory:\n      path: dev_memory.db\n    toolsets:\n      - type: mcp\n        command: x\n",
    )
    .unwrap();
    assert_eq!(cfg.models["gpt"].provider, "openai");
    let types: Vec<&str> = cfg.agents[0].toolsets.iter().map(|t| t.r#type.as_str()).collect();
    assert_eq!(types, ["todo", "think", "memory", "mcp"]);
    assert!(cfg.agents[0].toolsets[0].shared);
    assert_eq!(cfg.agents[0].toolsets[2].path, "dev_memory.db");
}

#[test]
fn v0_todo_bool_is_not_shared() {
    let cfg = load("version: \"0\"\nagents:\n  root:\n    model: openai/gpt-4o\n    todo: true\n").unwrap();
    assert_eq!(cfg.agents[0].toolsets[0].r#type, "todo");
    assert!(!cfg.agents[0].toolsets[0].shared);
}

#[test]
fn v1_env_is_rejected_by_v2() {
    let err = load("version: \"1\"\nenv:\n  A: b\nagents:\n  root:\n    model: openai/gpt-4o\n").unwrap_err();
    assert_eq!(err.to_string(), "top-level Env is not supported anymore");
}

#[test]
fn v6_agent_rag_becomes_toolsets() {
    let cfg = load("version: \"6\"\nagents:\n  root:\n    model: openai/gpt-4o\n    rag: [docs]\n").unwrap();
    let ts = &cfg.agents[0].toolsets[0];
    assert_eq!((ts.r#type.as_str(), ts.r#ref.as_str()), ("rag", "docs"));
}

#[test]
fn keys_follow_each_version() {
    let shell = "agents:\n  root:\n    model: openai/gpt-4o\n    toolsets:\n      - type: shell\n        safer: true\n";
    assert!(parse_v14(format!("version: \"14\"\n{shell}").as_bytes()).is_ok());
    let err = parse_v15(format!("version: \"15\"\n{shell}").as_bytes()).unwrap_err();
    assert!(err.to_string().contains("unknown field \"safer\""), "{err}");

    let instr = "agents:\n  root:\n    model: openai/gpt-4o\n    instruction_file: p.md\n";
    assert!(parse_v10(format!("version: \"10\"\n{instr}").as_bytes()).is_err());
    assert!(parse_v11(format!("version: \"11\"\n{instr}").as_bytes()).is_ok());

    let err = parse_v3(b"version: \"3\"\ntypo: 1\n").unwrap_err();
    assert_eq!(err.to_string(), "unknown field \"typo\"");
}

#[test]
fn removed_fields_are_dropped_on_upgrade() {
    let cfg = load("version: \"14\"\nagents:\n  root:\n    model: openai/gpt-4o\n    toolsets:\n      - type: shell\n        safer: true\n").unwrap();
    assert_eq!(cfg.agents[0].toolsets[0].r#type, "shell");
}

#[test]
fn agent_order_is_preserved() {
    let cfg = load("version: \"3\"\nagents:\n  zed:\n    model: openai/gpt-4o\n  alpha:\n    model: openai/gpt-4o\n").unwrap();
    let names: Vec<&str> = cfg.agents.names().collect();
    assert_eq!(names, ["zed", "alpha"]);
}

#[test]
fn malformed_and_empty_documents() {
    assert!(parse_v5(b"version: \"5\"\nagents: [").is_err());
    assert!(parse_v5(b"").is_ok());
    assert!(parse_v5(b"- a\n").is_err());
}

#[test]
fn latest_documents_pass_through() {
    let c = upgrade_v3(Parsed::Latest(Box::default()), b"").unwrap();
    assert!(matches!(c, Parsed::Latest(_)));
    let c = upgrade_to_latest(Parsed::Legacy { version: 3, doc: Value::Null }, b"").unwrap();
    assert!(matches!(c, Parsed::Legacy { version: 3, .. }));
}
