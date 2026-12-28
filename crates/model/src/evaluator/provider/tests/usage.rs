//! Port of Go `usage_test.go`: token-usage accounting, cost estimation and
//! the usage observer contract, against wiremock. No real API calls.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use ruagent_config::latest::CostConfig;
use ruagent_core::Context;
use ruagent_platform::evaluator::{is_terminal, with_usage_observer, Usage};
use wiremock::matchers::{body_string_contains, method};
use wiremock::{Mock, MockServer, ResponseTemplate};

use super::map_env;
use super::no_env;
use super::observe;
use super::record_collector;
use super::reported_openai_usage;
use super::test_config;
use super::{new_backend, Backend};

/// Go `TestEvaluateUsagePresence` (usage_test.go:22).
#[tokio::test]
async fn evaluate_usage_presence() {
    struct Case {
        name: &'static str,
        usage: &'static str,
        want: Option<Usage>,
        want_err: bool,
    }
    let cases = vec![
        Case {
            name: "missing",
            usage: "",
            want: None,
            want_err: false,
        },
        Case {
            name: "null",
            usage: "null",
            want: None,
            want_err: false,
        },
        Case {
            name: "empty",
            usage: "{}",
            want: None,
            want_err: false,
        },
        Case {
            name: "missing input",
            usage: r#"{"output_tokens":1}"#,
            want: None,
            want_err: false,
        },
        Case {
            name: "missing output",
            usage: r#"{"input_tokens":1}"#,
            want: None,
            want_err: false,
        },
        Case {
            name: "null input",
            usage: r#"{"input_tokens":null,"output_tokens":0}"#,
            want: None,
            want_err: false,
        },
        Case {
            name: "null output",
            usage: r#"{"input_tokens":0,"output_tokens":null}"#,
            want: None,
            want_err: false,
        },
        Case {
            name: "zero",
            usage: r#"{"input_tokens":0,"output_tokens":0}"#,
            want: Some(Usage::default()),
            want_err: false,
        },
        Case {
            name: "reported",
            usage: r#"{"input_tokens":12,"output_tokens":3}"#,
            want: Some(Usage {
                input_tokens: 12,
                output_tokens: 3,
            }),
            want_err: false,
        },
        Case {
            name: "negative input",
            usage: r#"{"input_tokens":-1,"output_tokens":0}"#,
            want: None,
            want_err: true,
        },
        Case {
            name: "negative output",
            usage: r#"{"input_tokens":0,"output_tokens":-1}"#,
            want: None,
            want_err: true,
        },
        Case {
            name: "negative partial",
            usage: r#"{"input_tokens":-1}"#,
            want: None,
            want_err: true,
        },
        Case {
            name: "string",
            usage: r#""private-state""#,
            want: None,
            want_err: true,
        },
        Case {
            name: "array",
            usage: "[]",
            want: None,
            want_err: true,
        },
        Case {
            name: "string tokens",
            usage: r#"{"input_tokens":"12","output_tokens":0}"#,
            want: None,
            want_err: true,
        },
        Case {
            name: "fraction",
            usage: r#"{"input_tokens":1.5,"output_tokens":0}"#,
            want: None,
            want_err: true,
        },
        Case {
            name: "total overflow",
            usage: r#"{"input_tokens":9223372036854775807,"output_tokens":1}"#,
            want: None,
            want_err: true,
        },
        Case {
            name: "overflow",
            usage: r#"{"input_tokens":9223372036854775808,"output_tokens":0}"#,
            want: None,
            want_err: true,
        },
    ];
    for tt in cases {
        let mut body = String::from(
            r#"{"model":"jev-1.13.0","answers":{"evaluation":{"type":"noul","noul":0}}"#,
        );
        if !tt.usage.is_empty() {
            body.push_str(r#","usage":"#);
            body.push_str(tt.usage);
        }
        body.push('}');
        let srv = MockServer::start().await;
        Mock::given(method("POST"))
            .respond_with(ResponseTemplate::new(200).set_body_string(body))
            .mount(&srv)
            .await;
        let mut cfg = test_config("boolean");
        cfg.base_url = srv.uri().to_string();
        cfg.cost = Some(CostConfig {
            input: 2.0,
            output: 4.0,
            ..Default::default()
        });
        let client = new_backend(
            &Context::background(),
            &cfg,
            Some(map_env(&[("TYPESAFE_API_KEY", "token")])),
            vec![],
        )
        .await
        .expect("client constructs");
        let records = record_collector();
        let ctx = observe(&Context::background(), records.clone());
        let outcome = client
            .into_evaluator()
            .evaluate(&ctx, serde_json::json!("state"))
            .await;
        let result = match tt.want_err {
            true => {
                let err = outcome.expect_err(tt.name);
                let text = err.to_string();
                assert!(text.contains("invalid token usage"), "{}: {text}", tt.name);
                assert!(
                    is_terminal(&err),
                    "{}: invalid usage must not be recoverable",
                    tt.name
                );
                assert!(!text.contains("private-state"), "{}: {text}", tt.name);
                None
            }
            false => Some(outcome.expect(tt.name)),
        };
        let recs = records.lock().unwrap();
        assert_eq!(recs.len(), 1, "{}", tt.name);
        assert_eq!(recs[0].model, "jev-1.13.0", "{}", tt.name);
        assert_eq!(recs[0].usage, tt.want, "{}", tt.name);
        match tt.want {
            None => {
                assert_eq!(recs[0].cost, None, "{}", tt.name);
                if let Some(result) = &result {
                    assert_eq!(result.cost, None, "{}", tt.name);
                    assert_eq!(result.usage, Usage::default(), "{}", tt.name);
                }
            }
            Some(want) => {
                let cost = recs[0].cost.expect(tt.name);
                let want_cost = (want.input_tokens * 2 + want.output_tokens * 4) as f64 / 1e6;
                assert!((cost - want_cost).abs() < 1e-12, "{}: {cost}", tt.name);
                let result = result.as_ref().expect(tt.name);
                assert_eq!(result.cost, recs[0].cost, "{}", tt.name);
                assert_eq!(result.usage, want, "{}", tt.name);
            }
        }
    }
}

/// Go `TestEstimateCost` (usage_test.go:98).
#[tokio::test]
async fn estimate_cost() {
    struct Case {
        name: &'static str,
        base_url: &'static str,
        endpoint: &'static str,
        requested: &'static str,
        model: &'static str,
        price: Option<CostConfig>,
        want: f64,
        known: bool,
    }
    let cases = vec![
        Case {
            name: "resolved alias",
            base_url: "",
            endpoint: "",
            requested: "jev-latest",
            model: "jev-1.13.0",
            price: None,
            want: 0.084,
            known: true,
        },
        Case {
            name: "explicit official endpoint",
            base_url: "https://api.typesafe.ai/",
            endpoint: "",
            requested: "",
            model: "jev-1.13.0",
            price: None,
            want: 0.084,
            known: true,
        },
        Case {
            name: "exact official endpoint",
            base_url: "",
            endpoint: "https://api.typesafe.ai/v1/systemone",
            requested: "",
            model: "jev-1.13.0",
            price: None,
            want: 0.084,
            known: true,
        },
        Case {
            name: "exact custom endpoint",
            base_url: "",
            endpoint: "https://example.com/development/predict",
            requested: "",
            model: "jev-1.13.0",
            price: None,
            want: 0.0,
            known: false,
        },
        Case {
            name: "exact endpoint overrides official base",
            base_url: "https://api.typesafe.ai",
            endpoint: "https://example.com/development/predict",
            requested: "",
            model: "jev-1.13.0",
            price: None,
            want: 0.0,
            known: false,
        },
        Case {
            name: "exact endpoint overrides custom base",
            base_url: "https://example.com",
            endpoint: "https://api.typesafe.ai/v1/systemone",
            requested: "",
            model: "jev-1.13.0",
            price: None,
            want: 0.084,
            known: true,
        },
        Case {
            name: "exact custom path",
            base_url: "",
            endpoint: "https://api.typesafe.ai/development/predict",
            requested: "",
            model: "jev-1.13.0",
            price: None,
            want: 0.0,
            known: false,
        },
        Case {
            name: "exact lookalike endpoint",
            base_url: "",
            endpoint: "https://api.typesafe.ai.example.com/v1/systemone",
            requested: "",
            model: "jev-1.13.0",
            price: None,
            want: 0.0,
            known: false,
        },
        Case {
            name: "exact endpoint price override",
            base_url: "",
            endpoint: "https://example.com/development/predict",
            requested: "",
            model: "laya-rl-agent",
            price: Some(CostConfig {
                input: 1.0,
                output: 2.0,
                ..Default::default()
            }),
            want: 8.0,
            known: true,
        },
        Case {
            name: "unknown model",
            base_url: "",
            endpoint: "",
            requested: "",
            model: "jev-future",
            price: None,
            want: 0.0,
            known: false,
        },
        Case {
            name: "unresolved alias",
            base_url: "",
            endpoint: "",
            requested: "",
            model: "jev-latest",
            price: None,
            want: 0.0,
            known: false,
        },
        Case {
            name: "no requested model fallback",
            base_url: "",
            endpoint: "",
            requested: "jev-1.13.0",
            model: "jev-future",
            price: None,
            want: 0.0,
            known: false,
        },
        Case {
            name: "no response model",
            base_url: "",
            endpoint: "",
            requested: "jev-1.13.0",
            model: "",
            price: None,
            want: 0.0,
            known: false,
        },
        Case {
            name: "custom endpoint",
            base_url: "https://example.com",
            endpoint: "",
            requested: "",
            model: "jev-1.13.0",
            price: None,
            want: 0.0,
            known: false,
        },
        Case {
            name: "custom path",
            base_url: "https://api.typesafe.ai/proxy",
            endpoint: "",
            requested: "",
            model: "jev-1.13.0",
            price: None,
            want: 0.0,
            known: false,
        },
        Case {
            name: "lookalike endpoint",
            base_url: "https://api.typesafe.ai.example.com",
            endpoint: "",
            requested: "",
            model: "jev-1.13.0",
            price: None,
            want: 0.0,
            known: false,
        },
        Case {
            name: "override",
            base_url: "",
            endpoint: "",
            requested: "",
            model: "jev-1.13.0",
            price: Some(CostConfig {
                input: 3.0,
                output: 4.0,
                ..Default::default()
            }),
            want: 18.0,
            known: true,
        },
        Case {
            name: "custom override",
            base_url: "https://example.com",
            endpoint: "",
            requested: "",
            model: "unknown",
            price: Some(CostConfig {
                input: 1.0,
                output: 2.0,
                ..Default::default()
            }),
            want: 8.0,
            known: true,
        },
        Case {
            name: "free",
            base_url: "",
            endpoint: "",
            requested: "",
            model: "jev-1.13.0",
            price: Some(CostConfig::default()),
            want: 0.0,
            known: true,
        },
        Case {
            name: "free unknown model",
            base_url: "",
            endpoint: "",
            requested: "",
            model: "unknown",
            price: Some(CostConfig::default()),
            want: 0.0,
            known: true,
        },
        Case {
            name: "cache rates unused",
            base_url: "",
            endpoint: "",
            requested: "",
            model: "jev-1.13.0",
            price: Some(CostConfig {
                cache_read: 100.0,
                cache_write: 100.0,
                ..Default::default()
            }),
            want: 0.0,
            known: true,
        },
        Case {
            name: "overflow",
            base_url: "",
            endpoint: "",
            requested: "",
            model: "jev-1.13.0",
            price: Some(CostConfig {
                input: f64::MAX,
                ..Default::default()
            }),
            want: 0.0,
            known: false,
        },
    ];
    for tt in cases {
        let mut cfg = test_config("boolean");
        cfg.base_url = tt.base_url.into();
        cfg.endpoint = tt.endpoint.into();
        cfg.cost = tt.price;
        if !tt.requested.is_empty() {
            cfg.model = tt.requested.into();
        }
        let backend = new_backend(&Context::background(), &cfg, Some(no_env()), vec![])
            .await
            .expect(tt.name);
        let Backend::Typesafe(p) = backend else {
            panic!("expected the typesafe backend")
        };
        let usage = Usage {
            input_tokens: 2_000_000,
            output_tokens: 3_000_000,
        };
        let cost = p.client.estimate_cost(tt.model, Some(&usage));
        if tt.known {
            let cost = cost.unwrap_or_else(|| panic!("{}: cost known", tt.name));
            assert!((cost - tt.want).abs() < 1e-12, "{}: {cost}", tt.name);
            let zero = p
                .client
                .estimate_cost(tt.model, Some(&Usage::default()))
                .unwrap_or_else(|| panic!("{}: zero usage priced", tt.name));
            assert_eq!(zero, 0.0, "{}", tt.name);
        } else {
            assert!(cost.is_none(), "{}: {cost:?}", tt.name);
        }
        assert!(
            p.client.estimate_cost(tt.model, None).is_none(),
            "{}",
            tt.name
        );
    }
}

/// Go `TestEvaluateObservesFailureUsage` (usage_test.go:159).
#[tokio::test]
async fn evaluate_observes_failure_usage() {
    let cases: Vec<(&str, String, bool)> = vec![
        (
            "invalid answer",
            super::response_body(r#"{"type":"noul","noul":"invalid"}"#),
            true,
        ),
        (
            "missing answers",
            r#"{"model":"resolved","usage":{"input_tokens":12,"output_tokens":3}}"#.into(),
            true,
        ),
        (
            "malformed answers",
            r#"{"model":"resolved","answers":[],"usage":{"input_tokens":12,"output_tokens":3}}"#
                .into(),
            true,
        ),
        (
            "missing model",
            r#"{"usage":{"input_tokens":12,"output_tokens":3}}"#.into(),
            true,
        ),
        (
            "malformed model",
            r#"{"model":123,"usage":{"input_tokens":12,"output_tokens":3}}"#.into(),
            true,
        ),
        ("invalid json", "private-state".into(), false),
        (
            "partial json",
            r#"{"usage":{"input_tokens":12,"output_tokens":3},"answers":"#.into(),
            false,
        ),
    ];
    for (name, body, known) in cases {
        for status in [200u16, 500] {
            let label = format!("{name}/{status}");
            let srv = MockServer::start().await;
            Mock::given(method("POST"))
                .respond_with(ResponseTemplate::new(status).set_body_string(body.clone()))
                .mount(&srv)
                .await;
            let mut cfg = test_config("boolean");
            cfg.base_url = srv.uri().to_string();
            cfg.cost = Some(CostConfig {
                input: 1.0,
                ..Default::default()
            });
            let client = new_backend(
                &Context::background(),
                &cfg,
                Some(map_env(&[("TYPESAFE_API_KEY", "token")])),
                vec![],
            )
            .await
            .expect("client constructs");
            let records = record_collector();
            let ctx = observe(&Context::background(), records.clone());
            let outcome = client
                .into_evaluator()
                .evaluate(&ctx, serde_json::json!("state"))
                .await;
            assert!(outcome.is_err(), "{label}");
            let recs = records.lock().unwrap();
            assert_eq!(recs.len(), 1, "{label}");
            if known {
                assert_eq!(
                    recs[0].usage,
                    Some(Usage {
                        input_tokens: 12,
                        output_tokens: 3
                    }),
                    "{label}"
                );
                let cost = recs[0].cost.expect(&label);
                assert!((cost - 12e-6).abs() < 1e-12, "{label}: {cost}");
            } else {
                assert_eq!(recs[0].usage, None, "{label}");
                assert_eq!(recs[0].cost, None, "{label}");
            }
        }
    }
}

/// Go `TestEvaluateConcurrentObservers` (usage_test.go:207).
///
/// Each of the 20 concurrent evaluations gets its own usage observer and its
/// own echoed token count; the response is selected by a state marker so the
/// mock can vary its body per request.
#[tokio::test]
async fn evaluate_concurrent_observers() {
    let srv = MockServer::start().await;
    // The closing brace makes each marker unique: `"tokens":1}` never
    // matches a `"tokens":12}` body.
    for tokens in (1..=20i64).rev() {
        Mock::given(body_string_contains(format!("\"tokens\":{tokens}}}")))
            .respond_with(ResponseTemplate::new(200).set_body_string(format!(
                r#"{{"model":"jev-1.13.0","answers":{{"evaluation":{{"type":"noul","noul":0}}}},"usage":{{"input_tokens":{tokens},"output_tokens":0}}}}"#
            )))
            .mount(&srv)
            .await;
    }
    let mut cfg = test_config("boolean");
    cfg.base_url = srv.uri().to_string();
    cfg.cost = Some(CostConfig {
        input: 2.0,
        ..Default::default()
    });
    let retained = Arc::new(AtomicBool::new(false));
    let flag = retained.clone();
    let construction_ctx = with_usage_observer(
        &Context::background(),
        Some(Arc::new(move |_| {
            flag.store(true, Ordering::SeqCst);
        })),
    );
    let client = new_backend(
        &construction_ctx,
        &cfg,
        Some(map_env(&[("TYPESAFE_API_KEY", "token")])),
        vec![],
    )
    .await
    .expect("client constructs");
    let evaluator = client.into_evaluator();
    let mut handles = Vec::new();
    for i in 0..20i64 {
        let ev = evaluator.clone();
        let records = record_collector();
        let recs = records.clone();
        handles.push(tokio::spawn(async move {
            let tokens = i + 1;
            let ctx = observe(&Context::background(), recs);
            let result = ev
                .evaluate(&ctx, serde_json::json!({"tokens": tokens}))
                .await
                .expect("evaluation succeeds");
            let recs = records.lock().unwrap();
            assert_eq!(recs.len(), 1);
            assert_eq!(
                recs[0].usage,
                Some(Usage {
                    input_tokens: tokens,
                    output_tokens: 0
                })
            );
            let cost = recs[0].cost.expect("cost estimated");
            assert!((cost - tokens as f64 * 2e-6).abs() < 1e-12, "{cost}");
            assert_eq!(result.cost, recs[0].cost);
        }));
    }
    for handle in handles {
        handle.await.expect("task joins");
    }
    assert!(
        !retained.load(Ordering::SeqCst),
        "observer from construction context was retained"
    );
}

/// Go `TestNewSnapshotsCost` (usage_test.go:250).
#[tokio::test]
async fn new_snapshots_cost() {
    let mut cfg = test_config("boolean");
    cfg.cost = Some(CostConfig {
        input: 2.0,
        output: 4.0,
        ..Default::default()
    });
    let backend = new_backend(&Context::background(), &cfg, Some(no_env()), vec![])
        .await
        .expect("client constructs");
    let Backend::Typesafe(p) = &backend else {
        panic!("expected the typesafe backend")
    };
    cfg.cost = Some(CostConfig {
        input: 100.0,
        output: 200.0,
        ..Default::default()
    });
    let cost = p
        .client
        .estimate_cost(
            "unknown",
            Some(&Usage {
                input_tokens: 1_000_000,
                output_tokens: 1_000_000,
            }),
        )
        .expect("cost estimated");
    assert!((cost - 6.0).abs() < 1e-12, "{cost}");
}

/// Go `TestEvaluateResolvedPricing` (usage_test.go:263).
#[tokio::test]
async fn evaluate_resolved_pricing() {
    struct Case {
        name: &'static str,
        model: &'static str,
        price: Option<CostConfig>,
        known: bool,
        cost: f64,
    }
    let cases = vec![
        Case {
            name: "resolved alias",
            model: "jev-1.13.0",
            price: None,
            known: true,
            cost: 12.0 * 0.042 / 1e6,
        },
        Case {
            name: "unknown model",
            model: "future",
            price: None,
            known: false,
            cost: 0.0,
        },
        Case {
            name: "unresolved alias",
            model: "jev-latest",
            price: None,
            known: false,
            cost: 0.0,
        },
        Case {
            name: "free",
            model: "future",
            price: Some(CostConfig::default()),
            known: true,
            cost: 0.0,
        },
    ];
    for tt in cases {
        let srv = MockServer::start().await;
        Mock::given(method("POST"))
            .respond_with(ResponseTemplate::new(200).set_body_string(format!(
                r#"{{"model":"{}","answers":{{"evaluation":{{"type":"noul","noul":0}}}},"usage":{{"input_tokens":12,"output_tokens":3}}}}"#,
                tt.model
            )))
            .mount(&srv)
            .await;
        let mut cfg = test_config("boolean");
        cfg.model = "jev-latest".into();
        cfg.cost = tt.price;
        let backend = new_backend(
            &Context::background(),
            &cfg,
            Some(map_env(&[("TYPESAFE_API_KEY", "token")])),
            vec![],
        )
        .await
        .expect(tt.name);
        let Backend::Typesafe(mut p) = backend else {
            panic!("expected the typesafe backend")
        };
        // Exercise official pricing against a local response, never the
        // public API.
        p.client.endpoint = srv.uri().to_string();
        let evaluator = Backend::Typesafe(p).into_evaluator();
        let records = record_collector();
        let ctx = observe(&Context::background(), records.clone());
        let result = evaluator
            .evaluate(&ctx, serde_json::json!("state"))
            .await
            .expect(tt.name);
        let recs = records.lock().unwrap();
        assert_eq!(recs.len(), 1, "{}", tt.name);
        assert_eq!(recs[0].model, tt.model, "{}", tt.name);
        assert_eq!(recs[0].cost, result.cost, "{}", tt.name);
        if tt.known {
            let cost = result
                .cost
                .unwrap_or_else(|| panic!("{}: cost known", tt.name));
            assert!((cost - tt.cost).abs() < 1e-12, "{}: {cost}", tt.name);
        } else {
            assert!(result.cost.is_none(), "{}", tt.name);
        }
    }
}

/// Go `TestEvaluateObservesOnlyAttemptedRequests` (usage_test.go:307).
#[tokio::test]
async fn evaluate_observes_only_attempted_requests() {
    for key in ["", "token"] {
        let mut cfg = test_config("boolean");
        cfg.base_url = "http://127.0.0.1:1".into();
        let client = new_backend(
            &Context::background(),
            &cfg,
            Some(map_env(&[("TYPESAFE_API_KEY", key)])),
            vec![],
        )
        .await
        .expect("client constructs");
        let records = record_collector();
        let ctx = observe(&Context::background(), records.clone());
        client
            .into_evaluator()
            .evaluate(&ctx, serde_json::json!("state"))
            .await
            .expect_err("unreachable port");
        let recs = records.lock().unwrap();
        if key.is_empty() {
            assert!(
                recs.is_empty(),
                "local credential failures are not paid requests"
            );
        } else {
            assert_eq!(recs.len(), 1);
            assert_eq!(recs[0].usage, None);
            assert_eq!(recs[0].cost, None);
            assert_eq!(recs[0].model, "jev-test");
        }
    }
}

/// Go `TestReportedOpenAIUsage` (usage_test.go:332).
#[tokio::test]
async fn reported_openai_usage_direct() {
    let cases: Vec<(&str, Option<Usage>, bool)> = vec![
        (
            r#"{"input_tokens":12}"#,
            Some(Usage {
                input_tokens: 12,
                output_tokens: 0,
            }),
            false,
        ),
        (
            r#"{"input_tokens":0,"output_tokens":0}"#,
            Some(Usage::default()),
            false,
        ),
        (r#"{"input_tokens":null}"#, None, false),
        ("null", None, false),
        ("{}", None, false),
        (r#"{"input_tokens":-1}"#, None, true),
        (r#"{"input_tokens":12,"output_tokens":-1}"#, None, true),
        (r#"{"input_tokens":1.5}"#, None, true),
    ];
    for (raw, want, invalid) in cases {
        let value: serde_json::Value = serde_json::from_str(raw).expect("case is JSON");
        let outcome = reported_openai_usage(Some(&value));
        if invalid {
            assert!(outcome.is_err(), "{raw}");
        } else {
            let usage = outcome.expect(raw);
            assert_eq!(usage, want, "{raw}");
        }
    }
}
