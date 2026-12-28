//! Port of Go `google_test.go`: the Gemini Decisions backend against
//! wiremock — request shape, credential fallback, token source, documented
//! answer tolerance, response validation, redirects, endpoint and pricing.
//! No real API calls.

use std::sync::Arc;

use ruagent_core::Context;
use ruagent_platform::evaluator::Usage;
use serde_json::{json, Value};
use wiremock::matchers::{any, method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

use crate::provider::options::{with_token_source, TokenSource};

use super::json_eq;
use super::test_config;
use super::{map_env, no_env, reported_google_usage, GOOGLE_SUM_TOLERANCE};
use super::{new_backend, Backend, GOOGLE_BASE_URL};

/// Go `googleConfig` (google_test.go:21).
fn google_config(kind: &str, endpoint: &str) -> ruagent_config::latest::EvaluatorConfig {
    let mut cfg = test_config(kind);
    cfg.provider = "google".into();
    cfg.model = "gemini-decision-1".into();
    cfg.endpoint = endpoint.into();
    cfg
}

/// Go `googleAnswers` (google_test.go:27).
pub(super) fn google_answers(answer: &str) -> String {
    format!(
        r#"{{"answers":{{"evaluation":{answer}}},"usage":{{"total_input_tokens":12,"total_output_tokens":0,"total_thought_tokens":0}}}}"#
    )
}

/// Go `TestGoogleRequestShape` (google_test.go:56).
#[tokio::test]
async fn google_request_shape() {
    struct Case {
        kind: &'static str,
        answer: &'static str,
        state: Value,
        want_input: &'static str,
        question: Value,
    }
    let cases = vec![
        Case {
            kind: "boolean",
            answer: r#"{"type":"noul","noul":0.9,"confidence":0.9}"#,
            state: json!({"tool": "shell"}),
            want_input: r#"{"tool":"shell"}"#,
            question: json!({"type": "noul", "instructions": "Assess the state."}),
        },
        Case {
            kind: "choice",
            answer: r#"{"type":"choice","choice":"safe","probabilities":{"safe":0.75,"unsafe":0.25}}"#,
            state: json!("raw text"),
            want_input: "raw text",
            question: json!({
                "type": "choice", "instructions": "Assess the state.",
                "criteria": {"safe": "Safe to proceed", "unsafe": "Do not proceed"},
            }),
        },
        Case {
            kind: "score",
            answer: r#"{"type":"score","score":1.5,"legend":{"0":"Low"},"probabilities":{"0":0.25,"1":0.5,"2":0.25}}"#,
            state: json!([1, 2]),
            want_input: "[1,2]",
            question: json!({
                "type": "score", "instructions": "Assess the state.",
                "criteria": ["Low", "Medium", "High"],
            }),
        },
    ];
    for tt in cases {
        let srv = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/v1beta/decisions"))
            .respond_with(ResponseTemplate::new(200).set_body_string(google_answers(tt.answer)))
            .mount(&srv)
            .await;
        let client = new_backend(
            &Context::background(),
            &google_config(tt.kind, &format!("{}/v1beta/decisions", srv.uri())),
            Some(map_env(&[("GOOGLE_API_KEY", "key")])),
            vec![],
        )
        .await
        .expect("client constructs");
        let result = client
            .into_evaluator()
            .evaluate(&Context::background(), tt.state.clone())
            .await
            .expect(tt.kind);

        let reqs = srv.received_requests().await.unwrap();
        assert_eq!(reqs.len(), 1, "{}", tt.kind);
        let req = &reqs[0];
        assert_eq!(req.url.path(), "/v1beta/decisions", "{}", tt.kind);
        assert!(req.url.query().is_none(), "{}", tt.kind);
        assert_eq!(
            req.headers.get("x-goog-api-key").unwrap().to_str().unwrap(),
            "key",
            "{}",
            tt.kind
        );
        assert!(
            req.headers.get("authorization").is_none(),
            "{}: API keys must not ride Authorization",
            tt.kind
        );
        let body: Value = serde_json::from_slice(&req.body).expect("request body is JSON");
        assert_eq!(body["model"], json!("gemini-decision-1"), "{}", tt.kind);
        assert_eq!(body["input"].as_str(), Some(tt.want_input), "{}", tt.kind);
        assert!(body.get("state").is_none(), "{}", tt.kind);
        assert!(
            json_eq(&body["questions"], &json!({"evaluation": tt.question})),
            "{}: questions {}",
            tt.kind,
            body["questions"]
        );

        assert_eq!(result.model, "gemini-decision-1", "{}", tt.kind);
        assert_eq!(
            result.usage,
            Usage {
                input_tokens: 12,
                output_tokens: 0
            },
            "{}",
            tt.kind
        );
    }
}

/// Go `TestGoogleCredentials` (google_test.go:92).
#[tokio::test]
async fn google_credentials() {
    struct Case {
        name: &'static str,
        token_key: &'static str,
        env: &'static [(&'static str, &'static str)],
        want: &'static str,
    }
    let cases = vec![
        Case {
            name: "google key",
            token_key: "",
            env: &[("GOOGLE_API_KEY", "google")],
            want: "google",
        },
        Case {
            name: "gemini fallback",
            token_key: "",
            env: &[("GEMINI_API_KEY", "gemini")],
            want: "gemini",
        },
        Case {
            name: "google wins",
            token_key: "",
            env: &[("GOOGLE_API_KEY", "google"), ("GEMINI_API_KEY", "gemini")],
            want: "google",
        },
        Case {
            name: "blank google falls back",
            token_key: "",
            env: &[("GOOGLE_API_KEY", " "), ("GEMINI_API_KEY", "gemini")],
            want: "gemini",
        },
        Case {
            name: "explicit google key also falls back",
            token_key: "GOOGLE_API_KEY",
            env: &[("GEMINI_API_KEY", "gemini")],
            want: "gemini",
        },
        Case {
            name: "explicit gemini key",
            token_key: "GEMINI_API_KEY",
            env: &[("GEMINI_API_KEY", "gemini"), ("GOOGLE_API_KEY", "google")],
            want: "gemini",
        },
        Case {
            name: "explicit gemini key is exclusive",
            token_key: "GEMINI_API_KEY",
            env: &[("GOOGLE_API_KEY", "google")],
            want: "",
        },
        Case {
            name: "custom key is exclusive",
            token_key: "CUSTOM",
            env: &[("GOOGLE_API_KEY", "google"), ("GEMINI_API_KEY", "gemini")],
            want: "",
        },
        Case {
            name: "custom key",
            token_key: "CUSTOM",
            env: &[("CUSTOM", "custom")],
            want: "custom",
        },
        Case {
            name: "no key",
            token_key: "",
            env: &[],
            want: "",
        },
    ];
    for tt in cases {
        let srv = MockServer::start().await;
        Mock::given(method("POST"))
            .respond_with(
                ResponseTemplate::new(200)
                    .set_body_string(google_answers(r#"{"type":"noul","noul":0.5}"#)),
            )
            .mount(&srv)
            .await;
        let mut cfg = google_config("boolean", &srv.uri().to_string());
        cfg.token_key = tt.token_key.into();
        let client = new_backend(
            &Context::background(),
            &cfg,
            Some(if tt.env.is_empty() {
                no_env()
            } else {
                map_env(tt.env)
            }),
            vec![],
        )
        .await
        .expect("client constructs");
        let outcome = client
            .into_evaluator()
            .evaluate(&Context::background(), serde_json::json!("state"))
            .await;
        if tt.want.is_empty() {
            let err = outcome.expect_err(tt.name);
            assert_eq!(
                err.to_string(),
                "evaluator API key is missing",
                "{}",
                tt.name
            );
            assert!(
                srv.received_requests().await.unwrap().is_empty(),
                "{}: missing key must not request",
                tt.name
            );
            continue;
        }
        outcome.expect(tt.name);
        let reqs = srv.received_requests().await.unwrap();
        assert_eq!(reqs.len(), 1, "{}", tt.name);
        assert_eq!(
            reqs[0]
                .headers
                .get("x-goog-api-key")
                .unwrap()
                .to_str()
                .unwrap(),
            tt.want,
            "{}",
            tt.name
        );
    }
}

/// Go `TestGoogleTokenSourceUsesBearer` (google_test.go:134).
#[tokio::test]
async fn google_token_source_uses_bearer() {
    let srv = MockServer::start().await;
    Mock::given(method("POST"))
        .respond_with(
            ResponseTemplate::new(200)
                .set_body_string(google_answers(r#"{"type":"noul","noul":0.5}"#)),
        )
        .mount(&srv)
        .await;
    let source: TokenSource =
        Arc::new(|_ctx: &Context| Box::pin(std::future::ready(Ok("oauth".to_string()))));
    let client = new_backend(
        &Context::background(),
        &google_config("boolean", &srv.uri().to_string()),
        Some(no_env()),
        vec![with_token_source(source)],
    )
    .await
    .expect("client constructs");
    client
        .into_evaluator()
        .evaluate(&Context::background(), serde_json::json!("state"))
        .await
        .expect("evaluation succeeds");
    let reqs = srv.received_requests().await.unwrap();
    assert_eq!(reqs.len(), 1);
    assert_eq!(
        reqs[0]
            .headers
            .get("authorization")
            .unwrap()
            .to_str()
            .unwrap(),
        "Bearer oauth"
    );
    assert!(
        reqs[0].headers.get("x-goog-api-key").is_none(),
        "token source must not send an API key"
    );
}

/// Go `TestGoogleDocumentedAnswers` (google_test.go:147).
#[tokio::test]
async fn google_documented_answers() {
    struct Case {
        kind: &'static str,
        answer: &'static str,
        want_probs: usize,
    }
    let cases = vec![
        Case {
            kind: "choice",
            answer: r#"{"type":"choice","choice":"safe","probabilities":{"safe":0.996,"unsafe":0.003}}"#,
            want_probs: 2,
        },
        Case {
            kind: "score",
            answer: r#"{"type":"score","score":1.12,"probabilities":{"0":0.03,"1":0.83,"2":0.15}}"#,
            want_probs: 3,
        },
    ];
    for tt in cases {
        let srv = MockServer::start().await;
        Mock::given(method("POST"))
            .respond_with(ResponseTemplate::new(200).set_body_string(google_answers(tt.answer)))
            .mount(&srv)
            .await;
        let client = new_backend(
            &Context::background(),
            &google_config(tt.kind, &srv.uri().to_string()),
            Some(map_env(&[("GOOGLE_API_KEY", "key")])),
            vec![],
        )
        .await
        .expect("client constructs");
        let result = client
            .into_evaluator()
            .evaluate(&Context::background(), serde_json::json!("state"))
            .await
            .expect(tt.kind);
        assert_eq!(result.probabilities.len(), tt.want_probs, "{}", tt.kind);
    }

    // A 0.994 sum is within the Gemini tolerance.
    let srv = MockServer::start().await;
    Mock::given(method("POST"))
        .respond_with(ResponseTemplate::new(200).set_body_string(google_answers(
            r#"{"type":"choice","choice":"safe","probabilities":{"safe":0.99,"unsafe":0.004}}"#,
        )))
        .mount(&srv)
        .await;
    let client = new_backend(
        &Context::background(),
        &google_config("choice", &srv.uri().to_string()),
        Some(map_env(&[("GOOGLE_API_KEY", "key")])),
        vec![],
    )
    .await
    .expect("client constructs");
    client
        .into_evaluator()
        .evaluate(&Context::background(), serde_json::json!("state"))
        .await
        .expect("a 0.994 sum is within the Gemini tolerance");

    for answer in [
        r#"{"type":"choice","choice":"safe","probabilities":{"safe":0.99,"unsafe":0.004}}"#,
        r#"{"type":"choice","choice":"safe","probabilities":{"safe":0.99,"unsafe":0.03}}"#,
        r#"{"type":"choice","choice":"safe","probabilities":{"safe":0.96,"unsafe":0.02}}"#,
    ] {
        let srv = MockServer::start().await;
        Mock::given(method("POST"))
            .respond_with(ResponseTemplate::new(200).set_body_string(google_answers(answer)))
            .mount(&srv)
            .await;
        let client = new_backend(
            &Context::background(),
            &google_config("choice", &srv.uri().to_string()),
            Some(map_env(&[("GOOGLE_API_KEY", "key")])),
            vec![],
        )
        .await
        .expect("client constructs");
        let result = client
            .into_evaluator()
            .evaluate(&Context::background(), serde_json::json!("state"))
            .await
            .expect(answer);
        assert_eq!(
            result.probability_tolerance, GOOGLE_SUM_TOLERANCE,
            "{answer}"
        );
    }
}

/// Go `TestGoogleRejectsInvalidResponses` (google_test.go:183).
#[tokio::test]
async fn google_rejects_invalid_responses() {
    struct Case {
        name: &'static str,
        kind: &'static str,
        status: u16,
        body: String,
        want_err: &'static str,
    }
    let cases = vec![
        Case {
            name: "wrong type",
            kind: "boolean",
            status: 200,
            body: google_answers(r#"{"type":"choice","choice":"a"}"#),
            want_err: "does not match the question",
        },
        Case {
            name: "missing evaluation",
            kind: "boolean",
            status: 200,
            body: r#"{"answers":{}}"#.into(),
            want_err: "missing the evaluation answer",
        },
        Case {
            name: "probability above one",
            kind: "boolean",
            status: 200,
            body: google_answers(r#"{"type":"noul","noul":1.5}"#),
            want_err: "invalid probability",
        },
        Case {
            name: "sum outside tolerance",
            kind: "choice",
            status: 200,
            body: google_answers(
                r#"{"type":"choice","choice":"safe","probabilities":{"safe":0.8,"unsafe":0.23}}"#,
            ),
            want_err: "do not sum to one",
        },
        Case {
            name: "unknown choice",
            kind: "choice",
            status: 200,
            body: google_answers(
                r#"{"type":"choice","choice":"other","probabilities":{"safe":0.5,"unsafe":0.5}}"#,
            ),
            want_err: "unknown choice",
        },
        Case {
            name: "non-max choice",
            kind: "choice",
            status: 200,
            body: google_answers(
                r#"{"type":"choice","choice":"unsafe","probabilities":{"safe":0.8,"unsafe":0.2}}"#,
            ),
            want_err: "highest-probability",
        },
        Case {
            name: "score out of range",
            kind: "score",
            status: 200,
            body: google_answers(
                r#"{"type":"score","score":3,"probabilities":{"0":0.3,"1":0.3,"2":0.4}}"#,
            ),
            want_err: "invalid score",
        },
        Case {
            name: "non-string model",
            kind: "boolean",
            status: 200,
            body: r#"{"model":5,"answers":{"evaluation":{"type":"noul","noul":0.5}}}"#.into(),
            want_err: "invalid evaluator response JSON",
        },
        Case {
            name: "blocked prompt",
            kind: "boolean",
            status: 200,
            body: r#"{"answers":{},"prompt_feedback":{"block_reason":"safety"}}"#.into(),
            want_err: "blocked by provider filters (safety)",
        },
        Case {
            name: "unknown block reason",
            kind: "boolean",
            status: 200,
            body: r#"{"answers":{},"prompt_feedback":{"block_reason":"secret detail"}}"#.into(),
            want_err: "blocked by provider filters",
        },
        Case {
            name: "blocked status",
            kind: "boolean",
            status: 400,
            body: r#"{"error":{"code":"prohibited_content","message":"upstream secret"}}"#.into(),
            want_err: "blocked by provider filters (prohibited_content)",
        },
        Case {
            name: "other bad request",
            kind: "boolean",
            status: 400,
            body: r#"{"error":{"code":"invalid_argument","message":"upstream secret"}}"#.into(),
            want_err: "HTTP status 400",
        },
        Case {
            name: "numeric error code",
            kind: "boolean",
            status: 400,
            body: r#"{"error":{"code":400,"message":"upstream secret"}}"#.into(),
            want_err: "HTTP status 400",
        },
        Case {
            name: "server error",
            kind: "boolean",
            status: 500,
            body: "{}".into(),
            want_err: "HTTP status 500",
        },
        Case {
            name: "oversized",
            kind: "boolean",
            status: 200,
            body: " ".repeat(super::MAX_RESPONSE_BYTES + 1),
            want_err: "exceeds size limit",
        },
        Case {
            name: "negative usage",
            kind: "boolean",
            status: 200,
            body: r#"{"answers":{"evaluation":{"type":"noul","noul":0.5}},"usage":{"total_input_tokens":-1}}"#.into(),
            want_err: "invalid token usage",
        },
    ];
    for tt in cases {
        let srv = MockServer::start().await;
        Mock::given(method("POST"))
            .respond_with(ResponseTemplate::new(tt.status).set_body_string(tt.body.clone()))
            .mount(&srv)
            .await;
        let client = new_backend(
            &Context::background(),
            &google_config(tt.kind, &srv.uri().to_string()),
            Some(map_env(&[("GOOGLE_API_KEY", "k")])),
            vec![],
        )
        .await
        .expect("client constructs");
        let outcome = client
            .into_evaluator()
            .evaluate(&Context::background(), serde_json::json!("state"))
            .await;
        let err = outcome.expect_err(tt.name).to_string();
        assert!(err.contains(tt.want_err), "{}: {err}", tt.name);
        assert!(!err.contains("upstream secret"), "{}: {err}", tt.name);
        assert!(
            !err.contains("secret detail"),
            "{}: unknown block reasons must not echo",
            tt.name
        );
    }
}

/// Go `TestGoogleDoesNotFollowRedirects` (google_test.go:223).
#[tokio::test]
async fn google_does_not_follow_redirects() {
    let target = MockServer::start().await;
    Mock::given(any())
        .respond_with(ResponseTemplate::new(200))
        .mount(&target)
        .await;
    let srv = MockServer::start().await;
    Mock::given(method("POST"))
        .respond_with(
            ResponseTemplate::new(307).insert_header("location", target.uri().to_string()),
        )
        .mount(&srv)
        .await;
    let client = new_backend(
        &Context::background(),
        &google_config("boolean", &srv.uri().to_string()),
        Some(map_env(&[("GOOGLE_API_KEY", "k")])),
        vec![],
    )
    .await
    .expect("client constructs");
    let err = client
        .into_evaluator()
        .evaluate(&Context::background(), serde_json::json!("state"))
        .await
        .expect_err("redirect not followed")
        .to_string();
    assert!(err.contains("HTTP status 307"), "{err}");
    assert!(
        target.received_requests().await.unwrap().is_empty(),
        "redirect was followed"
    );
}

/// Go `TestGoogleEndpointAndPricing` (google_test.go:237).
#[tokio::test]
async fn google_endpoint_and_pricing() {
    struct Case {
        name: &'static str,
        base_url: &'static str,
        endpoint: &'static str,
        want: &'static str,
        priced: bool,
    }
    let official = "https://generativelanguage.googleapis.com/v1beta/decisions";
    assert_eq!(official, format!("{GOOGLE_BASE_URL}/v1beta/decisions"));
    let cases = vec![
        Case {
            name: "default",
            base_url: "",
            endpoint: "",
            want: official,
            priced: true,
        },
        Case {
            name: "base without version",
            base_url: "https://proxy.example/x/",
            endpoint: "",
            want: "https://proxy.example/x/v1beta/decisions",
            priced: false,
        },
        Case {
            name: "base with version",
            base_url: "https://proxy.example/v1beta",
            endpoint: "",
            want: "https://proxy.example/v1beta/decisions",
            priced: false,
        },
        Case {
            name: "official base",
            base_url: "https://generativelanguage.googleapis.com/",
            endpoint: "",
            want: official,
            priced: true,
        },
        Case {
            name: "official base with version",
            base_url: "https://generativelanguage.googleapis.com/v1beta",
            endpoint: "",
            want: official,
            priced: true,
        },
        Case {
            name: "exact endpoint",
            base_url: "",
            endpoint: "https://proxy.example/custom",
            want: "https://proxy.example/custom",
            priced: false,
        },
        Case {
            name: "exact official endpoint",
            base_url: "",
            endpoint: official,
            want: official,
            priced: true,
        },
    ];
    for tt in cases {
        let mut cfg = google_config("boolean", tt.endpoint);
        cfg.base_url = tt.base_url.into();
        let backend = new_backend(&Context::background(), &cfg, Some(no_env()), vec![])
            .await
            .expect(tt.name);
        let Backend::Google(p) = backend else {
            panic!("expected the google backend")
        };
        assert_eq!(p.typesafe.client.endpoint, tt.want, "{}", tt.name);
        assert_eq!(p.typesafe.client.official_pricing, tt.priced, "{}", tt.name);
        assert_eq!(p.typesafe.client.token_key, "GOOGLE_API_KEY", "{}", tt.name);
        let cost = p.typesafe.client.estimate_cost(
            "gemini-decision-1",
            Some(&Usage {
                input_tokens: 1_000_000,
                output_tokens: 0,
            }),
        );
        if tt.priced {
            let cost = cost.unwrap_or_else(|| panic!("{}: cost known", tt.name));
            assert!((cost - 0.1).abs() < 1e-9, "{}: {cost}", tt.name);
            assert!(
                p.typesafe
                    .client
                    .estimate_cost(
                        "other-model",
                        Some(&Usage {
                            input_tokens: 1,
                            output_tokens: 0
                        })
                    )
                    .is_none(),
                "{}",
                tt.name
            );
        } else {
            assert!(cost.is_none(), "{}: {cost:?}", tt.name);
        }
    }
}

/// Go `TestReportedGoogleUsage` (google_test.go:274).
#[tokio::test]
async fn reported_google_usage_direct() {
    struct Case {
        raw: &'static str,
        want: Option<Usage>,
        invalid: bool,
    }
    let cases = vec![
        Case {
            raw: r#"{"total_input_tokens":12}"#,
            want: Some(Usage {
                input_tokens: 12,
                output_tokens: 0,
            }),
            invalid: false,
        },
        Case {
            raw: r#"{"total_input_tokens":12,"total_output_tokens":0,"total_thought_tokens":0,"total_tokens":12}"#,
            want: Some(Usage {
                input_tokens: 12,
                output_tokens: 0,
            }),
            invalid: false,
        },
        Case {
            raw: r#"{"total_input_tokens":12,"total_output_tokens":2,"total_thought_tokens":3}"#,
            want: Some(Usage {
                input_tokens: 12,
                output_tokens: 5,
            }),
            invalid: false,
        },
        Case {
            raw: "{}",
            want: None,
            invalid: false,
        },
        Case {
            raw: "null",
            want: None,
            invalid: false,
        },
        Case {
            raw: r#"{"total_input_tokens":null}"#,
            want: None,
            invalid: false,
        },
        Case {
            raw: r#"{"total_input_tokens":-1}"#,
            want: None,
            invalid: true,
        },
        Case {
            raw: r#"{"total_input_tokens":1,"total_thought_tokens":-1}"#,
            want: None,
            invalid: true,
        },
        Case {
            raw: r#"{"total_input_tokens":9223372036854775807,"total_output_tokens":1}"#,
            want: None,
            invalid: true,
        },
        Case {
            raw: r#"{"total_input_tokens":1.5}"#,
            want: None,
            invalid: true,
        },
        Case {
            raw: r#"{"total_output_tokens":-1}"#,
            want: None,
            invalid: true,
        },
        Case {
            raw: r#"{"total_input_tokens":null,"total_thought_tokens":-1}"#,
            want: None,
            invalid: true,
        },
        Case {
            raw: r#"{"total_output_tokens":9223372036854775807,"total_thought_tokens":1}"#,
            want: None,
            invalid: true,
        },
        Case {
            raw: r#"{"total_output_tokens":2}"#,
            want: None,
            invalid: false,
        },
    ];
    for tt in cases {
        let value: Value = serde_json::from_str(tt.raw).expect("case is JSON");
        let outcome = reported_google_usage(Some(&value));
        if tt.invalid {
            assert!(outcome.is_err(), "{}", tt.raw);
        } else {
            let usage = outcome.expect(tt.raw);
            assert_eq!(usage, tt.want, "{}", tt.raw);
        }
    }
    // Go `reportedGoogleUsage(nil)`: an absent usage field is not an error.
    let outcome = reported_google_usage(None);
    assert!(outcome.is_ok(), "{outcome:?}");
    assert_eq!(outcome.unwrap(), None);
}
