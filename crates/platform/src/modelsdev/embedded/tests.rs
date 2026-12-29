//! Port of `pkg/modelsdev/embedded/snapshot_test.go`. The store-backed
//! tests (`TestColdCacheFallsBackToSnapshot`,
//! `TestSnapshotFallbackIsNotMemoized`, and `catalog_cost_test.go`
//! `TestVercelAstraContextBoundary`) need `store.go` (cache, fetcher,
//! fallback), which is not ported yet; see docs/port/platform.md.

use pretty_assertions::assert_eq;

use super::*;
use crate::modelsdev::types::{Model, Rates, TierSpec};

fn model<'a>(provider: &str, id: &str) -> &'a Model {
    snapshot()
        .providers
        .get(provider)
        .unwrap_or_else(|| panic!("embedded snapshot must contain the {provider} provider"))
        .models
        .get(id)
        .unwrap_or_else(|| panic!("embedded snapshot must contain {provider}/{id}"))
}

/// Regression for the GPT-5.6 family refresh: a stale snapshot must not
/// drop offline resolution / pricing / context limits for the family.
#[test]
fn embedded_snapshot_includes_gpt56_family() {
    for id in ["gpt-5.6", "gpt-5.6-sol", "gpt-5.6-terra", "gpt-5.6-luna"] {
        let m = model("openai", id);
        assert_eq!(
            m.limit.context, 1_050_000,
            "openai/{id} must report the 1.05M context window"
        );
        assert_eq!(
            m.limit.output, 128_000,
            "openai/{id} must report the 128k max output"
        );
        assert!(
            m.reasoning,
            "openai/{id} must be marked as a reasoning model"
        );
    }
}

#[test]
fn embedded_snapshot_includes_claude_opus5() {
    let m = model("anthropic", "claude-opus-5");
    assert_eq!(
        m.limit.context, 1_000_000,
        "claude-opus-5 must report the 1M context window"
    );
    assert_eq!(
        m.limit.output, 128_000,
        "claude-opus-5 must report the 128k max output"
    );
    assert!(
        m.reasoning,
        "claude-opus-5 must be marked as a reasoning model"
    );
    assert_eq!(
        m.family, "claude-opus",
        "claude-opus-5 must belong to the claude-opus family"
    );
}

#[test]
fn embedded_snapshot_includes_gemini4_family() {
    for id in [
        "gemini-4-argon",
        "gemini-4-carbon",
        "gemini-4-hydrogen",
        "gemini-4-neon",
    ] {
        let m = model("google", id);
        assert_eq!(
            m.limit.context, 1_048_576,
            "google/{id} must report the 1M context window"
        );
        assert!(
            m.limit.output > 0,
            "google/{id} must report a positive output limit"
        );
        assert!(
            m.reasoning,
            "google/{id} must be marked as a reasoning model"
        );
        assert!(m.tool_call, "google/{id} must support tool calls");
    }
}

#[test]
fn embedded_snapshot_keeps_long_context_tiers() {
    let m = model("openai", "gpt-5.4");
    let cost = m.cost.as_ref().expect("cost");
    assert!(
        !cost.tiers.is_empty(),
        "openai/gpt-5.4 must carry its >272k price tier"
    );
    let tier = &cost.tiers[0];
    assert_eq!(tier.tier.size, 272_000);
    assert!(
        tier.rates.input > cost.input,
        "the long-context tier must be pricier than the base band"
    );
    assert_eq!(cost.rates_for(272_001), tier.rates);
}

/// A broken snapshot would silently degrade every offline lookup.
#[test]
fn embedded_snapshot_parses() {
    let db = snapshot();
    assert!(
        !db.providers.is_empty(),
        "embedded snapshot must contain providers"
    );
    let openai = db
        .providers
        .get("openai")
        .expect("embedded snapshot must contain the openai provider");
    assert!(
        !openai.models.is_empty(),
        "openai provider must list models"
    );
}

/// `snapshot` returns the same singleton every time (no copying).
#[test]
fn embedded_snapshot_exported() {
    let db = snapshot();
    assert!(
        !db.providers.is_empty(),
        "EmbeddedSnapshot must contain providers"
    );
    assert!(
        std::ptr::eq(snapshot(), db),
        "EmbeddedSnapshot must return the same singleton"
    );
}

/// A malformed date is a build artefact bug, not a function of time.
#[test]
fn snapshot_date_parses() {
    assert!(
        snapshot_date().is_some(),
        "snapshot_date.txt must contain a valid RFC3339 date"
    );
}

/// Opt-in freshness gate (CHECK_MODELS_SNAPSHOT_FRESHNESS): a snapshot ages
/// with wall-clock time, so enforcing it by default would break unrelated
/// work on stale branches.
#[test]
fn snapshot_date_is_fresh() {
    if std::env::var("CHECK_MODELS_SNAPSHOT_FRESHNESS")
        .unwrap_or_default()
        .is_empty()
    {
        eprintln!("skipped: set CHECK_MODELS_SNAPSHOT_FRESHNESS=1 to enforce snapshot freshness");
        return;
    }
    let date = snapshot_date().expect("snapshot_date.txt must contain a valid RFC3339 date");
    let age = Utc::now() - date;
    assert!(
        age < chrono::Duration::days(90),
        "embedded models.dev snapshot is {age} old; refresh it with `cargo run -p ruagent-platform --bin modelsdev-gen`"
    );
}

/// Haiku 5.5 prices the whole request higher above 100,000 prompt tokens.
#[test]
fn embedded_snapshot_haiku55_context_tier() {
    let r = |input, output, cache_read, cache_write| Rates {
        input,
        output,
        cache_read,
        cache_write,
    };
    for (provider, id, base, tier) in [
        (
            "anthropic",
            "claude-haiku-5-5",
            r(0.1, 0.5, 0.01, 0.125),
            r(0.5, 2.5, 0.05, 0.625),
        ),
        (
            "amazon-bedrock",
            "global.anthropic.claude-haiku-5-5",
            r(0.1, 0.5, 0.01, 0.125),
            r(0.5, 2.5, 0.05, 0.625),
        ),
        (
            "amazon-bedrock",
            "us.anthropic.claude-haiku-5-5",
            r(0.11, 0.55, 0.011, 0.1375),
            r(0.55, 2.75, 0.055, 0.6875),
        ),
    ] {
        let cost = model(provider, id).cost.as_ref().expect("cost");
        assert_eq!(cost.tiers.len(), 1, "{provider}/{id}");
        assert_eq!(
            cost.tiers[0].tier,
            TierSpec {
                r#type: "context".into(),
                size: 100_000
            },
            "{provider}/{id}"
        );
        assert_eq!(cost.rates_for(99_999), base, "{provider}/{id}");
        assert_eq!(
            cost.rates_for(100_000),
            base,
            "the threshold itself is still the base band"
        );
        assert_eq!(cost.rates_for(100_001), tier, "{provider}/{id}");
    }
}

#[test]
fn malformed_snapshot_yields_empty_database() {
    assert!(parse_snapshot("{not json").providers.is_empty());
}
