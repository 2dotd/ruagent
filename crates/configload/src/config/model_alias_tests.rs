//! Tests for [`super::resolve_model_aliases`] and
//! [`latest::has_custom_base_url`] — 1:1 port of
//! `pkg/config/model_alias_test.go` (`TestResolveModelAliases`,
//! `TestHasCustomBaseURL`). Go's subtests become loop iterations with
//! name-tagged asserts; Go's `modelsdev.NewDatabaseStore` literal becomes
//! the in-memory `Store::with_model` builder (same as
//! `context_window_caps_tests`); configs assemble on `Config::default()`
//! because `latest::Config` carries a crate-private bookkeeping field.

use std::collections::BTreeMap;

use ruagent_config::latest::{
    Agents, AgentConfig, ModelConfig, ProviderConfig, RoutingRule,
};
use ruagent_platform::modelsdev::{new_id, Model, Store};

use super::resolve_model_aliases;

/// Go's mock database: anthropic haiku alias + pinned variant.
fn alias_store() -> Store {
    Store::new()
        .with_model(
            new_id("anthropic", "claude-haiku-4-5"),
            Model {
                name: "Claude Haiku 4.5 (latest)".to_string(),
                ..Default::default()
            },
        )
        .with_model(
            new_id("anthropic", "claude-haiku-4-5-20251001"),
            Model {
                name: "Claude Haiku 4.5".to_string(),
                ..Default::default()
            },
        )
}

fn map<V>(pairs: impl IntoIterator<Item = (&'static str, V)>) -> BTreeMap<String, V> {
    pairs.into_iter().map(|(k, v)| (k.to_string(), v)).collect()
}

fn mc(provider: &str, model: &str) -> ModelConfig {
    ModelConfig {
        provider: provider.to_string(),
        model: model.to_string(),
        ..Default::default()
    }
}

fn config(
    models: BTreeMap<String, ModelConfig>,
    providers: BTreeMap<String, ProviderConfig>,
    agents: Vec<AgentConfig>,
) -> ruagent_config::latest::Config {
    let mut cfg = ruagent_config::latest::Config::default();
    cfg.models = models;
    cfg.providers = providers;
    cfg.agents = Agents(agents);
    cfg
}

struct Case {
    name: &'static str,
    cfg: ruagent_config::latest::Config,
    expected: ruagent_config::latest::Config,
}

#[test]
fn test_resolve_model_aliases() {
    let store = alias_store();
    let cases = [
        Case {
            name: "resolves model in models section",
            cfg: config(
                map([("my_model", mc("anthropic", "claude-haiku-4-5"))]),
                BTreeMap::new(),
                vec![],
            ),
            expected: config(
                map([(
                    "my_model",
                    ModelConfig {
                        provider: "anthropic".to_string(),
                        model: "claude-haiku-4-5-20251001".to_string(),
                        display_model: "claude-haiku-4-5".to_string(),
                        ..Default::default()
                    },
                )]),
                BTreeMap::new(),
                vec![],
            ),
        },
        Case {
            name: "does not resolve inline model in agent",
            cfg: config(
                BTreeMap::new(),
                BTreeMap::new(),
                vec![AgentConfig {
                    name: "root".to_string(),
                    model: "anthropic/claude-haiku-4-5".to_string(),
                    ..Default::default()
                }],
            ),
            expected: config(
                BTreeMap::new(),
                BTreeMap::new(),
                vec![AgentConfig {
                    name: "root".to_string(),
                    model: "anthropic/claude-haiku-4-5".to_string(),
                    ..Default::default()
                }],
            ),
        },
        Case {
            name: "resolves model config but not agent reference",
            cfg: config(
                map([("my_model", mc("anthropic", "claude-haiku-4-5"))]),
                BTreeMap::new(),
                vec![AgentConfig {
                    name: "root".to_string(),
                    model: "my_model".to_string(),
                    ..Default::default()
                }],
            ),
            expected: config(
                map([(
                    "my_model",
                    ModelConfig {
                        provider: "anthropic".to_string(),
                        model: "claude-haiku-4-5-20251001".to_string(),
                        display_model: "claude-haiku-4-5".to_string(),
                        ..Default::default()
                    },
                )]),
                BTreeMap::new(),
                vec![AgentConfig {
                    name: "root".to_string(),
                    model: "my_model".to_string(),
                    ..Default::default()
                }],
            ),
        },
        Case {
            name: "keeps already pinned model unchanged",
            cfg: config(
                map([(
                    "my_model",
                    mc("anthropic", "claude-haiku-4-5-20251001"),
                )]),
                BTreeMap::new(),
                vec![],
            ),
            expected: config(
                map([(
                    "my_model",
                    mc("anthropic", "claude-haiku-4-5-20251001"),
                )]),
                BTreeMap::new(),
                vec![],
            ),
        },
        Case {
            name: "skips auto model",
            cfg: config(
                BTreeMap::new(),
                BTreeMap::new(),
                vec![AgentConfig {
                    name: "root".to_string(),
                    model: "auto".to_string(),
                    ..Default::default()
                }],
            ),
            expected: config(
                BTreeMap::new(),
                BTreeMap::new(),
                vec![AgentConfig {
                    name: "root".to_string(),
                    model: "auto".to_string(),
                    ..Default::default()
                }],
            ),
        },
        Case {
            name: "does not resolve comma-separated inline models in agent",
            cfg: config(
                BTreeMap::new(),
                BTreeMap::new(),
                vec![AgentConfig {
                    name: "root".to_string(),
                    model: "anthropic/claude-haiku-4-5,my_ref".to_string(),
                    ..Default::default()
                }],
            ),
            expected: config(
                BTreeMap::new(),
                BTreeMap::new(),
                vec![AgentConfig {
                    name: "root".to_string(),
                    model: "anthropic/claude-haiku-4-5,my_ref".to_string(),
                    ..Default::default()
                }],
            ),
        },
        Case {
            name: "does not resolve inline model entries added for CLI overrides",
            cfg: config(
                map([("anthropic/claude-haiku-4-5", mc("anthropic", "claude-haiku-4-5"))]),
                BTreeMap::new(),
                vec![],
            ),
            expected: config(
                map([("anthropic/claude-haiku-4-5", mc("anthropic", "claude-haiku-4-5"))]),
                BTreeMap::new(),
                vec![],
            ),
        },
        Case {
            name: "resolves routing rules",
            cfg: config(
                map([(
                    "router",
                    ModelConfig {
                        provider: "anthropic".to_string(),
                        model: "claude-haiku-4-5".to_string(),
                        routing: vec![RoutingRule {
                            model: "anthropic/claude-haiku-4-5".to_string(),
                            examples: vec!["example".to_string()],
                        }],
                        ..Default::default()
                    },
                )]),
                BTreeMap::new(),
                vec![],
            ),
            expected: config(
                map([(
                    "router",
                    ModelConfig {
                        provider: "anthropic".to_string(),
                        model: "claude-haiku-4-5-20251001".to_string(),
                        display_model: "claude-haiku-4-5".to_string(),
                        routing: vec![RoutingRule {
                            model: "anthropic/claude-haiku-4-5-20251001".to_string(),
                            examples: vec!["example".to_string()],
                        }],
                        ..Default::default()
                    },
                )]),
                BTreeMap::new(),
                vec![],
            ),
        },
        Case {
            name: "skips resolution for model with direct base_url",
            cfg: config(
                map([(
                    "azure_model",
                    ModelConfig {
                        provider: "anthropic".to_string(),
                        model: "claude-haiku-4-5".to_string(),
                        base_url: "https://my-foundry.ai.azure.com/anthropic/v1".to_string(),
                        ..Default::default()
                    },
                )]),
                BTreeMap::new(),
                vec![],
            ),
            // NOT resolved - has custom base_url
            expected: config(
                map([(
                    "azure_model",
                    ModelConfig {
                        provider: "anthropic".to_string(),
                        model: "claude-haiku-4-5".to_string(),
                        base_url: "https://my-foundry.ai.azure.com/anthropic/v1".to_string(),
                        ..Default::default()
                    },
                )]),
                BTreeMap::new(),
                vec![],
            ),
        },
        Case {
            name: "skips resolution for model referencing provider with base_url",
            cfg: config(
                map([(
                    "azure_model",
                    mc("azure_foundry", "claude-haiku-4-5"),
                )]),
                map([(
                    "azure_foundry",
                    ProviderConfig {
                        base_url: "https://my-foundry.ai.azure.com/anthropic/v1".to_string(),
                        token_key: "AZURE_API_KEY".to_string(),
                        ..Default::default()
                    },
                )]),
                vec![],
            ),
            // NOT resolved - provider has custom base_url
            expected: config(
                map([(
                    "azure_model",
                    mc("azure_foundry", "claude-haiku-4-5"),
                )]),
                map([(
                    "azure_foundry",
                    ProviderConfig {
                        base_url: "https://my-foundry.ai.azure.com/anthropic/v1".to_string(),
                        token_key: "AZURE_API_KEY".to_string(),
                        ..Default::default()
                    },
                )]),
                vec![],
            ),
        },
        Case {
            // Custom provider names (not in models.dev) won't resolve because
            // we can't determine if the underlying API supports the aliased
            // model. This is expected behavior - only standard provider names
            // are resolved.
            name: "does not resolve when custom provider name is used",
            cfg: config(
                map([("my_model", mc("my_anthropic", "claude-haiku-4-5"))]),
                map([("my_anthropic", ProviderConfig {
                    token_key: "MY_ANTHROPIC_KEY".to_string(),
                    ..Default::default()
                })]),
                vec![],
            ),
            // NOT resolved - custom provider name
            expected: config(
                map([("my_model", mc("my_anthropic", "claude-haiku-4-5"))]),
                map([("my_anthropic", ProviderConfig {
                    token_key: "MY_ANTHROPIC_KEY".to_string(),
                    ..Default::default()
                })]),
                vec![],
            ),
        },
        Case {
            name: "skips first_available selector",
            cfg: config(
                map([(
                    "smart",
                    ModelConfig {
                        first_available: Some(vec!["anthropic/claude-haiku-4-5".to_string()]),
                        ..Default::default()
                    },
                )]),
                BTreeMap::new(),
                vec![],
            ),
            expected: config(
                map([(
                    "smart",
                    ModelConfig {
                        first_available: Some(vec!["anthropic/claude-haiku-4-5".to_string()]),
                        ..Default::default()
                    },
                )]),
                BTreeMap::new(),
                vec![],
            ),
        },
    ];

    for case in cases {
        let mut cfg = case.cfg;
        resolve_model_aliases(&mut cfg, &store);
        assert_eq!(cfg, case.expected, "[{}]", case.name);
    }
}

// ---- model_alias_test.go TestHasCustomBaseURL

struct BaseURLCase {
    name: &'static str,
    model: ModelConfig,
    providers: BTreeMap<String, ProviderConfig>,
    expected: bool,
}

#[test]
fn test_has_custom_base_url() {
    let cases = [
        BaseURLCase {
            name: "no base_url anywhere",
            model: mc("anthropic", "claude-sonnet-5-5"),
            providers: BTreeMap::new(),
            expected: false,
        },
        BaseURLCase {
            name: "direct base_url on model",
            model: ModelConfig {
                provider: "anthropic".to_string(),
                model: "claude-sonnet-5-5".to_string(),
                base_url: "https://custom.example.com/v1".to_string(),
                ..Default::default()
            },
            providers: BTreeMap::new(),
            expected: true,
        },
        BaseURLCase {
            name: "base_url from provider",
            model: mc("my_provider", "claude-sonnet-5-5"),
            providers: map([(
                "my_provider",
                ProviderConfig {
                    base_url: "https://custom.example.com/v1".to_string(),
                    token_key: "MY_KEY".to_string(),
                    ..Default::default()
                },
            )]),
            expected: true,
        },
        BaseURLCase {
            name: "provider exists but no base_url",
            model: mc("my_provider", "claude-sonnet-5-5"),
            providers: map([(
                "my_provider",
                ProviderConfig {
                    token_key: "MY_KEY".to_string(),
                    ..Default::default()
                },
            )]),
            expected: false,
        },
        BaseURLCase {
            name: "provider not found in providers map",
            model: mc("nonexistent", "claude-sonnet-5-5"),
            providers: map([(
                "other_provider",
                ProviderConfig {
                    base_url: "https://other.example.com/v1".to_string(),
                    ..Default::default()
                },
            )]),
            expected: false,
        },
        BaseURLCase {
            name: "empty provider name",
            model: mc("", "claude-sonnet-5-5"),
            providers: map([(
                "my_provider",
                ProviderConfig {
                    base_url: "https://custom.example.com/v1".to_string(),
                    ..Default::default()
                },
            )]),
            expected: false,
        },
    ];

    for case in cases {
        let result = ruagent_config::latest::has_custom_base_url(&case.model, &case.providers);
        assert_eq!(result, case.expected, "[{}]", case.name);
    }
}
