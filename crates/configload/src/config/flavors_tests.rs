//! Port of `pkg/config/flavors_test.go`.
//!
//! Go's `loadFlavored` always passes `WithVersions(legacy.Register)`. Until
//! `ruagent_config::legacy` lands, documents without a `version` (latest)
//! run now; the ones pinned to legacy versions 12/13 are `#[ignore]`d.

use super::*;
use crate::config::{load, new_bytes_source, LoadOptions};
use ruagent_config::latest;
use ruagent_core::Context;

const FLAVORED_CONFIG: &str = r#"version: "13"
agents:
  root:
    model: claude
    description: base description
    instruction: base instruction
    sub_agents: [helper]
  helper:
    model: claude
    instruction: helper instruction
models:
  claude:
    provider: anthropic
    model: claude-sonnet-5-5
    max_tokens: 1000
flavors:
  cheap:
    models:
      claude:
        model: claude-3-5-haiku-latest
  verbose:
    agents:
      root:
        description: verbose description
  drop-max-tokens:
    models:
      claude:
        max_tokens: null
  empty:
"#;

async fn load_flavored(doc: &str, flavors: &[&str]) -> crate::error::Result<latest::Config> {
    let ctx = Context::background();
    let src = new_bytes_source("config.yaml", doc.as_bytes().to_vec());
    let opts = LoadOptions::new()
        .with_flavors(flavors.iter().copied())
        .with_versions(Some(ruagent_config::legacy::register));
    load(&ctx, &*src, opts).await
}

fn err_text(r: crate::error::Result<latest::Config>) -> String {
    match r {
        Ok(_) => panic!("expected an error"),
        Err(e) => e.to_string(),
    }
}

#[tokio::test]
async fn flavors_ignored_when_none_enabled() {
    let cfg = load_flavored(FLAVORED_CONFIG, &[]).await.unwrap();
    assert_eq!(cfg.models["claude"].model, "claude-sonnet-5-5");
    assert_eq!(cfg.agents.first().description, "base description");
    assert_eq!(cfg.flavors.len(), 4);
}

#[tokio::test]
async fn flavors_applied() {
    let cfg = load_flavored(FLAVORED_CONFIG, &["cheap", "verbose"])
        .await
        .unwrap();

    // Patched values.
    assert_eq!(cfg.models["claude"].model, "claude-3-5-haiku-latest");
    assert_eq!(cfg.agents.first().description, "verbose description");

    // Untouched siblings survive the merge.
    assert_eq!(cfg.models["claude"].provider, "anthropic");
    assert_eq!(cfg.agents.first().instruction, "base instruction");
    assert_eq!(cfg.agents.first().sub_agents, vec!["helper"]);

    // Agent declaration order is preserved: root stays the default agent.
    assert_eq!(cfg.agents.first().name, "root");
}

#[tokio::test]
async fn flavors_order_matters() {
    let config = format!(
        "{FLAVORED_CONFIG}  expensive:\n    models:\n      claude:\n        model: claude-opus-4-5\n"
    );

    let cfg = load_flavored(&config, &["cheap", "expensive"]).await.unwrap();
    assert_eq!(cfg.models["claude"].model, "claude-opus-4-5");

    let cfg = load_flavored(&config, &["expensive", "cheap"]).await.unwrap();
    assert_eq!(cfg.models["claude"].model, "claude-3-5-haiku-latest");
}

#[tokio::test]
async fn flavors_null_deletes_key() {
    let cfg = load_flavored(FLAVORED_CONFIG, &["drop-max-tokens"])
        .await
        .unwrap();
    assert!(cfg.models["claude"].max_tokens.is_none());
}

#[tokio::test]
async fn flavors_unknown_ignored() {
    let cfg = load_flavored(FLAVORED_CONFIG, &["does-not-exist", "cheap"])
        .await
        .unwrap();
    assert_eq!(cfg.models["claude"].model, "claude-3-5-haiku-latest");
}

#[tokio::test]
async fn flavors_empty_is_no_op() {
    let cfg = load_flavored(FLAVORED_CONFIG, &["empty"]).await.unwrap();
    assert_eq!(cfg.models["claude"].model, "claude-sonnet-5-5");
}

/// Not in Go: the version-13 scenarios above, re-run on the latest version
/// so the merge semantics are covered before `legacy` lands.
#[tokio::test]
async fn flavors_scenarios_on_latest_version() {
    let config = FLAVORED_CONFIG.replacen(r#"version: "13""#, r#"version: "16""#, 1);
    let with_expensive = format!(
        "{config}  expensive:\n    models:\n      claude:\n        model: claude-opus-4-5\n"
    );

    let cfg = load_flavored(&config, &[]).await.unwrap();
    assert_eq!(cfg.models["claude"].model, "claude-sonnet-5-5", "none enabled");
    assert_eq!(cfg.flavors.len(), 4, "none enabled");

    let cfg = load_flavored(&config, &["cheap", "verbose"]).await.unwrap();
    assert_eq!(cfg.models["claude"].model, "claude-3-5-haiku-latest", "applied");
    assert_eq!(cfg.agents.first().description, "verbose description", "applied");
    assert_eq!(cfg.models["claude"].provider, "anthropic", "applied");
    assert_eq!(cfg.agents.first().instruction, "base instruction", "applied");
    assert_eq!(cfg.agents.first().sub_agents, vec!["helper"], "applied");
    assert_eq!(cfg.agents.first().name, "root", "applied");

    let cfg = load_flavored(&with_expensive, &["cheap", "expensive"]).await.unwrap();
    assert_eq!(cfg.models["claude"].model, "claude-opus-4-5", "order a");
    let cfg = load_flavored(&with_expensive, &["expensive", "cheap"]).await.unwrap();
    assert_eq!(cfg.models["claude"].model, "claude-3-5-haiku-latest", "order b");

    let cfg = load_flavored(&config, &["drop-max-tokens"]).await.unwrap();
    assert!(cfg.models["claude"].max_tokens.is_none(), "null deletes");

    let cfg = load_flavored(&config, &["does-not-exist", "cheap"]).await.unwrap();
    assert_eq!(cfg.models["claude"].model, "claude-3-5-haiku-latest", "unknown");

    let cfg = load_flavored(&config, &["empty"]).await.unwrap();
    assert_eq!(cfg.models["claude"].model, "claude-sonnet-5-5", "empty");
}

#[tokio::test]
async fn flavors_enabled_on_config_without_flavors() {
    let config = "agents:\n  root:\n    model: openai/gpt-5\n    instruction: hello\n";
    let cfg = load_flavored(config, &["cheap"]).await.unwrap();
    assert_eq!(cfg.agents.first().model, "openai/gpt-5");
}

#[tokio::test]
async fn flavors_must_be_mappings() {
    let config = "agents:\n  root:\n    model: openai/gpt-5\n    instruction: hello\nflavors:\n  bad: [not, a, mapping]\n";
    let err = err_text(load_flavored(config, &["bad"]).await);
    assert!(
        err.contains(r#"flavor "bad" must be a mapping"#),
        "{err}"
    );
}

const APPEND_CONFIG: &str = r#"agents:
  root:
    model: openai/gpt-5
    instruction: hello
    toolsets:
      - type: think
flavors:
  with-shell:
    agents:
      root:
        toolsets+:
          - type: shell
  with-prompts:
    agents:
      root:
        add_prompt_files+:
          - extra.md
  bad-append:
    agents:
      root:
        toolsets+:
          type: shell
  scalar-append:
    agents:
      root:
        model+:
          - extra
  mapping-append:
    agents+:
      - extra
  more-instruction:
    agents:
      root:
        instruction+:
          - |
            Also: be brief.
"#;

#[tokio::test]
async fn flavors_append_to_array() {
    let cfg = load_flavored(APPEND_CONFIG, &["with-shell"]).await.unwrap();
    let toolsets = &cfg.agents.first().toolsets;
    assert_eq!(toolsets.len(), 2);
    assert_eq!(toolsets[0].r#type, "think");
    assert_eq!(toolsets[1].r#type, "shell");
}

#[tokio::test]
async fn flavors_append_creates_array() {
    let cfg = load_flavored(APPEND_CONFIG, &["with-prompts"]).await.unwrap();
    assert_eq!(cfg.agents.first().add_prompt_files, vec!["extra.md"]);
}

#[tokio::test]
async fn flavors_append_requires_sequence_patch() {
    let err = err_text(load_flavored(APPEND_CONFIG, &["bad-append"]).await);
    assert!(err.contains(r#"applying flavor "bad-append""#), "{err}");
    assert!(
        err.contains(r#"append key "toolsets+": value must be a sequence"#),
        "{err}"
    );
}

#[tokio::test]
async fn flavors_append_promotes_scalar_base() {
    // The patch itself succeeds ("openai/gpt-5" becomes ["openai/gpt-5",
    // "extra"]); the resulting document then fails validation like any
    // hand-written config with a list where a string belongs.
    let err = err_text(load_flavored(APPEND_CONFIG, &["scalar-append"]).await);
    // Deviation: Go's goccy error names the field ("...AgentConfig.model...");
    // ruagent_config's agent decoder reports only the type mismatch.
    assert!(
        err.contains("model") || err.contains("invalid type: sequence, expected a string"),
        "{err}"
    );
    assert!(!err.contains("applying flavor"), "{err}");
}

#[tokio::test]
async fn flavors_append_rejects_mapping_base() {
    let err = err_text(load_flavored(APPEND_CONFIG, &["mapping-append"]).await);
    assert!(err.contains(r#"applying flavor "mapping-append""#), "{err}");
    assert!(
        err.contains(r#"existing value for "agents" is a mapping, not a sequence"#),
        "{err}"
    );
}

#[tokio::test]
async fn flavors_append_to_instruction() {
    let cfg = load_flavored(APPEND_CONFIG, &["more-instruction"])
        .await
        .unwrap();
    assert_eq!(cfg.agents.first().instruction, "hello\n\nAlso: be brief.\n");
}

const REMOVE_CONFIG: &str = r#"agents:
  root:
    model: claude
    instruction: hello
    sub_agents: [helper, checker]
    toolsets:
      - type: think
      - type: shell
      - type: script
        shell:
          hello:
            cmd: echo hello
            description: says hello
  helper:
    model: claude
    instruction: helper
  checker:
    model: claude
    instruction: checker
models:
  claude:
    provider: anthropic
    model: claude-sonnet-5-5
  spare:
    provider: openai
    model: gpt-5
flavors:
  no-shell:
    agents:
      root:
        toolsets-:
          - type: shell
  no-checker:
    agents:
      root:
        sub_agents-:
          - checker
  no-spare-model:
    models-:
      - spare
  remove-absent:
    agents:
      root:
        handoffs-:
          - nobody
  bad-remove:
    agents:
      root:
        toolsets-:
          type: shell
  scalar-remove:
    agents:
      root:
        model-:
          - claude
"#;

#[tokio::test]
async fn flavors_remove_from_array_by_subset_match() {
    let cfg = load_flavored(REMOVE_CONFIG, &["no-shell"]).await.unwrap();
    let toolsets = &cfg.agents.first().toolsets;
    assert_eq!(toolsets.len(), 2);
    assert_eq!(toolsets[0].r#type, "think");
    assert_eq!(toolsets[1].r#type, "script");
}

#[tokio::test]
async fn flavors_remove_from_array_by_value() {
    let cfg = load_flavored(REMOVE_CONFIG, &["no-checker"]).await.unwrap();
    assert_eq!(cfg.agents.first().sub_agents, vec!["helper"]);
}

#[tokio::test]
async fn flavors_remove_from_mapping_by_key() {
    let cfg = load_flavored(REMOVE_CONFIG, &["no-spare-model"])
        .await
        .unwrap();
    assert!(!cfg.models.contains_key("spare"));
    assert!(cfg.models.contains_key("claude"));
}

#[tokio::test]
async fn flavors_remove_absent_key_is_no_op() {
    let cfg = load_flavored(REMOVE_CONFIG, &["remove-absent"])
        .await
        .unwrap();
    assert!(cfg.agents.first().handoffs.is_empty());
}

#[tokio::test]
async fn flavors_remove_requires_sequence_patch() {
    let err = err_text(load_flavored(REMOVE_CONFIG, &["bad-remove"]).await);
    assert!(err.contains(r#"applying flavor "bad-remove""#), "{err}");
    assert!(
        err.contains(r#"remove key "toolsets-": value must be a sequence"#),
        "{err}"
    );
}

#[tokio::test]
async fn flavors_remove_requires_sequence_or_mapping_base() {
    let err = err_text(load_flavored(REMOVE_CONFIG, &["scalar-remove"]).await);
    assert!(
        err.contains(r#"existing value for "model" is not a sequence or mapping"#),
        "{err}"
    );
}

#[tokio::test]
async fn flavors_rejected_on_older_versions() {
    let config = r#"version: "12"
agents:
  root:
    model: openai/gpt-5
    instruction: hello
flavors:
  cheap:
    agents:
      root:
        model: openai/gpt-5-mini
"#;
    let err = err_text(load_flavored(config, &[]).await);
    assert!(err.contains("unknown field"), "{err}");
    assert!(err.contains("config version 13"), "{err}");
}

// A patch adding a brand-new mapping must still get the full merge treatment:
// nested `+`/`-`/null keys inside it are operators, not literal keys.
#[tokio::test]
async fn flavors_operators_inside_new_mapping() {
    let config = r#"agents:
  root:
    model: openai/gpt-5
    instruction: hello
flavors:
  extra-agent:
    agents:
      extra:
        model: openai/gpt-5
        instruction: extra
        toolsets+:
          - type: shell
        sub_agents-:
          - nobody
        description:
"#;
    let cfg = load_flavored(config, &["extra-agent"]).await.unwrap();
    assert_eq!(cfg.agents.0.len(), 2);
    let extra = &cfg.agents.0[1];
    assert_eq!(extra.name, "extra");
    assert_eq!(extra.toolsets.len(), 1);
    assert_eq!(extra.toolsets[0].r#type, "shell");
    assert!(extra.sub_agents.is_empty());
    assert!(extra.description.is_empty());
}

#[tokio::test]
async fn flavors_preserve_multiline_strings() {
    let config = concat!(
        "agents:\n",
        "  root:\n",
        "    model: openai/gpt-5\n",
        "    instruction: |\n",
        "      line one\n",
        "      line two: with colon\n",
        "flavors:\n",
        "  rename:\n",
        "    agents:\n",
        "      root:\n",
        "        description: patched\n",
    );
    let cfg = load_flavored(config, &["rename"]).await.unwrap();
    assert_eq!(
        cfg.agents.first().instruction,
        "line one\nline two: with colon\n"
    );
    assert_eq!(cfg.agents.first().description, "patched");
}

#[tokio::test]
async fn flavors_remove_mapping_entry_must_be_key_name() {
    let config = r#"agents:
  root:
    model: claude
    instruction: hello
models:
  claude:
    provider: anthropic
    model: claude-sonnet-5-5
flavors:
  bad:
    models-:
      - provider: anthropic
"#;
    let err = err_text(load_flavored(config, &["bad"]).await);
    assert!(
        err.contains(
            r#"remove key "models-": entries must be key names when removing from a mapping"#
        ),
        "{err}"
    );
}

// --- Edge cases (not in Go) ------------------------------------------------

#[test]
fn apply_flavors_no_flavors_returns_input_unchanged() {
    // Even malformed YAML passes through untouched when nothing is enabled.
    let data = b"agents: [unclosed";
    assert_eq!(apply_flavors(data, &[]).unwrap(), data.to_vec());
}

#[test]
fn apply_flavors_undefined_flavor_returns_input_unchanged() {
    let data = b"agents:\n  root:\n    model: openai/gpt-5   # keep comment\n";
    let out = apply_flavors(data, &["missing".to_string()]).unwrap();
    assert_eq!(out, data.to_vec());
}

#[test]
fn apply_flavors_malformed_yaml_errors() {
    let err = apply_flavors(b"agents: [unclosed", &["x".to_string()]).unwrap_err();
    assert!(
        err.to_string().starts_with("parsing config file for flavors"),
        "{err}"
    );
}

#[test]
fn apply_flavors_non_mapping_document_errors() {
    let err = apply_flavors(b"- a\n- b\n", &["x".to_string()]).unwrap_err();
    assert!(err.to_string().contains("parsing config file for flavors"), "{err}");
}

#[test]
fn apply_flavors_empty_document_is_no_op() {
    assert_eq!(apply_flavors(b"", &["x".to_string()]).unwrap(), b"".to_vec());
}

#[test]
fn apply_flavors_preserves_unicode() {
    let data = "agents:\n  root:\n    instruction: \"héllo 世界 🚀\"\nflavors:\n  u:\n    agents:\n      root:\n        description: \"ünïcødé ✓\"\n";
    let out = apply_flavors(data.as_bytes(), &["u".to_string()]).unwrap();
    let got: serde_yaml::Value = serde_yaml::from_slice(&out).unwrap();
    assert_eq!(got["agents"]["root"]["instruction"], "héllo 世界 🚀");
    assert_eq!(got["agents"]["root"]["description"], "ünïcødé ✓");
}

#[test]
fn apply_flavors_later_patch_cannot_redefine_flavors() {
    // `first` rewrites the `second` flavor, but the snapshot taken before
    // patching still applies the original definition.
    let data = "a: 0\nflavors:\n  first:\n    flavors:\n      second:\n        a: 99\n  second:\n    a: 2\n";
    let out = apply_flavors(data.as_bytes(), &["first".into(), "second".into()]).unwrap();
    let got: serde_yaml::Value = serde_yaml::from_slice(&out).unwrap();
    assert_eq!(got["a"], 2);
}

#[test]
fn merge_patch_remove_from_null_base_is_no_op() {
    let base: serde_yaml::Value = serde_yaml::from_str("items: null\n").unwrap();
    let patch: Mapping = serde_yaml::from_str("items-: [x]\n").unwrap();
    let got = merge_patch(base, &patch).unwrap();
    assert_eq!(got["items"], serde_yaml::Value::Null);
}

#[test]
fn merge_patch_append_to_null_base_creates_sequence() {
    let base: serde_yaml::Value = serde_yaml::from_str("items: null\n").unwrap();
    let patch: Mapping = serde_yaml::from_str("items+: [x]\n").unwrap();
    let got = merge_patch(base, &patch).unwrap();
    let want: serde_yaml::Value = serde_yaml::from_str("[x]").unwrap();
    assert_eq!(got["items"], want);
}
