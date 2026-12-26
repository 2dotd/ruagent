//! Port of `pkg/config/context_window_cap_test.go`.
//!
//! Go's `capStore` builds a `modelsdev.DatabaseStore` from a `Database`
//! literal; the Rust [`Store`] is an in-memory map, so [`cap_store`] inserts
//! the same four entries. Go's nil `providers` map is behaviourally identical
//! to an empty `BTreeMap` here (both miss the lookup), so the table stores
//! plain maps.

use std::collections::BTreeMap;

use ruagent_config::latest::{self, ModelConfig, ProviderConfig};
use ruagent_core::Context;
use ruagent_platform::environment::{MapEnvProvider, NoEnvProvider};
use ruagent_platform::modelsdev::{new_id, Limit, Model, Store};
use serde_json::{json, Value};

use super::validate_context_window_caps;

fn size(n: i64) -> Option<i64> {
    Some(n)
}

fn opts(v: Value) -> BTreeMap<String, Value> {
    v.as_object().expect("object").clone().into_iter().collect()
}

/// Go `capStore`: supplies a fixed catalogue without network access.
fn cap_store() -> Store {
    Store::new()
        .with_model(
            new_id("anthropic", "claude"),
            Model {
                limit: Limit {
                    context: 200_000,
                    ..Default::default()
                },
                ..Default::default()
            },
        )
        .with_model(
            new_id("google-vertex", "meta/llama"),
            Model {
                limit: Limit {
                    context: 128_000,
                    ..Default::default()
                },
                ..Default::default()
            },
        )
        .with_model(
            new_id("openai", "gpt-4o"),
            Model {
                limit: Limit {
                    context: 128_000,
                    ..Default::default()
                },
                ..Default::default()
            },
        )
        .with_model(
            new_id("openai", "gpt-4o-mini"),
            Model {
                limit: Limit {
                    context: 128_000,
                    ..Default::default()
                },
                ..Default::default()
            },
        )
}

struct Case {
    name: &'static str,
    models: BTreeMap<String, ModelConfig>,
    providers: BTreeMap<String, ProviderConfig>,
    want_err: Option<&'static str>,
}

// ---- context_window_cap_test.go: TestValidateContextWindowCaps

#[tokio::test]
async fn test_validate_context_window_caps() {
    let cases: Vec<Case> = vec![
        Case {
            name: "Vertex Anthropic uses runtime publisher identity during preflight",
            models: BTreeMap::from([(
                "m".to_string(),
                ModelConfig {
                    provider: "google".to_string(),
                    model: "claude".to_string(),
                    context_window: size(300_000),
                    provider_opts: opts(json!({"publisher": "anthropic"})),
                    ..Default::default()
                },
            )]),
            providers: Default::default(),
            want_err: Some("exceeds the context window of anthropic/claude, which is 200000 tokens"),
        },
        Case {
            name: "Vertex inherited publisher keeps non-Anthropic model prefix during preflight",
            models: BTreeMap::from([(
                "m".to_string(),
                ModelConfig {
                    provider: "custom".to_string(),
                    model: "meta/llama".to_string(),
                    context_window: size(200_000),
                    ..Default::default()
                },
            )]),
            providers: BTreeMap::from([(
                "custom".to_string(),
                ProviderConfig {
                    provider: "google".to_string(),
                    provider_opts: opts(json!({"publisher": "meta"})),
                    ..Default::default()
                },
            )]),
            want_err: Some(
                "exceeds the context window of google-vertex/meta/llama, which is 128000 tokens",
            ),
        },
        Case {
            name: "endpoint variables are not needed for catalogue lookup",
            models: BTreeMap::from([(
                "m".to_string(),
                ModelConfig {
                    provider: "openai".to_string(),
                    model: "gpt-4o".to_string(),
                    base_url: "${REMOTE_URL}".to_string(),
                    context_window: size(128_000),
                    ..Default::default()
                },
            )]),
            providers: Default::default(),
            want_err: None,
        },
        Case {
            name: "missing endpoint does not bypass a known cap",
            models: BTreeMap::from([(
                "m".to_string(),
                ModelConfig {
                    provider: "openai".to_string(),
                    model: "gpt-4o".to_string(),
                    base_url: "${REMOTE_URL}".to_string(),
                    context_window: size(200_000),
                    ..Default::default()
                },
            )]),
            providers: Default::default(),
            want_err: Some("exceeds the context window of openai/gpt-4o"),
        },
        Case {
            name: "at the catalogue max is allowed",
            models: BTreeMap::from([(
                "m".to_string(),
                ModelConfig {
                    provider: "openai".to_string(),
                    model: "gpt-4o".to_string(),
                    context_window: size(128_000),
                    ..Default::default()
                },
            )]),
            providers: Default::default(),
            want_err: None,
        },
        Case {
            name: "below the catalogue max is allowed",
            models: BTreeMap::from([(
                "m".to_string(),
                ModelConfig {
                    provider: "openai".to_string(),
                    model: "gpt-4o".to_string(),
                    context_window: size(32_000),
                    ..Default::default()
                },
            )]),
            providers: Default::default(),
            want_err: None,
        },
        Case {
            name: "above the catalogue max is rejected naming the model, field and max",
            models: BTreeMap::from([(
                "big".to_string(),
                ModelConfig {
                    provider: "openai".to_string(),
                    model: "gpt-4o".to_string(),
                    context_window: size(200_000),
                    ..Default::default()
                },
            )]),
            providers: Default::default(),
            want_err: Some(
                "models.big: context_window 200000 exceeds the context window of openai/gpt-4o, which is 128000 tokens in the models.dev catalogue; set context_window to at most 128000",
            ),
        },
        Case {
            name: "a model the catalogue does not describe accepts any positive value",
            models: BTreeMap::from([(
                "m".to_string(),
                ModelConfig {
                    provider: "openai".to_string(),
                    model: "not-in-catalogue".to_string(),
                    context_window: size(10_000_000),
                    ..Default::default()
                },
            )]),
            providers: Default::default(),
            want_err: None,
        },
        Case {
            name: "an openai_responses gateway with no catalogue identity accepts any positive value",
            models: BTreeMap::from([(
                "m".to_string(),
                ModelConfig {
                    provider: "gateway".to_string(),
                    model: "gpt-4o".to_string(),
                    context_window: size(10_000_000),
                    ..Default::default()
                },
            )]),
            providers: BTreeMap::from([(
                "gateway".to_string(),
                ProviderConfig {
                    api_type: "openai_responses".to_string(),
                    base_url: "https://gateway.example.com/v1".to_string(),
                    ..Default::default()
                },
            )]),
            want_err: None,
        },
        Case {
            name: "a custom provider backed by openai is checked against openai's catalogue",
            models: BTreeMap::from([(
                "m".to_string(),
                ModelConfig {
                    provider: "proxy".to_string(),
                    model: "gpt-4o".to_string(),
                    context_window: size(200_000),
                    ..Default::default()
                },
            )]),
            providers: BTreeMap::from([(
                "proxy".to_string(),
                ProviderConfig {
                    provider: "openai".to_string(),
                    base_url: "https://proxy.example.com/v1".to_string(),
                    ..Default::default()
                },
            )]),
            want_err: Some("models.m: context_window 200000 exceeds the context window of openai/gpt-4o"),
        },
        Case {
            name: "a dedicated compaction model entry is checked like any other model",
            models: BTreeMap::from([
                (
                    "primary".to_string(),
                    ModelConfig {
                        provider: "openai".to_string(),
                        model: "gpt-4o".to_string(),
                        compaction_model: "summarizer".to_string(),
                        ..Default::default()
                    },
                ),
                (
                    "summarizer".to_string(),
                    ModelConfig {
                        provider: "openai".to_string(),
                        model: "gpt-4o-mini".to_string(),
                        context_window: size(200_000),
                        ..Default::default()
                    },
                ),
            ]),
            providers: Default::default(),
            want_err: Some(
                "models.summarizer: context_window 200000 exceeds the context window of openai/gpt-4o-mini",
            ),
        },
        Case {
            name: "the raw catalogue limit is compared, so a larger declared value cannot hide the conflict",
            models: BTreeMap::from([(
                "m".to_string(),
                ModelConfig {
                    provider: "openai".to_string(),
                    model: "gpt-4o".to_string(),
                    context_window: size(129_000),
                    ..Default::default()
                },
            )]),
            providers: Default::default(),
            want_err: Some("exceeds the context window of openai/gpt-4o, which is 128000 tokens"),
        },
    ];

    let ctx = Context::background();
    for tt in &cases {
        let mut cfg = latest::Config::default();
        cfg.models = tt.models.clone();
        cfg.providers = tt.providers.clone();
        let store = cap_store();
        let err = validate_context_window_caps(&ctx, &cfg, Some(&store), &NoEnvProvider::new())
            .await
            .err();
        match tt.want_err {
            Some(want) => {
                let e = err.unwrap_or_else(|| panic!("{}: expected an error", tt.name));
                assert!(e.contains(want), "{}: {want:?} not in {e:?}", tt.name);
            }
            None => assert!(err.is_none(), "{}: unexpected error {err:?}", tt.name),
        }
    }
}

// ---- context_window_cap_test.go: TestValidateContextWindowCapsWithoutCatalogue

#[tokio::test]
async fn test_validate_context_window_caps_without_catalogue() {
    let ctx = Context::background();
    let mut cfg = latest::Config::default();
    cfg.models.insert(
        "m".to_string(),
        ModelConfig {
            provider: "openai".to_string(),
            model: "gpt-4o".to_string(),
            context_window: size(8192),
            ..Default::default()
        },
    );
    let err = validate_context_window_caps(&ctx, &cfg, None, &NoEnvProvider::new())
        .await
        .expect_err(
            "a declared window must not be accepted unchecked when the catalogue is unavailable",
        );
    assert!(
        err.contains("models.m: cannot check context_window"),
        "{err}"
    );

    cfg.models.insert(
        "m".to_string(),
        ModelConfig {
            provider: "openai".to_string(),
            model: "${MISSING}".to_string(),
            context_window: size(8192),
            ..Default::default()
        },
    );
    let err = validate_context_window_caps(&ctx, &cfg, None, &NoEnvProvider::new())
        .await
        .expect_err("environment-dependent identities still require a catalogue");
    assert!(
        err.contains("models.m: cannot check context_window"),
        "{err}"
    );

    let mut none = latest::Config::default();
    none.models.insert(
        "m".to_string(),
        ModelConfig {
            provider: "openai".to_string(),
            model: "gpt-4o".to_string(),
            ..Default::default()
        },
    );
    validate_context_window_caps(&ctx, &none, None, &NoEnvProvider::new())
        .await
        .expect("no declared window needs no catalogue");
}

// ---- context_window_cap_test.go: TestValidateContextWindowCapsDefersModelEnvironment

#[tokio::test]
async fn test_validate_context_window_caps_defers_model_environment() {
    let ctx = Context::background();
    let cases: &[(&str, &str, &str, i64)] = &[
        ("bare shell syntax", "$MODEL", "", 200_000),
        ("shell syntax over cap", "${MODEL}", "", 200_000),
        ("template syntax over cap", "${env.MODEL}", "", 200_000),
        ("display identity", "resolved-id", "${MODEL}", 200_000),
        ("at cap", "${MODEL}", "", 128_000),
        ("unknown model", "${UNKNOWN}", "", 200_000),
        ("missing variable", "${MISSING}", "", 200_000),
    ];
    for (name, model, display, window) in cases {
        let mut cfg = latest::Config::default();
        cfg.models.insert(
            "m".to_string(),
            ModelConfig {
                provider: "openai".to_string(),
                model: model.to_string(),
                display_model: display.to_string(),
                context_window: size(*window),
                ..Default::default()
            },
        );
        let env = MapEnvProvider::new([("MODEL", "gpt-4o"), ("UNKNOWN", "not-in-catalogue")]);
        let store = cap_store();
        validate_context_window_caps(&ctx, &cfg, Some(&store), &env)
            .await
            .unwrap_or_else(|e| {
                panic!("{name}: environment-dependent identities are validated only when constructed: {e}")
            });
        assert_eq!(
            cfg.models["m"].model, *model,
            "{name}: validation must not mutate the model"
        );
    }
}

// ---- context_window_cap_test.go: TestValidateContextWindowCapsStaticDisplayIdentity

#[tokio::test]
async fn test_validate_context_window_caps_static_display_identity() {
    let ctx = Context::background();
    let mut cfg = latest::Config::default();
    cfg.models.insert(
        "m".to_string(),
        ModelConfig {
            provider: "openai".to_string(),
            model: "${MISSING}".to_string(),
            display_model: "gpt-4o".to_string(),
            context_window: size(200_000),
            ..Default::default()
        },
    );
    let store = cap_store();
    let err = validate_context_window_caps(&ctx, &cfg, Some(&store), &NoEnvProvider::new())
        .await
        .expect_err("a static catalogue identity must still be checked even if the runtime model contains environment refs");
    assert!(
        err.contains("exceeds the context window of openai/gpt-4o"),
        "{err}"
    );
}
