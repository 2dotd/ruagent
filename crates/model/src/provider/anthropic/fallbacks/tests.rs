//! Port of `fallbacks_test.go` (request side) plus the `TestNewClient_*`
//! fallback rows against `Client::new`.

use super::*;
use crate::config::environment::MapEnvProvider;
use crate::config::{ModelConfigExt, ThinkingBudget};
use crate::provider::anthropic::thinking::tests::opts;
use crate::provider::options::with_gateway;
use ruagent_core::Context;
use serde_json::json;
use std::sync::Arc;

fn cfg(model: &str, fallbacks: Value) -> ModelConfig {
    let mut c = ModelConfig::new("anthropic", model);
    c.provider_opts = opts(json!({ "fallbacks": fallbacks }));
    c
}

async fn new_client(c: ModelConfig, o: Vec<crate::provider::options::Opt>) -> Result<Client> {
    let env = Arc::new(MapEnvProvider::new([("ANTHROPIC_API_KEY", "k")]));
    Client::new(&Context::background(), c, env, o).await
}

#[tokio::test]
async fn test_new_client_claude5_fallbacks() {
    for (name, model, fallbacks, want_err) in [
        (
            "fable 5.1 default",
            "claude-fable-5-1",
            json!("default"),
            "",
        ),
        (
            "fable 5.1 list",
            "claude-fable-5-1",
            json!(["claude-opus-5-5"]),
            "",
        ),
        (
            "legacy to 5.x",
            "claude-opus-4-8",
            json!(["claude-sonnet-5-5"]),
            "",
        ),
        (
            "sonnet 5.5 to 5",
            "claude-sonnet-5-5",
            json!(["claude-sonnet-5"]),
            "",
        ),
        (
            "haiku 5.5 default",
            "claude-haiku-5-5",
            json!("default"),
            "",
        ),
        (
            "haiku 5.5 list",
            "claude-haiku-5-5",
            json!(["claude-sonnet-4-6"]),
            "no server-side fallback",
        ),
    ] {
        let got = new_client(cfg(model, fallbacks), vec![]).await;
        if want_err.is_empty() {
            assert!(got.is_ok(), "{name}: {:?}", got.err());
        } else {
            assert!(got.unwrap_err().to_string().contains(want_err), "{name}");
        }
    }
}

#[test]
fn test_parse_fallbacks() {
    let spec = |default: bool, models: &[&str]| FallbackSpec {
        default,
        models: models.iter().map(|s| s.to_string()).collect(),
    };
    for (name, value, want) in [
        ("absent", None, spec(false, &[])),
        ("empty list", Some(json!([])), spec(false, &[])),
        ("default", Some(json!("default")), spec(true, &[])),
        (
            "one model",
            Some(json!(["claude-opus-4-8"])),
            spec(false, &["claude-opus-4-8"]),
        ),
        (
            "three models",
            Some(json!(["a", "b", "c"])),
            spec(false, &["a", "b", "c"]),
        ),
    ] {
        let o = match value {
            Some(v) => opts(json!({ "fallbacks": v })),
            None => ProviderOpts::new(),
        };
        assert_eq!(parse_fallbacks(&o).unwrap(), want, "{name}");
    }
    for (name, value) in [
        ("other string", json!("claude-opus-4-8")),
        ("four models", json!(["a", "b", "c", "d"])),
        ("duplicate", json!(["a", "a"])),
        ("empty entry", json!(["a", ""])),
        ("non-string", json!(["a", 1])),
        ("object entry", json!([{"model": "a"}])),
        ("wrong type", json!(42)),
    ] {
        let err = parse_fallbacks(&opts(json!({ "fallbacks": value })))
            .unwrap_err()
            .to_string();
        assert!(err.contains("fallbacks"), "{name}: {err}");
    }
}

#[test]
fn test_validate_fallback_spec() {
    for (name, model, fallbacks, want_err) in [
        ("list", "claude-opus-4-8", json!(["claude-sonnet-4-6"]), ""),
        ("default", "claude-opus-4-8", json!("default"), ""),
        (
            "entry equals primary",
            "claude-opus-4-8",
            json!(["claude-opus-4-8"]),
            "same as the model",
        ),
        ("malformed", "claude-opus-4-8", json!("nope"), "fallbacks"),
        (
            "haiku 5.5 list",
            "claude-haiku-5-5",
            json!(["claude-sonnet-4-6"]),
            "no server-side fallback",
        ),
        (
            "haiku 5.5 default only",
            "claude-haiku-5-5",
            json!("default"),
            "",
        ),
    ] {
        let got = validate_fallback_spec(&cfg(model, fallbacks));
        if want_err.is_empty() {
            assert!(got.is_ok(), "{name}: {got:?}");
        } else {
            assert!(got.unwrap_err().to_string().contains(want_err), "{name}");
        }
    }
}

#[tokio::test]
async fn test_new_client_rejects_malformed_fallbacks() {
    let err = new_client(cfg("claude-opus-4-8", json!("claude-sonnet-4-6")), vec![])
        .await
        .unwrap_err();
    assert!(
        err.to_string()
            .contains(r#"fallbacks must be "default" or a list"#),
        "{err}"
    );
}

#[tokio::test]
async fn test_new_client_fallbacks_only_on_claude_api() {
    // The ANTHROPIC_BASE_URL row (process env) is covered by the base_url rows;
    // mutating the process environment would race with parallel tests.
    for (name, base_url, gateway, want_err) in [
        ("claude api", "", "", ""),
        ("explicit claude api", "https://api.anthropic.com", "", ""),
        ("host case", "https://API.anthropic.com/", "", ""),
        (
            "custom base_url",
            "https://proxy.example.com",
            "",
            "requires the Claude API",
        ),
        (
            "gateway",
            "",
            "https://gateway.example.com",
            "requires the Claude API",
        ),
    ] {
        for fallbacks in [json!("default"), json!(["claude-sonnet-4-6"])] {
            let mut c = cfg("claude-opus-4-8", fallbacks);
            c.base_url = base_url.into();
            let o = if gateway.is_empty() {
                vec![]
            } else {
                vec![with_gateway(gateway)]
            };
            let got = new_client(c, o).await;
            if want_err.is_empty() {
                assert!(got.is_ok(), "{name}: {:?}", got.err());
            } else {
                assert!(got.unwrap_err().to_string().contains(want_err), "{name}");
            }
        }
    }
}

#[test]
fn test_validate_fallback_request_shape() {
    let mk = |model: &str, temp: Option<f64>, top_k: bool, budget: Option<ThinkingBudget>| {
        let mut c = cfg(model, json!(["claude-sonnet-5-5"]));
        c.temperature = temp;
        if top_k {
            c.provider_opts.insert("top_k".into(), json!(5));
        }
        c.thinking_budget = budget;
        c
    };
    let high = || Some(ThinkingBudget::effort("high"));
    for (name, c, want_err) in [
        (
            "temperature",
            mk("claude-opus-4-6", Some(0.7), false, None),
            "sends temperature or top_p",
        ),
        (
            "top_k",
            mk("claude-opus-4-6", None, true, None),
            "sends top_k",
        ),
        (
            "temperature with thinking on",
            mk("claude-opus-4-6", Some(0.7), false, high()),
            "",
        ),
        (
            "top_k with thinking on",
            mk("claude-opus-4-6", None, true, high()),
            "",
        ),
        (
            "top_k with an invalid budget",
            mk(
                "claude-sonnet-4-6",
                None,
                true,
                Some(ThinkingBudget::tokens(-1)),
            ),
            "sends top_k",
        ),
        (
            "temperature with a budget below the minimum",
            mk(
                "claude-sonnet-4-6",
                Some(0.7),
                false,
                Some(ThinkingBudget::tokens(512)),
            ),
            "sends temperature or top_p",
        ),
        (
            "effort sent as tokens",
            mk("claude-haiku-4-5", None, false, high()),
            "thinks with a token budget",
        ),
        (
            "token budget",
            mk(
                "claude-haiku-4-5",
                None,
                false,
                Some(ThinkingBudget::tokens(8000)),
            ),
            "thinks with a token budget",
        ),
        ("effort", mk("claude-opus-4-6", None, false, high()), ""),
        ("no sampling", mk("claude-opus-4-6", None, false, None), ""),
        (
            "both refuse sampling",
            mk("claude-fable-5-1", Some(0.7), false, None),
            "",
        ),
        (
            "both refuse token budget",
            mk(
                "claude-opus-4-6",
                None,
                false,
                Some(ThinkingBudget::tokens(8000)),
            ),
            "",
        ),
    ] {
        let got = validate_fallback_spec(&c);
        if want_err.is_empty() {
            assert!(got.is_ok(), "{name}: {got:?}");
        } else {
            let err = got.expect_err(name).to_string();
            assert!(err.contains(want_err), "{name}: {err}");
        }
    }
}

#[test]
fn fallback_param_and_replayed_targets() {
    assert_eq!(
        parse_fallbacks(&opts(json!({"fallbacks": "default"})))
            .unwrap()
            .param(),
        json!("default")
    );
    assert_eq!(
        parse_fallbacks(&opts(json!({"fallbacks": ["a", "b"]})))
            .unwrap()
            .param(),
        json!([{"model": "a"}, {"model": "b"}])
    );
    let msgs = [
        json!({"role": "user", "content": [{"type": "fallback", "to": {"model": "x"}}]}),
        json!({"role": "assistant", "content": [{"type": "text", "text": "t"}, {"type": "fallback", "to": {"model": "claude-sonnet-4-6"}}]}),
    ];
    assert_eq!(replayed_fallback_targets(&msgs), vec!["claude-sonnet-4-6"]);
}

#[test]
fn without_rejected_sampling_only_for_no_thinking_clones() {
    let mut c = cfg("claude-opus-4-6", json!(["claude-sonnet-5-5"]));
    c.temperature = Some(0.2);
    c.top_p = Some(0.9);
    c.provider_opts.insert("top_k".into(), json!(3));
    let kept = without_rejected_sampling(c.clone(), false);
    assert_eq!(kept.temperature, Some(0.2));
    let stripped = without_rejected_sampling(c, true);
    assert_eq!((stripped.temperature, stripped.top_p), (None, None));
    assert!(!stripped.provider_opts.contains_key("top_k"));
}
