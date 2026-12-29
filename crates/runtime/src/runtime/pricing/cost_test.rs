//! Port of the pricing cases of docker-agent `pkg/runtime/cost_test.go`.
//!
//! N/A here: `TestUsageHasTokens` covers a run-loop helper, not this
//! package. `modelsdev.NewDatabaseStore(embedded.Snapshot())` becomes
//! `embedded::snapshot().to_store()`.

use std::borrow::Cow;

use ruagent_config::latest::{CostConfig, ModelConfig, RoutingRule};
use ruagent_core::chat::Usage;
use ruagent_platform::modelsdev::{embedded, new_id, Cost, CostTier, Model, Rates, TierSpec};

use super::*;

fn assert_close(want: f64, got: f64, msg: &str) {
    assert!((want - got).abs() <= 1e-9, "{msg}: want {want}, got {got}");
}

fn is_same(got: &Option<Cow<'_, Model>>, want: &Model) -> bool {
    matches!(got, Some(Cow::Borrowed(m)) if std::ptr::eq(*m, want))
}

fn priced<'a>(m: &'a Option<Cow<'_, Model>>) -> Option<&'a Model> {
    m.as_deref()
}

/// Config price-table override: takes precedence over the catalogue, prices
/// uncatalogued models, never mutates the shared entry, no-op when unset.
#[test]
fn test_apply_config_cost() {
    let id = new_id("custom", "my-model");
    let usage = Usage {
        input_tokens: 1_000_000,
        output_tokens: 1_000_000,
        ..Default::default()
    };

    // nil override is a no-op
    let m = Model {
        cost: Some(Cost {
            input: 3.0,
            ..Default::default()
        }),
        ..Default::default()
    };
    assert!(is_same(&apply_config_cost(Some(&m), &id, None), &m));
    assert!(apply_config_cost(None, &id, None).is_none());

    // override replaces the catalogue price without mutating it
    let catalogued = Model {
        name: "My Model".into(),
        cost: Some(Cost {
            input: 3.0,
            output: 15.0,
            ..Default::default()
        }),
        ..Default::default()
    };
    let over = CostConfig {
        input: 1.25,
        output: 5.0,
        ..Default::default()
    };
    let m = apply_config_cost(Some(&catalogued), &id, Some(&over));
    let cost = compute_message_cost(Some(&usage), priced(&m)).expect("priced");
    assert_close(6.25, cost, "override price");
    assert_eq!(
        "My Model",
        m.as_ref().unwrap().name,
        "catalogue metadata must be preserved"
    );
    assert_close(
        3.0,
        catalogued.cost.as_ref().unwrap().input,
        "the cached catalogue entry must not be mutated",
    );

    // override prices an uncatalogued model
    let over = CostConfig {
        input: 2.0,
        output: 4.0,
        ..Default::default()
    };
    let m = apply_config_cost(None, &id, Some(&over));
    let cost = compute_message_cost(Some(&usage), priced(&m))
        .expect("a config cost must make an uncatalogued model priced");
    assert_close(6.0, cost, "uncatalogued");
    assert_eq!(
        "my-model",
        m.as_ref().unwrap().name,
        "synthesized entry carries the model name for telemetry"
    );

    // all-zero override is priced free, not unpriced
    let m = apply_config_cost(None, &id, Some(&CostConfig::default()));
    let cost = compute_message_cost(Some(&usage), priced(&m))
        .expect("a zero price table still counts as priced");
    assert_eq!(0.0, cost);
}

#[test]
fn test_compute_message_cost_context_tiers() {
    let model = Model {
        cost: Some(Cost {
            input: 1.0,
            output: 2.0,
            cache_read: 0.1,
            cache_write: 1.25,
            tiers: vec![CostTier {
                rates: Rates {
                    input: 3.0,
                    output: 4.0,
                    cache_read: 0.3,
                    cache_write: 3.75,
                },
                tier: TierSpec {
                    r#type: "context".into(),
                    size: 200_000,
                },
            }],
            ..Default::default()
        }),
        ..Default::default()
    };
    for (name, usage, want) in [
        (
            "output and reasoning do not select the tier",
            Usage {
                input_tokens: 200_000,
                output_tokens: 100_000,
                reasoning_tokens: 50_000,
                ..Default::default()
            },
            0.4,
        ),
        (
            "fresh input selects the tier",
            Usage {
                input_tokens: 200_001,
                ..Default::default()
            },
            200_001.0 * 3.0 / 1e6,
        ),
        (
            "cache writes cross the threshold and use tier rates",
            Usage {
                input_tokens: 100_000,
                cached_input_tokens: 50_000,
                cache_write_tokens: 50_001,
                output_tokens: 1_000,
                ..Default::default()
            },
            (100_000.0 * 3.0 + 50_000.0 * 0.3 + 50_001.0 * 3.75 + 1_000.0 * 4.0) / 1e6,
        ),
        ("empty usage is free", Usage::default(), 0.0),
    ] {
        let got = compute_message_cost(Some(&usage), Some(&model)).expect(name);
        assert_close(want, got, name);
    }
}

#[test]
fn test_config_cost_replaces_context_tiers() {
    let catalogued = Model {
        cost: Some(Cost {
            input: 2.0,
            tiers: vec![CostTier {
                rates: Rates {
                    input: 4.0,
                    ..Default::default()
                },
                tier: TierSpec {
                    r#type: "context".into(),
                    size: 200_000,
                },
            }],
            ..Default::default()
        }),
        ..Default::default()
    };
    let usage = Usage {
        input_tokens: 1_000_000,
        ..Default::default()
    };
    for price in [0.0, 1.25] {
        let over = CostConfig {
            input: price,
            ..Default::default()
        };
        let m = apply_config_cost(Some(&catalogued), &new_id("openai", "test"), Some(&over));
        assert!(m.as_ref().unwrap().cost.as_ref().unwrap().tiers.is_empty());
        let got = compute_message_cost(Some(&usage), priced(&m)).unwrap();
        assert_close(price, got, "override");
    }
    let got = compute_message_cost(Some(&usage), Some(&catalogued)).unwrap();
    assert_close(4.0, got, "overrides must not mutate shared catalog tiers");
}

#[test]
fn test_apply_model_cost_service_tier_unpriced() {
    let id = new_id("openai", "gpt-6-astra");
    let usage = Usage {
        input_tokens: 1_000_000,
        service_tier: "ultrafast".into(),
        ..Default::default()
    };
    let empty = ModelConfig::default();
    let base = BaseConfig {
        model_config: &empty,
        base_url: "",
    };
    assert!(apply_model_cost(None, &id, Some(&usage), base).is_none());
    let model = Model::default();
    assert!(is_same(
        &apply_model_cost(Some(&model), &id, Some(&usage), base),
        &model
    ));
    assert!(is_same(
        &apply_model_cost(Some(&model), &id, None, base),
        &model
    ));
    let with_cost = ModelConfig {
        cost: Some(CostConfig {
            input: 1.25,
            ..Default::default()
        }),
        ..Default::default()
    };
    let m = apply_model_cost(
        None,
        &id,
        Some(&usage),
        BaseConfig {
            model_config: &with_cost,
            base_url: "",
        },
    );
    let cost = compute_message_cost(Some(&usage), priced(&m)).unwrap();
    assert_close(1.25, cost, "config cost prices an uncatalogued model");
}

#[test]
fn test_apply_model_cost_endpoint_eligibility() {
    let id = new_id("openai", "gpt-6-astra");
    let usage = Usage {
        input_tokens: 1_000_000,
        service_tier: "ultrafast".into(),
        ..Default::default()
    };
    let model = Model {
        cost: Some(Cost {
            input: 10.0,
            ..Default::default()
        }),
        ..Default::default()
    };
    let with_url = |url: &str| ModelConfig {
        base_url: url.into(),
        ..Default::default()
    };
    let routed = ModelConfig {
        routing: vec![RoutingRule {
            model: "custom".into(),
            ..Default::default()
        }],
        ..Default::default()
    };
    let cases: Vec<(&str, ModelConfig, &str, f64)> = vec![
        (
            "official resolved endpoint",
            ModelConfig::default(),
            "https://api.openai.com/v1/",
            60.0,
        ),
        (
            "official configured endpoint",
            with_url("https://api.openai.com/v1"),
            "",
            60.0,
        ),
        (
            "official configured endpoint trailing slash",
            with_url("https://api.openai.com/v1/"),
            "https://api.openai.com/v1/",
            60.0,
        ),
        (
            "custom configured endpoint",
            with_url("https://example.com/v1"),
            "",
            10.0,
        ),
        (
            "gateway with custom configured endpoint",
            with_url("https://example.com/v1"),
            "https://api.openai.com/v1",
            10.0,
        ),
        (
            "resolved custom endpoint wins",
            with_url("https://api.openai.com/v1"),
            "https://example.com/v1",
            10.0,
        ),
        (
            "environment redirected endpoint",
            ModelConfig::default(),
            "https://example.com/v1",
            10.0,
        ),
        ("router endpoint unknown", routed, "", 10.0),
    ];
    for (name, cfg, base_url, want) in cases {
        let m = apply_model_cost(
            Some(&model),
            &id,
            Some(&usage),
            BaseConfig {
                model_config: &cfg,
                base_url,
            },
        );
        let cost = compute_message_cost(Some(&usage), priced(&m)).expect(name);
        assert_close(want, cost, name);
    }
}

fn provider_opts(key: &str, value: &str) -> ModelConfig {
    ModelConfig {
        provider_opts: [(key.to_string(), serde_json::Value::from(value))].into(),
        ..Default::default()
    }
}

#[test]
fn test_apply_model_cost_service_tier() {
    let store = embedded::snapshot().to_store();
    let fast_req = || provider_opts("service_tier", "fast");
    let ultra_req = || provider_opts("service_tier", "ultrafast");
    let with_url = |url: &str| ModelConfig {
        base_url: url.into(),
        ..Default::default()
    };
    let none = ModelConfig::default;
    let cases: Vec<(&str, &str, &str, &str, ModelConfig, f64, f64)> = vec![
        (
            "GPT-4o fast",
            "openai",
            "gpt-4o",
            "fast",
            none(),
            0.34,
            2.2525,
        ),
        (
            "dated GPT-4o priority",
            "openai",
            "gpt-4o-2024-08-06",
            "priority",
            none(),
            0.34,
            2.2525,
        ),
        (
            "GPT-5.5 fast",
            "openai",
            "gpt-5.5",
            "fast",
            none(),
            1.025,
            13.1125,
        ),
        (
            "GPT-5.5 downgrade",
            "openai",
            "gpt-5.5",
            "default",
            fast_req(),
            0.41,
            5.245,
        ),
        (
            "Luna fast",
            "openai",
            "gpt-5.6-luna",
            "fast",
            none(),
            0.0478,
            0.4496,
        ),
        (
            "Luna priority alias",
            "openai",
            "gpt-5.6-luna",
            "priority",
            none(),
            0.0478,
            0.4496,
        ),
        (
            "Astra fast",
            "openai",
            "gpt-6-astra",
            "fast",
            none(),
            2.29,
            22.33,
        ),
        (
            "Astra ultrafast",
            "openai",
            "gpt-6-astra",
            "ultrafast",
            none(),
            6.87,
            66.99,
        ),
        (
            "actual default after fast request",
            "openai",
            "gpt-6-astra",
            "default",
            fast_req(),
            1.145,
            11.165,
        ),
        (
            "actual fast without requested tier",
            "openai",
            "gpt-6-astra",
            "fast",
            none(),
            2.29,
            22.33,
        ),
        (
            "missing actual tier",
            "openai",
            "gpt-6-astra",
            "",
            ultra_req(),
            1.145,
            11.165,
        ),
        (
            "unknown tier",
            "openai",
            "gpt-6-astra",
            "future-tier",
            none(),
            1.145,
            11.165,
        ),
        (
            "Luna reported ultrafast",
            "openai",
            "gpt-5.6-luna",
            "ultrafast",
            none(),
            0.1434,
            1.3488,
        ),
        (
            "Sol 6.1 fast",
            "openai",
            "gpt-6.1-sol",
            "fast",
            none(),
            0.454,
            4.458,
        ),
        (
            "Sol 6.1 ultrafast",
            "openai",
            "gpt-6.1-sol",
            "ultrafast",
            none(),
            1.362,
            13.374,
        ),
        (
            "Sol 6.1 downgraded to fast",
            "openai",
            "gpt-6.1-sol",
            "fast",
            ultra_req(),
            0.454,
            4.458,
        ),
        (
            "Sol 6.1 downgraded to default",
            "openai",
            "gpt-6.1-sol",
            "default",
            ultra_req(),
            0.227,
            2.229,
        ),
        (
            "Sol 6.1 missing actual tier",
            "openai",
            "gpt-6.1-sol",
            "",
            ultra_req(),
            0.227,
            2.229,
        ),
        (
            "gateway fast already priced",
            "vercel",
            "openai/gpt-6-astra-fast",
            "fast",
            none(),
            2.29,
            22.33,
        ),
        (
            "Azure unchanged",
            "azure",
            "gpt-6-astra",
            "fast",
            none(),
            1.145,
            11.165,
        ),
        (
            "custom OpenAI endpoint unchanged",
            "openai",
            "gpt-6-astra",
            "ultrafast",
            with_url("https://example.com/v1"),
            1.145,
            11.165,
        ),
        (
            "Opus 5.5 fast",
            "anthropic",
            "claude-opus-5-5",
            "fast",
            none(),
            0.908,
            4.508,
        ),
        (
            "Opus 5.5 standard",
            "anthropic",
            "claude-opus-5-5",
            "",
            none(),
            0.454,
            2.254,
        ),
        (
            "Opus 5.5 priority is not a premium tier",
            "anthropic",
            "claude-opus-5-5",
            "priority",
            none(),
            0.454,
            2.254,
        ),
        (
            "Opus 5.5 fast requested, standard served",
            "anthropic",
            "claude-opus-5-5",
            "",
            provider_opts("speed", "fast"),
            0.454,
            2.254,
        ),
        (
            "Fable 5.2 fast",
            "anthropic",
            "claude-fable-5-2",
            "fast",
            none(),
            1.808,
            9.008,
        ),
        (
            "custom Anthropic endpoint unchanged",
            "anthropic",
            "claude-opus-5-5",
            "fast",
            with_url("https://example.com"),
            0.454,
            2.254,
        ),
        (
            "override wins over ultrafast and context bands",
            "openai",
            "gpt-6-astra",
            "ultrafast",
            ModelConfig {
                cost: Some(CostConfig {
                    input: 1.0,
                    output: 2.0,
                    cache_read: 0.1,
                    cache_write: 1.25,
                }),
                ..Default::default()
            },
            0.0995,
            0.5495,
        ),
        (
            "zero override stays free",
            "openai",
            "gpt-6-astra",
            "fast",
            ModelConfig {
                cost: Some(CostConfig::default()),
                ..Default::default()
            },
            0.0,
            0.0,
        ),
    ];
    for (name, provider, model, tier, cfg, short, long) in cases {
        let id = new_id(provider, model);
        let model = store
            .get_model(&id)
            .unwrap_or_else(|e| panic!("{name}: {e}"));
        let original = model.cost.clone().expect(name);
        for (input, want) in [(50_000, short), (500_000, long)] {
            let usage = Usage {
                input_tokens: input,
                cached_input_tokens: 20_000,
                cache_write_tokens: 30_000,
                output_tokens: 5_000,
                reasoning_tokens: 3_000,
                service_tier: tier.into(),
                ..Default::default()
            };
            let priced_model = apply_model_cost(
                Some(&model),
                &id,
                Some(&usage),
                BaseConfig {
                    model_config: &cfg,
                    base_url: "",
                },
            );
            let got = compute_message_cost(Some(&usage), priced(&priced_model)).expect(name);
            assert_close(want, got, &format!("{name} input={input}"));
            assert_eq!(
                Some(&original),
                model.cost.as_ref(),
                "{name}: shared catalogue must not be mutated"
            );
        }
    }
}

#[test]
fn test_published_cost_boundary() {
    let store = embedded::snapshot().to_store();
    let r = |input: f64, cache_read: f64, cache_write: f64, output: f64| Rates {
        input,
        output,
        cache_read,
        cache_write,
    };
    // https://developers.openai.com/api/docs/pricing: USD per million tokens.
    let cases = [
        (
            "Luna standard",
            "openai",
            "gpt-5.6-luna",
            "default",
            r(0.2, 0.02, 0.25, 1.2),
            r(0.4, 0.04, 0.5, 1.8),
        ),
        (
            "Luna fast",
            "openai",
            "gpt-5.6-luna",
            "fast",
            r(0.4, 0.04, 0.5, 2.4),
            r(0.8, 0.08, 1.0, 3.6),
        ),
        (
            "Luna priority",
            "openai",
            "gpt-5.6-luna",
            "priority",
            r(0.4, 0.04, 0.5, 2.4),
            r(0.8, 0.08, 1.0, 3.6),
        ),
        (
            "Astra standard",
            "openai",
            "gpt-6-astra",
            "default",
            r(10.0, 1.0, 12.5, 50.0),
            r(20.0, 2.0, 25.0, 75.0),
        ),
        (
            "Astra fast",
            "openai",
            "gpt-6-astra",
            "fast",
            r(20.0, 2.0, 25.0, 100.0),
            r(40.0, 4.0, 50.0, 150.0),
        ),
        (
            "Astra priority",
            "openai",
            "gpt-6-astra",
            "priority",
            r(20.0, 2.0, 25.0, 100.0),
            r(40.0, 4.0, 50.0, 150.0),
        ),
        (
            "Astra ultrafast",
            "openai",
            "gpt-6-astra",
            "ultrafast",
            r(60.0, 6.0, 75.0, 300.0),
            r(120.0, 12.0, 150.0, 450.0),
        ),
        (
            "Sol 6.1 standard",
            "openai",
            "gpt-6.1-sol",
            "default",
            r(2.0, 0.1, 2.5, 10.0),
            r(4.0, 0.2, 5.0, 15.0),
        ),
        (
            "Sol 6.1 fast",
            "openai",
            "gpt-6.1-sol",
            "fast",
            r(4.0, 0.2, 5.0, 20.0),
            r(8.0, 0.4, 10.0, 30.0),
        ),
        (
            "Sol 6.1 ultrafast",
            "openai",
            "gpt-6.1-sol",
            "ultrafast",
            r(12.0, 0.6, 15.0, 60.0),
            r(24.0, 1.2, 30.0, 90.0),
        ),
        (
            "gateway Astra",
            "vercel",
            "openai/gpt-6-astra",
            "default",
            r(10.0, 1.0, 12.5, 50.0),
            r(20.0, 2.0, 25.0, 75.0),
        ),
        (
            "gateway Astra fast",
            "vercel",
            "openai/gpt-6-astra-fast",
            "fast",
            r(20.0, 2.0, 25.0, 100.0),
            r(40.0, 4.0, 50.0, 150.0),
        ),
    ];
    let empty = ModelConfig::default();
    for (name, provider, model, tier, short, long) in cases {
        let id = new_id(provider, model);
        let model = store
            .get_model(&id)
            .unwrap_or_else(|e| panic!("{name}: {e}"));
        for prompt in [271_999i64, 272_000, 272_001, 272_002] {
            for bucket in ["fresh", "read", "write"] {
                let mut usage = Usage {
                    input_tokens: 72_000,
                    cached_input_tokens: 100_000,
                    cache_write_tokens: 100_000,
                    output_tokens: 10_000,
                    reasoning_tokens: 9_000,
                    service_tier: tier.into(),
                    ..Default::default()
                };
                match bucket {
                    "fresh" => usage.input_tokens += prompt - 272_000,
                    "read" => usage.cached_input_tokens += prompt - 272_000,
                    _ => usage.cache_write_tokens += prompt - 272_000,
                }
                let rates = if prompt > 272_000 { long } else { short };
                let want = (usage.input_tokens as f64 * rates.input
                    + usage.cached_input_tokens as f64 * rates.cache_read
                    + usage.cache_write_tokens as f64 * rates.cache_write
                    + 10_000.0 * rates.output)
                    / 1e6;
                let priced_model = apply_model_cost(
                    Some(&model),
                    &id,
                    Some(&usage),
                    BaseConfig {
                        model_config: &empty,
                        base_url: "",
                    },
                );
                let got = compute_message_cost(Some(&usage), priced(&priced_model)).expect(name);
                assert_close(
                    want,
                    got,
                    &format!("{name}: prompt={prompt}, varying {bucket} tokens"),
                );
            }
        }
    }
}
