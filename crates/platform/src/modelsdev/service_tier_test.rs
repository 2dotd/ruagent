//! Port of docker-agent `pkg/modelsdev/service_tier_test.go`.

use std::borrow::Cow;

use super::types::{Cost, CostTier, Rates, TierSpec};
use super::{new_id, Model, Store};

fn rates(input: f64, output: f64, cache_read: f64, cache_write: f64) -> Rates {
    Rates {
        input,
        output,
        cache_read,
        cache_write,
    }
}

fn context_tier(r: Rates, size: i64) -> CostTier {
    CostTier {
        rates: r,
        tier: TierSpec {
            r#type: "context".into(),
            size,
        },
    }
}

/// Go `assert.Same`: the derivation returned the catalogue entry itself.
// Must inspect the `Cow` variant, so it takes `&Cow` rather than `&Cost`.
#[allow(clippy::ptr_arg)]
fn is_same(got: &Cow<'_, Cost>, want: &Cost) -> bool {
    matches!(got, Cow::Borrowed(c) if std::ptr::eq(*c, want))
}

fn assert_close(want: f64, got: f64, msg: &str) {
    assert!((want - got).abs() <= 1e-9, "{msg}: want {want}, got {got}");
}

#[test]
fn test_cost_for_service_tier() {
    let cost = Cost {
        input: 10.0,
        output: 50.0,
        cache_read: 1.0,
        cache_write: 12.5,
        tiers: vec![context_tier(rates(20.0, 75.0, 2.0, 25.0), 272_000)],
        ..Default::default()
    };
    for tier in ["fast", "priority", "ultrafast"] {
        let factor = if tier == "ultrafast" { 6.0 } else { 2.0 };
        let got = cost.for_service_tier(&new_id("openai", "gpt-6-astra"), tier);
        assert!(!is_same(&got, &cost), "{tier}");
        assert_eq!(
            rates(10.0 * factor, 50.0 * factor, factor, 12.5 * factor),
            got.rates_for(272_000),
            "{tier}"
        );
        assert_eq!(
            rates(20.0 * factor, 75.0 * factor, 2.0 * factor, 25.0 * factor),
            got.rates_for(272_001),
            "{tier}"
        );
        assert_eq!(cost.tiers[0].tier, got.tiers[0].tier, "{tier}");
        assert_eq!(
            rates(10.0, 50.0, 1.0, 12.5),
            cost.rates_for(272_000),
            "{tier}"
        );
        assert_eq!(
            rates(20.0, 75.0, 2.0, 25.0),
            cost.rates_for(272_001),
            "{tier}: shared catalogue tiers must not be mutated"
        );
    }
}

#[test]
fn test_cost_for_service_tier_anthropic_fast() {
    let cost = Cost {
        input: 4.0,
        output: 20.0,
        cache_read: 0.4,
        cache_write: 5.0,
        tiers: vec![context_tier(rates(8.0, 30.0, 0.8, 10.0), 200_000)],
        ..Default::default()
    };
    let got = cost.for_service_tier(&new_id("anthropic", "claude-opus-5-5"), "fast");

    assert!(!is_same(&got, &cost));
    assert_eq!(rates(8.0, 40.0, 0.8, 10.0), got.rates_for(200_000));
    assert_eq!(rates(16.0, 60.0, 1.6, 20.0), got.rates_for(200_001));
    assert_eq!(
        rates(4.0, 20.0, 0.4, 5.0),
        cost.rates_for(200_000),
        "shared catalogue must not be mutated"
    );
}

#[test]
fn test_cost_for_service_tier_independent_of_model() {
    let cost = Cost {
        input: 1.0,
        ..Default::default()
    };
    for model in [
        "gpt-6.1-sol",
        "gpt-6-astra-2026-09-04",
        "future-model",
        "future-model-fast",
    ] {
        for (tier, factor) in [("fast", 2.0), ("priority", 2.0), ("ultrafast", 6.0)] {
            assert_close(
                factor,
                cost.for_service_tier(&new_id("openai", model), tier).input,
                &format!("{model}/{tier}"),
            );
        }
    }
}

#[test]
fn test_cost_for_service_tier_unchanged() {
    let cost = Cost {
        input: 1.0,
        ..Default::default()
    };
    for (provider, model, tier) in [
        ("openai", "gpt-6-astra", ""),
        ("openai", "gpt-6-astra", "default"),
        ("openai", "gpt-6-astra", "auto"),
        ("openai", "gpt-6-astra", "flex"),
        ("openai", "gpt-6-astra", "scale"),
        ("openai", "gpt-6-astra", "future-tier"),
        ("vercel", "openai/gpt-6-astra-fast", "fast"),
        ("azure", "gpt-6-astra", "fast"),
        ("chatgpt", "gpt-6-astra", "ultrafast"),
        ("custom", "gpt-6-astra", "fast"),
        ("anthropic", "claude-opus-5-5", ""),
        ("anthropic", "claude-opus-5-5", "standard"),
        ("anthropic", "claude-opus-5-5", "priority"),
        ("anthropic", "claude-opus-5-5", "ultrafast"),
        ("google", "claude-opus-5-5", "fast"),
    ] {
        let got = cost.for_service_tier(&new_id(provider, model), tier);
        assert!(is_same(&got, &cost), "{provider}/{model} {tier}");
    }
    // Go's nil receiver: an absent cost stays absent.
    let missing: Option<&Cost> = None;
    assert!(missing
        .map(|c| c.for_service_tier(&new_id("openai", "gpt-6-astra"), "ultrafast"))
        .is_none());
}

#[test]
fn test_catalog_fast_premium() {
    let base = Cost {
        input: 2.0,
        output: 10.0,
        cache_read: 0.2,
        cache_write: 2.5,
        tiers: vec![context_tier(rates(4.0, 15.0, 0.4, 5.0), 272_000)],
        ..Default::default()
    };
    let uniform_fast = Cost {
        input: 5.0,
        output: 25.0,
        cache_read: 0.5,
        cache_write: 6.25,
        ..Default::default()
    };
    let cases: Vec<(&str, Option<Cost>, Option<Cost>, f64)> = vec![
        (
            "uniform premium",
            Some(base.clone()),
            Some(uniform_fast.clone()),
            2.5,
        ),
        ("missing fast", Some(base.clone()), None, 2.0),
        ("missing standard", None, Some(uniform_fast.clone()), 2.0),
        (
            "different gateway base rates",
            Some(Cost {
                input: 1.0,
                ..Default::default()
            }),
            Some(Cost {
                input: 3.0,
                ..Default::default()
            }),
            2.0,
        ),
        (
            "different token premiums",
            Some(base.clone()),
            Some(Cost {
                output: 20.0,
                ..uniform_fast.clone()
            }),
            2.0,
        ),
        (
            "inconsistent context premium",
            Some(base.clone()),
            Some(Cost {
                tiers: vec![context_tier(rates(8.0, 30.0, 0.8, 10.0), 272_001)],
                ..uniform_fast.clone()
            }),
            2.0,
        ),
    ];

    for (name, standard, fast, factor) in cases {
        let model = |cost: Option<Cost>| Model {
            cost,
            ..Default::default()
        };
        let store = Store::new()
            .with_model(new_id("openai", "future-model"), model(Some(base.clone())))
            .with_model(
                new_id("openai", "future-model-2026-10-17"),
                model(Some(base.clone())),
            )
            .with_model(new_id("vercel", "openai/future-model"), model(standard))
            .with_model(new_id("vercel", "openai/future-model-fast"), model(fast));
        for model_name in ["future-model", "future-model-2026-10-17"] {
            let id = new_id("openai", model_name);
            let model = store.get_model(&id).unwrap();
            let cost = model.cost.as_ref().unwrap();
            for tier in ["fast", "priority"] {
                let priced = cost.for_service_tier(&id, tier);
                assert_close(2.0 * factor, priced.rates_for(100).input, name);
                assert_close(4.0 * factor, priced.rates_for(300_000).input, name);
            }
            assert_close(12.0, cost.for_service_tier(&id, "ultrafast").input, name);
            assert!(
                is_same(&cost.for_service_tier(&id, "default"), cost),
                "{name}"
            );
            assert_eq!(
                0.0, base.fast_multiplier,
                "{name}: catalogue metadata must not be mutated"
            );
        }
    }
}
