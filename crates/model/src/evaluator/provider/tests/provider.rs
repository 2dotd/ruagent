//! Port of Go `provider_test.go`: client construction and the pre-request
//! evaluation gates. No HTTP mocks needed here — every case fails (or is
//! inspected) before a request leaves the process.

use std::sync::Arc;

use ruagent_config::godur::GoDuration;
use ruagent_config::latest::{CostConfig, Duration};
use ruagent_core::Context;
use serde_json::json;

use super::{new_backend, Backend, DEFAULT_TIMEOUT};
use super::{test_config, BlockingEnv, ForbiddenEnv};

/// Go `TestNewDefaults` (provider_test.go:42).
#[tokio::test]
async fn new_defaults() {
    let (env, looked_up) = ForbiddenEnv::new();
    let backend = new_backend(
        &Context::background(),
        &test_config("boolean"),
        Some(Arc::new(env)),
        vec![],
    )
    .await
    .expect("client constructs");
    assert!(
        !looked_up.load(std::sync::atomic::Ordering::SeqCst),
        "credentials must not be resolved when the client is constructed"
    );
    match backend {
        Backend::Typesafe(p) => {
            assert_eq!(p.client.endpoint, "https://api.typesafe.ai/v1/systemone");
            assert_eq!(p.client.timeout, DEFAULT_TIMEOUT);
            assert_eq!(p.client.token_key, "TYPESAFE_API_KEY");
            // Go: `CheckRedirect == http.ErrUseLastResponse`. The Rust client
            // is built with `no_redirect()`; the behavioural proof is
            // `evaluate_does_not_follow_redirects` in typesafe.rs.
        }
        _ => panic!("expected the typesafe backend"),
    }
}

/// Go `TestNewCustomSettings` (provider_test.go:58).
#[tokio::test]
async fn new_custom_settings() {
    let mut cfg = test_config("score");
    cfg.base_url = "https://example.invalid/proxy/".into();
    cfg.token_key = "CUSTOM_TOKEN".into();
    cfg.timeout = Duration::from_secs(2);
    let backend = new_backend(&Context::background(), &cfg, Some(super::no_env()), vec![])
        .await
        .expect("client constructs");
    match backend {
        Backend::Typesafe(p) => {
            assert_eq!(
                p.client.endpoint,
                "https://example.invalid/proxy/v1/systemone"
            );
            assert_eq!(p.client.timeout, std::time::Duration::from_secs(2));
            assert_eq!(p.client.token_key, "CUSTOM_TOKEN");
            assert_eq!(p.assessment.probability_keys, vec!["0", "1", "2"]);
        }
        _ => panic!("expected the typesafe backend"),
    }
}

/// Go `TestNewRejectsInvalidConfig` (provider_test.go:74).
#[tokio::test]
async fn new_rejects_invalid_config() {
    type Mutator = fn(&mut ruagent_config::latest::EvaluatorConfig);
    let cases: Vec<(&str, Mutator)> = vec![
        ("unknown provider", |c| c.provider = "other".into()),
        ("unresolved provider", |c| {
            c.provider = "custom-typesafe".into()
        }),
        ("missing model", |c| c.model = String::new()),
        ("whitespace model", |c| c.model = " ".into()),
        ("invalid type", |c| c.r#type = "noul".into()),
        ("missing instructions", |c| c.instructions = String::new()),
        ("negative timeout", |c| {
            c.timeout = Duration(GoDuration::from_nanos(-1_000_000_000))
        }),
        ("missing choices", |c| c.r#type = "choice".into()),
        ("missing levels", |c| c.r#type = "score".into()),
        ("negative cost", |c| {
            c.cost = Some(CostConfig {
                input: -1.0,
                ..Default::default()
            })
        }),
        ("NaN cost", |c| {
            c.cost = Some(CostConfig {
                input: f64::NAN,
                ..Default::default()
            })
        }),
        ("infinite cost", |c| {
            c.cost = Some(CostConfig {
                output: f64::INFINITY,
                ..Default::default()
            })
        }),
    ];
    for (name, mutate) in cases {
        let mut cfg = test_config("boolean");
        mutate(&mut cfg);
        let client = new_backend(&Context::background(), &cfg, Some(super::no_env()), vec![]).await;
        assert!(client.is_err(), "{name}");
    }
}

/// Go `TestNewRejectsInvalidBaseURL` (provider_test.go:103).
#[tokio::test]
async fn new_rejects_invalid_base_url() {
    for base_url in [
        "relative/path",
        "ftp://example.invalid",
        "https://",
        "https://user:private-token@example.invalid",
        "https://example.invalid?token=private-token",
        "https://example.invalid#private-token",
        "http://%",
    ] {
        let mut cfg = test_config("boolean");
        cfg.base_url = base_url.into();
        let err = new_backend(&Context::background(), &cfg, Some(super::no_env()), vec![])
            .await
            .err()
            .unwrap_or_else(|| panic!("{base_url} rejected"));
        assert!(!err.to_string().contains("private-token"), "{base_url}");
    }
}

/// Go `TestNewRejectsMissingEnvironment` (provider_test.go:122).
#[tokio::test]
async fn new_rejects_missing_environment() {
    let client = new_backend(
        &Context::background(),
        &test_config("boolean"),
        None,
        vec![],
    )
    .await;
    assert!(client.is_err());
}

/// Go `TestEvaluateMissingKey` (provider_test.go:130).
#[tokio::test]
async fn evaluate_missing_key() {
    for token in ["", "   "] {
        let client = new_backend(
            &Context::background(),
            &test_config("boolean"),
            Some(super::map_env(&[("TYPESAFE_API_KEY", token)])),
            vec![],
        )
        .await
        .expect("client constructs");
        let records = super::record_collector();
        let ctx = super::observe(&Context::background(), records.clone());
        let err = client
            .into_evaluator()
            .evaluate(&ctx, json!("state"))
            .await
            .expect_err("missing API key");
        assert!(
            err.to_string().contains("API key is missing"),
            "empty-token={token:?}: {err}"
        );
        assert!(
            records.lock().unwrap().is_empty(),
            "request without a response reported usage"
        );
    }
    let client = new_backend(
        &Context::background(),
        &test_config("boolean"),
        Some(super::no_env()),
        vec![],
    )
    .await
    .expect("client constructs");
    let err = client
        .into_evaluator()
        .evaluate(&Context::background(), json!("state"))
        .await
        .expect_err("missing API key");
    assert!(err.to_string().contains("API key is missing"), "{err}");
}

/// Go `TestEvaluateCanceledBeforeLookup` (provider_test.go:153).
#[tokio::test]
async fn evaluate_canceled_before_lookup() {
    let (env, looked_up) = ForbiddenEnv::new();
    let client = new_backend(
        &Context::background(),
        &test_config("boolean"),
        Some(Arc::new(env)),
        vec![],
    )
    .await
    .expect("client constructs");
    let ctx = Context::background();
    ctx.cancel.cancel();
    let err = client
        .into_evaluator()
        .evaluate(&ctx, json!("state"))
        .await
        .expect_err("canceled evaluation");
    // Go `ErrorIs(err, context.Canceled)`; the port's sentinel convention.
    assert!(err.to_string().contains("context canceled"), "{err}");
    assert!(
        !looked_up.load(std::sync::atomic::Ordering::SeqCst),
        "canceled evaluation looked up credentials"
    );
}

/// Go `TestEvaluateTimeoutIncludesKeyLookup` (provider_test.go:168).
#[tokio::test]
async fn evaluate_timeout_includes_key_lookup() {
    let mut cfg = test_config("boolean");
    cfg.timeout = Duration(GoDuration::from_nanos(1_000_000));
    let client = new_backend(
        &Context::background(),
        &cfg,
        Some(Arc::new(BlockingEnv)),
        vec![],
    )
    .await
    .expect("client constructs");
    let err = client
        .into_evaluator()
        .evaluate(&Context::background(), json!("state"))
        .await
        .expect_err("deadline exceeded during lookup");
    // Go `ErrorIs(err, context.DeadlineExceeded)`.
    assert!(
        err.to_string().contains("context deadline exceeded"),
        "{err}"
    );
}

/// Go `TestEvaluateRejectsInvalidState` (provider_test.go:191).
///
/// Deviation: Go also exercises channels, custom marshal errors, NaN and
/// infinity; `serde_json::Value` cannot represent those (documented in
/// docs/port/model.md). nil, nil map and nil slice all marshal to `null` in
/// Go, which `Value::Null` covers here.
#[tokio::test]
async fn evaluate_rejects_invalid_state() {
    for (name, state) in [
        ("null", json!(null)),
        ("nil map", json!(null)),
        ("nil slice", json!(null)),
        ("number", json!(1)),
        ("boolean", json!(true)),
    ] {
        let (env, looked_up) = ForbiddenEnv::new();
        let client = new_backend(
            &Context::background(),
            &test_config("boolean"),
            Some(Arc::new(env)),
            vec![],
        )
        .await
        .expect("client constructs");
        let err = client
            .into_evaluator()
            .evaluate(&Context::background(), state)
            .await
            .expect_err("invalid state");
        assert!(
            err.to_string().contains("string, object, or array"),
            "{name}: {err}"
        );
        assert!(
            !looked_up.load(std::sync::atomic::Ordering::SeqCst),
            "{name}: invalid state looked up credentials"
        );
    }
}
