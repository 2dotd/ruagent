//! Ports of `pkg/config/overrides_test.go` and the override tests in
//! `pkg/config/config_test.go`.

use std::collections::BTreeMap;
use std::sync::Arc;

use ruagent_config::latest::{AgentConfig, Agents, Config, HarnessConfig, ModelConfig, RoutingRule};

use super::*;

fn agent(name: &str, model: &str) -> AgentConfig {
    AgentConfig {
        name: name.into(),
        model: model.into(),
        ..Default::default()
    }
}

fn model(provider: &str, name: &str, parallel: Option<bool>) -> ModelConfig {
    ModelConfig {
        provider: provider.into(),
        model: name.into(),
        parallel_tool_calls: parallel,
        ..Default::default()
    }
}

fn config(agents: Vec<AgentConfig>, models: Vec<(&str, ModelConfig)>) -> Config {
    // Config has a private field, so struct-update syntax is unavailable.
    let mut cfg = Config::default();
    cfg.agents = Agents(agents);
    cfg.models = models.into_iter().map(|(k, v)| (k.to_string(), v)).collect();
    cfg
}

fn strings(v: &[&str]) -> Vec<String> {
    v.iter().map(|s| s.to_string()).collect()
}

fn policy_for(cfg: &Config, agent: &str, model_ref: &str) -> Option<bool> {
    let mut m = cfg.models.get(model_ref).cloned().unwrap_or_default();
    apply_model_override_policy(cfg, agent, model_ref, &mut m);
    m.parallel_tool_calls
}

#[test]
fn test_apply_model_overrides_inherits_parallel_tool_calls() {
    struct Case {
        name: &'static str,
        agents: Vec<AgentConfig>,
        models: Vec<(&'static str, ModelConfig)>,
        overrides: Vec<String>,
        want_models: Vec<(&'static str, &'static str)>,
        want_values: Vec<(&'static str, Option<bool>)>,
    }
    let harness = AgentConfig {
        name: "harness".into(),
        harness: Some(HarnessConfig {
            r#type: "codex".into(),
            ..Default::default()
        }),
        ..Default::default()
    };
    let cases = vec![
        Case {
            name: "inherits false into inline target",
            agents: vec![agent("root", "configured")],
            models: vec![("configured", model("openai", "configured", Some(false)))],
            overrides: strings(&["openai/replacement"]),
            want_models: vec![("root", "openai/replacement")],
            want_values: vec![("root", Some(false))],
        },
        Case {
            name: "inherits true into inline target",
            agents: vec![agent("root", "configured")],
            models: vec![("configured", model("openai", "configured", Some(true)))],
            overrides: strings(&["openai/replacement"]),
            want_models: vec![("root", "openai/replacement")],
            want_values: vec![("root", Some(true))],
        },
        Case {
            name: "named target explicit value wins",
            agents: vec![agent("root", "configured")],
            models: vec![
                ("configured", model("openai", "configured", Some(false))),
                ("replacement", model("openai", "replacement", Some(true))),
            ],
            overrides: strings(&["replacement"]),
            want_models: vec![("root", "replacement")],
            want_values: vec![("root", Some(true))],
        },
        Case {
            name: "named target omitted value wins",
            agents: vec![agent("root", "configured")],
            models: vec![
                ("configured", model("openai", "configured", Some(false))),
                ("replacement", model("openai", "replacement", None)),
            ],
            overrides: strings(&["replacement"]),
            want_models: vec![("root", "replacement")],
            want_values: vec![("root", None)],
        },
        Case {
            name: "source omitted does not inherit",
            agents: vec![agent("root", "configured")],
            models: vec![("configured", model("openai", "configured", None))],
            overrides: strings(&["openai/replacement"]),
            want_models: vec![("root", "openai/replacement")],
            want_values: vec![("root", None)],
        },
        Case {
            name: "shared target isolates per-agent policy",
            agents: vec![agent("root", "serial"), agent("worker", "parallel"), agent("unset", "unset")],
            models: vec![
                ("serial", model("openai", "serial", Some(false))),
                ("parallel", model("openai", "parallel", Some(true))),
                ("unset", model("openai", "unset", None)),
            ],
            overrides: strings(&["openai/replacement"]),
            want_models: vec![
                ("root", "openai/replacement"),
                ("worker", "openai/replacement"),
                ("unset", "openai/replacement"),
            ],
            want_values: vec![("root", Some(false)), ("worker", Some(true)), ("unset", None)],
        },
        Case {
            name: "excludes harness router alloy selector unresolved and providerless sources",
            agents: vec![
                harness,
                agent("router", "router"),
                agent("alloy", "alloy"),
                agent("selector", "selector"),
                agent("missing", "missing"),
                agent("providerless", "providerless"),
                agent("csv", "csv"),
            ],
            models: vec![
                (
                    "router",
                    ModelConfig {
                        provider: "openai".into(),
                        routing: vec![RoutingRule {
                            model: "leaf".into(),
                            ..Default::default()
                        }],
                        parallel_tool_calls: Some(false),
                        ..Default::default()
                    },
                ),
                ("alloy", model("", "leaf,leaf2", Some(false))),
                (
                    "selector",
                    ModelConfig {
                        provider: "openai".into(),
                        first_available: Some(vec!["leaf".into()]),
                        parallel_tool_calls: Some(false),
                        ..Default::default()
                    },
                ),
                ("providerless", model("", "leaf", Some(false))),
                ("csv", model("openai", "leaf,leaf2", Some(false))),
                ("leaf", model("openai", "leaf", None)),
                ("leaf2", model("openai", "leaf2", None)),
            ],
            overrides: strings(&["openai/replacement"]),
            want_models: ["harness", "router", "alloy", "selector", "missing", "providerless", "csv"]
                .into_iter()
                .map(|n| (n, "openai/replacement"))
                .collect(),
            want_values: ["harness", "router", "alloy", "selector", "missing", "providerless", "csv"]
                .into_iter()
                .map(|n| (n, None))
                .collect(),
        },
    ];

    for tc in cases {
        let name = tc.name;
        let original: BTreeMap<String, ModelConfig> =
            tc.models.iter().map(|(k, v)| (k.to_string(), v.clone())).collect();
        let want_models: BTreeMap<&str, &str> = tc.want_models.into_iter().collect();
        let want_values: BTreeMap<&str, Option<bool>> = tc.want_values.into_iter().collect();
        let mut cfg = config(tc.agents, tc.models);

        apply_model_overrides(&mut cfg, &tc.overrides).unwrap_or_else(|e| panic!("{name}: {e}"));

        // Go breaks after the first missing target, so at most one model is added.
        let mut expected_count = original.len();
        if want_models.values().any(|r| !original.contains_key(*r)) {
            expected_count += 1;
        }
        assert_eq!(cfg.models.len(), expected_count, "{name}: model count");
        for (k, v) in &original {
            assert_eq!(cfg.models.get(k), Some(v), "{name}: pre-existing model {k:?} mutated");
        }
        for a in cfg.agents.iter() {
            assert_eq!(a.model, want_models[a.name.as_str()], "{name}: model for {}", a.name);
            assert_eq!(
                policy_for(&cfg, &a.name, &a.model),
                want_values[a.name.as_str()],
                "{name}: parallel_tool_calls for {}",
                a.name
            );
        }
        for k in cfg.models.keys() {
            assert!(!k.contains("__cli_model_"), "{name}: synthetic model {k:?}");
        }
    }
}

#[test]
fn test_apply_model_overrides_repeated_same_override_is_idempotent() {
    let mut cfg = config(
        vec![agent("root", "configured")],
        vec![("configured", model("openai", "configured", Some(false)))],
    );
    let ov = strings(&["openai/first"]);

    apply_model_overrides(&mut cfg, &ov).unwrap();
    let first_state = cfg.internal_model_override_state().cloned().unwrap();
    let model_count = cfg.models.len();

    apply_model_overrides(&mut cfg, &ov).unwrap();
    let second_state = cfg.internal_model_override_state().unwrap();
    assert!(Arc::ptr_eq(&first_state, second_state), "state must be reused");
    assert_eq!(cfg.agents[0].model, "openai/first");
    assert_eq!(cfg.models.len(), model_count);
    assert_eq!(policy_for(&cfg, "root", "openai/first"), Some(false));
}

#[test]
fn test_apply_model_overrides_fresh_invocation_authority_and_drift() {
    let mut cfg = config(
        vec![agent("root", "configured")],
        vec![("configured", model("openai", "configured", Some(false)))],
    );

    apply_model_overrides(&mut cfg, &strings(&["openai/first"])).unwrap();
    assert_eq!(cfg.agents[0].model, "openai/first");

    // A raw target created by the previous call is authoritative on a changed call.
    apply_model_overrides(&mut cfg, &strings(&["root=openai/first"])).unwrap();
    assert_eq!(policy_for(&cfg, "root", "openai/first"), None);

    // A target added after the first call is authoritative on the next call.
    cfg.models.insert("named".into(), model("openai", "named", None));
    apply_model_overrides(&mut cfg, &strings(&["named"])).unwrap();
    assert_eq!(policy_for(&cfg, "root", "named"), None);

    // Unchanged expected post-state keeps the original source receipt.
    apply_model_overrides(&mut cfg, &strings(&["openai/second"])).unwrap();
    assert_eq!(policy_for(&cfg, "root", "openai/second"), Some(false));

    // External drift invalidates the receipt and snapshots the current source.
    cfg.models.get_mut("openai/second").unwrap().parallel_tool_calls = Some(true);
    apply_model_overrides(&mut cfg, &strings(&["openai/third"])).unwrap();
    assert_eq!(policy_for(&cfg, "root", "openai/third"), Some(true));
}

#[test]
fn test_apply_model_override_policy_requires_agent_and_real_ref() {
    let mut cfg = config(
        vec![agent("root", "configured")],
        vec![("configured", model("openai", "configured", Some(false)))],
    );
    apply_model_overrides(&mut cfg, &strings(&["openai/replacement"])).unwrap();

    for (agent_name, model_ref, want) in [
        ("root", "openai/replacement", Some(false)),
        ("other", "openai/replacement", None),
        ("root", "openai/other", None),
    ] {
        let mut m = model("openai", "replacement", None);
        apply_model_override_policy(&cfg, agent_name, model_ref, &mut m);
        assert_eq!(m.parallel_tool_calls, want, "agent={agent_name} ref={model_ref}");
    }
}

#[test]
fn test_is_concrete_model_config_requires_provider_and_model() {
    assert!(is_concrete_model_config(&model("openai", "gpt-5", None)));
    assert!(!is_concrete_model_config(&model("openai", "", None)));
    assert!(!is_concrete_model_config(&model("", "gpt-5", None)));
}

/// Go asserts `cfg.Models` stays nil; a Rust `BTreeMap` has no nil state, so
/// this checks it stays empty and no override state is attached.
#[test]
fn test_apply_model_overrides_no_overrides_preserves_nil_models() {
    let mut cfg = Config::default();
    apply_model_overrides(&mut cfg, &[]).unwrap();
    assert!(cfg.models.is_empty());
    assert!(cfg.internal_model_override_state().is_none());
}

/// Port of `TestApplyModelOverrides` (`config_test.go`).
#[test]
fn test_apply_model_overrides() {
    struct Case {
        name: &'static str,
        agents: Vec<(&'static str, &'static str)>,
        overrides: Vec<&'static str>,
        expected: Vec<(&'static str, &'static str)>,
        error: Option<&'static str>,
    }
    let two = vec![("root", "openai/gpt-4"), ("other", "anthropic/claude-3")];
    let three = vec![
        ("root", "openai/gpt-4"),
        ("other", "anthropic/claude-3"),
        ("third", "google/gemini-pro"),
    ];
    let cases = vec![
        Case {
            name: "global override",
            agents: two.clone(),
            overrides: vec!["google/gemini-pro"],
            expected: vec![("root", "google/gemini-pro"), ("other", "google/gemini-pro")],
            error: None,
        },
        Case {
            name: "single per-agent override",
            agents: two.clone(),
            overrides: vec!["other=google/gemini-pro"],
            expected: vec![("root", "openai/gpt-4"), ("other", "google/gemini-pro")],
            error: None,
        },
        Case {
            name: "multiple separate flags",
            agents: two.clone(),
            overrides: vec!["root=openai/gpt-5", "other=anthropic/claude-sonnet-4-0"],
            expected: vec![("root", "openai/gpt-5"), ("other", "anthropic/claude-sonnet-4-0")],
            error: None,
        },
        Case {
            name: "comma-separated format",
            agents: three.clone(),
            overrides: vec!["root=openai/gpt-5,other=anthropic/claude-sonnet-4-0"],
            expected: vec![
                ("root", "openai/gpt-5"),
                ("other", "anthropic/claude-sonnet-4-0"),
                ("third", "google/gemini-pro"),
            ],
            error: None,
        },
        Case {
            name: "mixed formats",
            agents: [three.clone(), vec![("reviewer", "openai/gpt-3.5-turbo")]].concat(),
            overrides: vec!["root=openai/gpt-5,other=anthropic/claude-4", "reviewer=google/gemini-1.5-pro"],
            expected: vec![
                ("root", "openai/gpt-5"),
                ("other", "anthropic/claude-4"),
                ("third", "google/gemini-pro"),
                ("reviewer", "google/gemini-1.5-pro"),
            ],
            error: None,
        },
        Case {
            name: "last override wins",
            agents: vec![("root", "openai/gpt-4")],
            overrides: vec!["root=openai/gpt-5", "root=anthropic/claude-4"],
            expected: vec![("root", "anthropic/claude-4")],
            error: None,
        },
        Case {
            name: "unknown agent error",
            agents: vec![("root", "openai/gpt-4")],
            overrides: vec!["nonexistent=openai/gpt-5"],
            expected: vec![],
            error: Some("unknown agent 'nonexistent'"),
        },
        Case {
            name: "empty model spec error",
            agents: vec![("root", "openai/gpt-4")],
            overrides: vec!["root="],
            expected: vec![],
            error: Some("empty model specification in override: root="),
        },
        Case {
            name: "empty global model spec is skipped",
            agents: vec![("root", "openai/gpt-4")],
            overrides: vec![""],
            expected: vec![("root", "openai/gpt-4")],
            error: None,
        },
        Case {
            name: "whitespace handling",
            agents: two.clone(),
            overrides: vec![" root = openai/gpt-5 , other = anthropic/claude-4 "],
            expected: vec![("root", "openai/gpt-5"), ("other", "anthropic/claude-4")],
            error: None,
        },
    ];

    for tc in cases {
        let name = tc.name;
        let mut cfg = config(tc.agents.iter().map(|(n, m)| agent(n, m)).collect(), vec![]);
        let result = apply_model_overrides(&mut cfg, &strings(&tc.overrides));
        match tc.error {
            Some(want) => {
                let err = result.expect_err(name).to_string();
                assert!(err.contains(want), "{name}: {err:?} should contain {want:?}");
            }
            None => {
                result.unwrap_or_else(|e| panic!("{name}: {e}"));
                let expected: BTreeMap<&str, &str> = tc.expected.into_iter().collect();
                for a in cfg.agents.iter() {
                    assert_eq!(a.model, expected[a.name.as_str()], "{name}: wrong model for agent {}", a.name);
                }
            }
        }
    }
}

/// Port of `TestApplyModelOverrides_AlloySpecNotSplit` (`config_test.go`).
#[test]
fn test_apply_model_overrides_alloy_spec_not_split() {
    let want_models = [
        ("openai/a", model("openai", "a", None)),
        ("anthropic/b", model("anthropic", "b", None)),
    ];
    for (name, ov, expected) in [
        (
            "agent-scoped alloy spec preserves its commas",
            "root=openai/a,anthropic/b",
            [("root", "openai/a,anthropic/b"), ("other", "anthropic/claude-3")],
        ),
        (
            "global alloy spec applies whole to every agent",
            "openai/a,anthropic/b",
            [("root", "openai/a,anthropic/b"), ("other", "openai/a,anthropic/b")],
        ),
    ] {
        let mut cfg = config(
            vec![agent("root", "openai/gpt-4"), agent("other", "anthropic/claude-3")],
            vec![],
        );
        apply_model_overrides(&mut cfg, &strings(&[ov])).unwrap_or_else(|e| panic!("{name}: {e}"));
        let expected: BTreeMap<&str, &str> = expected.into_iter().collect();
        for a in cfg.agents.iter() {
            assert_eq!(a.model, expected[a.name.as_str()], "{name}: wrong model for agent {}", a.name);
        }
        for (k, want) in &want_models {
            assert_eq!(cfg.models.get(*k), Some(want), "{name}: model {k:?} should be registered");
        }
    }
}

#[test]
fn edge_empty_agent_name_in_override_is_rejected() {
    let mut cfg = config(vec![agent("root", "openai/gpt-4")], vec![]);
    let err = apply_model_overrides(&mut cfg, &strings(&[" = openai/gpt-5"])).unwrap_err();
    assert_eq!(err.to_string(), "empty agent name in override: = openai/gpt-5");
}

#[test]
fn edge_whitespace_only_override_is_skipped() {
    let mut cfg = config(vec![agent("root", "openai/gpt-4")], vec![]);
    apply_model_overrides(&mut cfg, &strings(&["   \t"])).unwrap();
    assert_eq!(cfg.agents[0].model, "openai/gpt-4");
    assert!(cfg.models.contains_key("openai/gpt-4"));
}

#[test]
fn edge_unicode_agent_name_override() {
    let mut cfg = config(vec![agent("rööt", "openai/gpt-4"), agent("其他", "openai/gpt-4")], vec![]);
    apply_model_overrides(&mut cfg, &strings(&["rööt=anthropic/claude-4"])).unwrap();
    assert_eq!(cfg.agents[0].model, "anthropic/claude-4");
    assert_eq!(cfg.agents[1].model, "openai/gpt-4");
}

#[test]
fn edge_global_override_without_agents_registers_nothing() {
    let mut cfg = Config::default();
    apply_model_overrides(&mut cfg, &strings(&["openai/gpt-5"])).unwrap();
    assert!(cfg.models.is_empty());
}

#[test]
fn edge_unparseable_override_spec_is_rejected() {
    let mut cfg = config(vec![agent("root", "openai/gpt-4")], vec![]);
    let err = apply_model_overrides(&mut cfg, &strings(&["root=not-a-ref"])).unwrap_err();
    assert_eq!(err.to_string(), "agent 'root' references non-existent model 'not-a-ref'");
}

#[test]
fn edge_nested_alloy_expands_and_auto_registers() {
    let mut cfg = config(
        vec![agent("root", "team")],
        vec![
            ("team", model("", "pair, openai/c", None)),
            ("pair", model("", "openai/a,anthropic/b", None)),
        ],
    );
    ensure_models_exist(&mut cfg).unwrap();
    assert_eq!(cfg.agents[0].model, "openai/a,anthropic/b,openai/c");
    for k in ["openai/a", "anthropic/b", "openai/c"] {
        assert!(cfg.models.contains_key(k), "{k} registered");
    }
}

#[test]
fn edge_routing_and_auto_refs() {
    let mut cfg = config(
        vec![agent("root", "auto")],
        vec![(
            "router",
            ModelConfig {
                provider: "openai".into(),
                model: "gpt-4o".into(),
                routing: vec![RoutingRule {
                    model: "anthropic/claude-4".into(),
                    ..Default::default()
                }],
                ..Default::default()
            },
        )],
    );
    ensure_models_exist(&mut cfg).unwrap();
    assert!(!cfg.models.contains_key("auto"), "auto is resolved at runtime");
    assert!(cfg.models.contains_key("anthropic/claude-4"));

    cfg.models.get_mut("router").unwrap().routing[0].model = "bogus".into();
    let err = ensure_models_exist(&mut cfg).unwrap_err();
    assert_eq!(err.to_string(), "routing rule 0 in model 'router' references non-existent model 'bogus'");
}
