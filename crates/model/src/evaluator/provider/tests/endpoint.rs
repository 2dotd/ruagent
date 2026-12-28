//! Port of Go `endpoint_test.go`: exact-endpoint handling — verbatim
//! endpoint preservation (trailing slash, escapes), endpoint validation, the
//! Laya-shaped custom endpoint flow, and failure sanitization. No real API
//! calls; everything runs against wiremock.

use std::sync::Arc;

use ruagent_core::Context;
use ruagent_platform::evaluator::Usage;
use serde_json::{json, Value};
use wiremock::matchers::{any, method};
use wiremock::{Mock, MockServer, ResponseTemplate};

use super::json_eq;
use super::observe;
use super::record_collector;
use super::test_config;
use super::{map_env, new_backend, no_env, Backend, ForbiddenEnv};

/// Go `TestNewExactEndpoint` (endpoint_test.go:19). The exact endpoint wins
/// over the base URL, verbatim; official pricing stays off. Go also asserts
/// `CheckRedirect == http.ErrUseLastResponse` — Rust's `no_redirect` client
/// has no introspectable policy, so the no-redirect behaviour is asserted
/// via `evaluate_exact_endpoint_failures` instead (documented deviation).
#[tokio::test]
async fn new_exact_endpoint() {
    for endpoint in [
        "https://example.com/development/predict",
        "https://example.com/development/predict/",
        "https://example.com/custom%2Fpath",
    ] {
        let mut cfg = test_config("boolean");
        cfg.base_url = "https://ignored.example.com".into();
        cfg.endpoint = endpoint.into();
        let (env, looked_up) = ForbiddenEnv::new();
        let backend = new_backend(&Context::background(), &cfg, Some(Arc::new(env)), vec![])
            .await
            .expect(endpoint);
        assert!(
            !looked_up.load(std::sync::atomic::Ordering::SeqCst),
            "{endpoint}: construction must not look up credentials"
        );
        let Backend::Typesafe(p) = backend else {
            panic!("expected the typesafe backend")
        };
        assert_eq!(p.client.endpoint, endpoint, "{endpoint}");
        assert!(!p.client.official_pricing, "{endpoint}");
    }
}

/// Go `TestNewRejectsInvalidEndpoint` (endpoint_test.go:45).
#[tokio::test]
async fn new_rejects_invalid_endpoint() {
    for endpoint in [
        "relative/path",
        "ftp://example.com",
        "https://",
        " ",
        "https://user:private-token@example.com/predict",
        "https://example.com/predict?private-token",
        "https://example.com/predict?",
        "https://example.com/predict#private-token",
        "https://example.com/%",
    ] {
        let mut cfg = test_config("boolean");
        cfg.endpoint = endpoint.into();
        let err = new_backend(&Context::background(), &cfg, Some(no_env()), vec![])
            .await
            .err()
            .expect(endpoint);
        assert!(
            !err.to_string().contains("private-token"),
            "{endpoint}: {err}"
        );
    }
}

/// Go `TestEvaluateLayaEndpoint` (endpoint_test.go:65): a custom endpoint
/// with an unknown model and an exclusive token key — the request keeps the
/// endpoint verbatim, the response drives model/usage/cost, and exactly one
/// usage record is observed.
#[tokio::test]
async fn evaluate_laya_endpoint() {
    struct Case {
        kind: &'static str,
        answer: &'static str,
    }
    let cases = vec![
        Case {
            kind: "boolean",
            answer: r#"{"type":"noul","noul":0.8924,"confidence":0.8924}"#,
        },
        Case {
            kind: "choice",
            answer: r#"{"type":"choice","choice":"billing","probabilities":{"billing":0.9173,"technical":0.0827},"confidence":0.5882}"#,
        },
        Case {
            kind: "score",
            answer: r#"{"type":"score","score":1.2204,"probabilities":{"0":0.0544,"1":0.6709,"2":0.2747},"confidence":0.289}"#,
        },
    ];
    for tt in cases {
        let srv = MockServer::start().await;
        Mock::given(any())
            .respond_with(ResponseTemplate::new(200).set_body_string(format!(
                r#"{{"model":"laya-rl-agent","answers":{{"evaluation":{}}},"usage":{{"input_tokens":45,"output_tokens":0}},"routing":{{"model":"english"}}}}"#,
                tt.answer
            )))
            .mount(&srv)
            .await;
        let mut cfg = test_config(tt.kind);
        cfg.model = "english".into();
        cfg.token_key = "BASETEN_API_KEY".into();
        if tt.kind == "choice" {
            cfg.choices.clear();
            cfg.choices
                .insert("billing".into(), "Invoices, payments, and refunds.".into());
            cfg.choices.insert(
                "technical".into(),
                "Software bugs and technical support.".into(),
            );
        }
        let state = json!({"message": "Please refund the duplicate invoice charge."});
        cfg.endpoint = format!("{}/development/predict", srv.uri());
        let client = new_backend(
            &Context::background(),
            &cfg,
            Some(map_env(&[("BASETEN_API_KEY", "test-secret")])),
            vec![],
        )
        .await
        .expect(tt.kind);
        let records = record_collector();
        let ctx = observe(&Context::background(), records.clone());
        let result = client
            .into_evaluator()
            .evaluate(&ctx, state.clone())
            .await
            .expect(tt.kind);

        let reqs = srv.received_requests().await.unwrap();
        assert_eq!(reqs.len(), 1, "{}", tt.kind);
        let req = &reqs[0];
        assert_eq!(req.method, http::Method::POST, "{}", tt.kind);
        assert_eq!(req.url.path(), "/development/predict", "{}", tt.kind);
        assert_eq!(
            req.headers.get("authorization").unwrap().to_str().unwrap(),
            "Bearer test-secret",
            "{}",
            tt.kind
        );
        assert_eq!(
            req.headers.get("content-type").unwrap().to_str().unwrap(),
            "application/json",
            "{}",
            tt.kind
        );
        let body: Value = serde_json::from_slice(&req.body).expect("request body is JSON");
        assert_eq!(body["model"], json!("english"), "{}", tt.kind);
        assert!(
            json_eq(&body["state"], &state),
            "{}: state {}",
            tt.kind,
            body["state"]
        );
        let questions = body["questions"]
            .as_object()
            .unwrap_or_else(|| panic!("{}: questions", tt.kind));
        assert_eq!(questions.len(), 1, "{}", tt.kind);
        // Go unmarshals `Questions["evaluation"]` (a json.RawMessage) into
        // the question struct: the value is the question object itself.
        let question = &questions["evaluation"];
        let want_type = if tt.kind == "boolean" {
            "noul"
        } else {
            tt.kind
        };
        assert_eq!(question["type"], json!(want_type), "{}", tt.kind);

        assert_eq!(result.model, "laya-rl-agent", "{}", tt.kind);
        assert_eq!(result.r#type, tt.kind, "{}", tt.kind);
        assert_eq!(
            result.usage,
            Usage {
                input_tokens: 45,
                output_tokens: 0
            },
            "{}",
            tt.kind
        );
        assert!(
            result.cost.is_none(),
            "{}: {cost:?}",
            tt.kind,
            cost = result.cost
        );
        match tt.kind {
            "boolean" => {
                let probability = result
                    .probability
                    .unwrap_or_else(|| panic!("{}: probability", tt.kind));
                assert!(
                    (probability - 0.8924).abs() < 1e-9,
                    "{}: {probability}",
                    tt.kind
                );
            }
            "choice" => {
                assert_eq!(result.choice, "billing", "{}", tt.kind);
                assert!(
                    json_eq(
                        &serde_json::to_value(&result.probabilities).unwrap(),
                        &json!({"billing": 0.9173, "technical": 0.0827})
                    ),
                    "{}: {:?}",
                    tt.kind,
                    result.probabilities
                );
            }
            "score" => {
                let score = result.score.unwrap_or_else(|| panic!("{}: score", tt.kind));
                assert!((score - 1.2204).abs() < 1e-9, "{}: {score}", tt.kind);
            }
            _ => unreachable!(),
        }

        let recs = records.lock().unwrap();
        assert_eq!(recs.len(), 1, "{}", tt.kind);
        assert_eq!(recs[0].model, result.model, "{}", tt.kind);
        assert_eq!(recs[0].usage, Some(result.usage), "{}", tt.kind);
        assert!(
            recs[0].cost.is_none(),
            "{}: {cost:?}",
            tt.kind,
            cost = recs[0].cost
        );
    }
}

/// Go `TestEvaluateExactEndpointFailures` (endpoint_test.go:142): every
/// failure shape keeps the secrets out of the error, and a redirect is never
/// followed.
#[tokio::test]
async fn evaluate_exact_endpoint_failures() {
    let target = MockServer::start().await;
    Mock::given(any())
        .respond_with(ResponseTemplate::new(200))
        .mount(&target)
        .await;
    struct Case {
        name: &'static str,
        status: u16,
        body: &'static str,
    }
    let cases = vec![
        Case {
            name: "redirect",
            status: 307,
            body: "private-token private-state",
        },
        Case {
            name: "server error",
            status: 500,
            body: "private-token private-state",
        },
        Case {
            name: "invalid JSON",
            status: 200,
            body: "private-token private-state",
        },
        Case {
            name: "missing model",
            status: 200,
            body: r#"{"answers":{"evaluation":{"type":"noul","noul":0.5}}}"#,
        },
        Case {
            name: "invalid answer",
            status: 200,
            body: r#"{"model":"laya-rl-agent","answers":{"evaluation":{"type":"noul","noul":2}}}"#,
        },
    ];
    for tt in cases {
        let srv = MockServer::start().await;
        Mock::given(method("POST"))
            .respond_with(
                ResponseTemplate::new(tt.status)
                    .insert_header("location", target.uri().to_string())
                    .set_body_string(tt.body),
            )
            .mount(&srv)
            .await;
        let mut cfg = test_config("boolean");
        cfg.endpoint = format!("{}/predict", srv.uri());
        let client = new_backend(
            &Context::background(),
            &cfg,
            Some(map_env(&[("TYPESAFE_API_KEY", "private-token")])),
            vec![],
        )
        .await
        .expect(tt.name);
        let err = client
            .into_evaluator()
            .evaluate(&Context::background(), json!("private-state"))
            .await
            .expect_err(tt.name)
            .to_string();
        assert!(!err.contains("private-token"), "{}: {err}", tt.name);
        assert!(!err.contains("private-state"), "{}: {err}", tt.name);
    }
    assert!(
        target.received_requests().await.unwrap().is_empty(),
        "a redirect was followed"
    );
}
