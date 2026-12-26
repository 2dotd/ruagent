//! Port of `pkg/config/context_window_test.go`.
//!
//! Go's anonymous test-case struct becomes [`Case`]; Go's nil `providers`
//! map is behaviourally identical to an empty `BTreeMap` here (both miss the
//! lookup in `apply_provider_defaults`), so the table stores plain maps.

use ruagent_config::latest::{self, ModelConfig, ProviderConfig};
use ruagent_core::Context;
use serde_json::{json, Value};

use super::validate_context_windows;
use crate::config::{load, new_bytes_source, LoadOptions};

fn size(n: i64) -> Option<i64> {
    Some(n)
}

fn opts(v: Value) -> std::collections::BTreeMap<String, Value> {
    v.as_object().expect("object").clone().into_iter().collect()
}

struct Case {
    name: &'static str,
    model: ModelConfig,
    providers: std::collections::BTreeMap<String, ProviderConfig>,
    want_err: Option<&'static str>,
}

// ---- context_window_test.go: TestContextWindowValidation

#[test]
fn test_context_window_validation() {
    let open_responses = ProviderConfig {
        api_type: "openai_responses".to_string(),
        base_url: "https://gateway.example.com/v1".to_string(),
        ..Default::default()
    };
    let cases: Vec<Case> = vec![
        Case {
            name: "model-level value on a non-DMR model is accepted",
            model: ModelConfig {
                provider: "openai".to_string(),
                model: "gpt-5".to_string(),
                context_window: size(200_000),
                ..Default::default()
            },
            providers: Default::default(),
            want_err: None,
        },
        Case {
            name: "zero is rejected",
            model: ModelConfig {
                provider: "openai".to_string(),
                model: "gpt-5".to_string(),
                context_window: size(0),
                ..Default::default()
            },
            providers: Default::default(),
            want_err: Some("models.m: context_window must be greater than 0, got 0"),
        },
        Case {
            name: "negative is rejected",
            model: ModelConfig {
                provider: "openai".to_string(),
                model: "gpt-5".to_string(),
                context_window: size(-1),
                ..Default::default()
            },
            providers: Default::default(),
            want_err: Some("models.m: context_window must be greater than 0, got -1"),
        },
        Case {
            name: "provider_opts.context_size on a non-DMR model is rejected with a pointer to context_window",
            model: ModelConfig {
                provider: "openai".to_string(),
                model: "gpt-5".to_string(),
                provider_opts: opts(json!({"context_size": 8192})),
                ..Default::default()
            },
            providers: Default::default(),
            want_err: Some(
                "models.m: provider_opts.context_size is only used by the dmr provider, not \"openai\"; move it to context_window on this model",
            ),
        },
        Case {
            name: "provider_opts.context_size on a custom openai_responses alias is rejected by resolved type",
            model: ModelConfig {
                provider: "gateway".to_string(),
                model: "my-model".to_string(),
                provider_opts: opts(json!({"context_size": 8192})),
                ..Default::default()
            },
            providers: std::collections::BTreeMap::from([("gateway".to_string(), open_responses.clone())]),
            want_err: Some(
                "provider_opts.context_size is only used by the dmr provider, not \"openai_responses\"",
            ),
        },
        Case {
            name: "provider_opts.context_size inherited from a non-DMR custom provider is rejected",
            model: ModelConfig {
                provider: "gateway".to_string(),
                model: "my-model".to_string(),
                ..Default::default()
            },
            providers: std::collections::BTreeMap::from([(
                "gateway".to_string(),
                ProviderConfig {
                    api_type: "openai_responses".to_string(),
                    provider_opts: opts(json!({"context_size": 8192})),
                    ..Default::default()
                },
            )]),
            want_err: Some(
                "providers.gateway.provider_opts.context_size is only used by the dmr provider, not \"openai_responses\"; remove it from the provider and set context_window on models using this provider instead (replace inline provider/model references with named models entries)",
            ),
        },
        Case {
            name: "a custom alias backed by dmr may keep provider_opts.context_size",
            model: ModelConfig {
                provider: "local".to_string(),
                model: "ai/qwen3".to_string(),
                provider_opts: opts(json!({"context_size": 8192})),
                ..Default::default()
            },
            providers: std::collections::BTreeMap::from([(
                "local".to_string(),
                ProviderConfig {
                    provider: "dmr".to_string(),
                    ..Default::default()
                },
            )]),
            want_err: None,
        },
        Case {
            name: "a custom alias backed by dmr with a model-level context_window that matches",
            model: ModelConfig {
                provider: "local".to_string(),
                model: "ai/qwen3".to_string(),
                context_window: size(8192),
                provider_opts: opts(json!({"context_size": 8192})),
                ..Default::default()
            },
            providers: std::collections::BTreeMap::from([(
                "local".to_string(),
                ProviderConfig {
                    provider: "dmr".to_string(),
                    ..Default::default()
                },
            )]),
            want_err: None,
        },
        Case {
            name: "dmr model-level context_window equal to provider_opts is accepted",
            model: ModelConfig {
                provider: "dmr".to_string(),
                model: "ai/qwen3".to_string(),
                context_window: size(8192),
                provider_opts: opts(json!({"context_size": 8192})),
                ..Default::default()
            },
            providers: Default::default(),
            want_err: None,
        },
        Case {
            name: "dmr model-level context_window conflicting with provider_opts is rejected",
            model: ModelConfig {
                provider: "dmr".to_string(),
                model: "ai/qwen3".to_string(),
                context_window: size(8192),
                provider_opts: opts(json!({"context_size": 4096})),
                ..Default::default()
            },
            providers: Default::default(),
            want_err: Some("context_window 8192 conflicts with provider_opts.context_size 4096"),
        },
        Case {
            name: "dmr conflict with provider_opts inherited from a custom provider is rejected",
            model: ModelConfig {
                provider: "local".to_string(),
                model: "ai/qwen3".to_string(),
                context_window: size(8192),
                ..Default::default()
            },
            providers: std::collections::BTreeMap::from([(
                "local".to_string(),
                ProviderConfig {
                    provider: "dmr".to_string(),
                    provider_opts: opts(json!({"context_size": 4096})),
                    ..Default::default()
                },
            )]),
            want_err: Some(
                "context_window 8192 conflicts with providers.local.provider_opts.context_size 4096",
            ),
        },
        Case {
            name: "model's own provider_opts override the inherited one for DMR",
            model: ModelConfig {
                provider: "local".to_string(),
                model: "ai/qwen3".to_string(),
                context_window: size(8192),
                provider_opts: opts(json!({"context_size": 8192})),
                ..Default::default()
            },
            providers: std::collections::BTreeMap::from([(
                "local".to_string(),
                ProviderConfig {
                    provider: "dmr".to_string(),
                    provider_opts: opts(json!({"context_size": 4096})),
                    ..Default::default()
                },
            )]),
            want_err: None,
        },
        Case {
            name: "inherited api_type overrides underlying dmr and top-level api_type",
            model: ModelConfig {
                provider: "local".to_string(),
                model: "custom".to_string(),
                ..Default::default()
            },
            providers: std::collections::BTreeMap::from([(
                "local".to_string(),
                ProviderConfig {
                    provider: "dmr".to_string(),
                    api_type: "dmr".to_string(),
                    provider_opts: opts(json!(
                        {"api_type": "openai_chatcompletions", "context_size": 8192}
                    )),
                    ..Default::default()
                },
            )]),
            want_err: Some("not \"openai_chatcompletions\""),
        },
        Case {
            name: "model api_type overrides inherited api_type",
            model: ModelConfig {
                provider: "local".to_string(),
                model: "custom".to_string(),
                provider_opts: opts(json!({"api_type": "dmr"})),
                ..Default::default()
            },
            providers: std::collections::BTreeMap::from([(
                "local".to_string(),
                ProviderConfig {
                    provider: "dmr".to_string(),
                    provider_opts: opts(json!(
                        {"api_type": "openai_chatcompletions", "context_size": 8192}
                    )),
                    ..Default::default()
                },
            )]),
            want_err: None,
        },
        Case {
            name: "present empty model api_type suppresses inherited api_type",
            model: ModelConfig {
                provider: "local".to_string(),
                model: "custom".to_string(),
                provider_opts: opts(json!({"api_type": ""})),
                ..Default::default()
            },
            providers: std::collections::BTreeMap::from([(
                "local".to_string(),
                ProviderConfig {
                    provider: "dmr".to_string(),
                    api_type: "openai_responses".to_string(),
                    provider_opts: opts(json!(
                        {"api_type": "openai_chatcompletions", "context_size": 8192}
                    )),
                    ..Default::default()
                },
            )]),
            want_err: None,
        },
        Case {
            name: "first_available cannot combine with context_window",
            model: ModelConfig {
                first_available: Some(vec!["a".to_string(), "b".to_string()]),
                context_window: size(8192),
                ..Default::default()
            },
            providers: Default::default(),
            want_err: Some("first_available cannot be combined with context_window"),
        },
    ];

    for tt in &cases {
        let mut cfg = latest::Config::default();
        cfg.models.insert("m".to_string(), tt.model.clone());
        cfg.providers = tt.providers.clone();
        // Go: err := cfg.Validate(); if err == nil { err = ValidateContextWindows(cfg) }
        let err = cfg
            .validate()
            .err()
            .map(|e| e.to_string())
            .or_else(|| validate_context_windows(&cfg).err());
        match tt.want_err {
            Some(want) => {
                let e = err.unwrap_or_else(|| panic!("{}: expected an error", tt.name));
                assert!(e.contains(want), "{}: {want:?} not in {e:?}", tt.name);
            }
            None => assert!(err.is_none(), "{}: unexpected error {err:?}", tt.name),
        }
    }
}

// ---- context_window_test.go: TestContextWindowMigrationRequiresCurrentVersion

#[tokio::test]
async fn test_context_window_migration_requires_current_version() {
    const MODEL: &str = "models:\n  custom:\n    provider: openai\n    model: custom\n    context_window: 8192\nagents:\n  root:\n    model: custom\n    instruction: test\n";
    let ctx = Context::background();

    let src = new_bytes_source("old.yaml", format!("version: \"15\"\n{MODEL}").into_bytes());
    let err = load(
        &ctx,
        &*src,
        LoadOptions::new().with_versions(Some(ruagent_config::legacy::register)),
    )
    .await
    .expect_err("v15 must reject context_window")
    .to_string();
    assert!(err.contains("context_window"), "{err}");

    let src = new_bytes_source(
        "migrated.yaml",
        format!("version: \"16\"\n{MODEL}").into_bytes(),
    );
    let cfg = load(
        &ctx,
        &*src,
        LoadOptions::new().with_versions(Some(ruagent_config::legacy::register)),
    )
    .await
    .expect("v16 must load");
    assert_eq!(cfg.models["custom"].declared_context_window(), 8192);
}
