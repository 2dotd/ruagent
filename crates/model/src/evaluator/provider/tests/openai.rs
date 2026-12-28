//! Port of Go `openai_test.go`: the OpenAI Decisions backend against
//! wiremock — request/response shapes, answer validation, endpoint and
//! official pricing. No real API calls.

use ruagent_core::Context;
use ruagent_platform::evaluator::Usage;
use serde_json::{json, Value};
use wiremock::matchers::{method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

use super::json_eq;
use super::observe;
use super::record_collector;
use super::test_config;
use super::{map_env, new_backend, Backend, OPENAI_BASE_URL};

/// Go `openAIResponse` (openai_test.go:18).
pub(super) fn openai_response(answer: &str) -> String {
    format!(
        r#"{{"model":"gpt-6-luna","answers":[{answer}],"usage":{{"input_tokens":12,"output_tokens":0,"total_tokens":12}}}}"#
    )
}

/// Go `TestOpenAIPrimitives` (openai_test.go:22).
#[tokio::test]
async fn openai_primitives() {
    struct Case {
        kind: &'static str,
        question: Value,
        answer: &'static str,
        want: Value,
        state: Value,
    }
    let cases = vec![
        Case {
            kind: "boolean",
            question: json!({"type": "predicate", "name": "evaluation", "instructions": "Assess the state."}),
            answer: r#"{"type":"predicate","name":"evaluation","probability":0}"#,
            want: json!({
                "type": "boolean", "model": "gpt-6-luna", "probability": 0,
                "usage": {"input_tokens": 12, "output_tokens": 0},
            }),
            state: json!("text\nwith quotes \""),
        },
        Case {
            kind: "choice",
            question: json!({
                "type": "choice", "name": "evaluation", "instructions": "Assess the state.",
                "choices": [
                    {"value": "safe", "description": "Safe to proceed"},
                    {"value": "unsafe", "description": "Do not proceed"},
                ],
            }),
            answer: r#"{"type":"choice","name":"evaluation","choice":"safe","confidence":0,"probabilities":[{"value":"unsafe","probability":0},{"value":"safe","probability":1}]}"#,
            want: json!({
                "type": "choice", "model": "gpt-6-luna", "choice": "safe", "confidence": 0,
                "probabilities": {"safe": 1, "unsafe": 0},
                "usage": {"input_tokens": 12, "output_tokens": 0},
            }),
            state: json!({"tool_name": "shell", "tool_input": {"cmd": "ls"}}),
        },
        Case {
            kind: "score",
            question: json!({
                "type": "score", "name": "evaluation", "instructions": "Assess the state.",
                "levels": [
                    {"label": "0", "description": "Low"},
                    {"label": "1", "description": "Medium"},
                    {"label": "2", "description": "High"},
                ],
            }),
            answer: r#"{"type":"score","name":"evaluation","score":1.1,"confidence":0.8,"probabilities":[{"value":0,"probability":0.1},{"value":1,"probability":0.7},{"value":2,"probability":0.2}]}"#,
            want: json!({
                "type": "score", "model": "gpt-6-luna", "score": 1.1, "confidence": 0.8,
                "probabilities": {"0": 0.1, "1": 0.7, "2": 0.2},
                "usage": {"input_tokens": 12, "output_tokens": 0},
            }),
            state: json!(["one", {"message": "two"}]),
        },
    ];
    for tt in cases {
        let srv = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/v1/decisions"))
            .respond_with(ResponseTemplate::new(200).set_body_string(openai_response(tt.answer)))
            .mount(&srv)
            .await;
        let mut cfg = test_config(tt.kind);
        cfg.provider = "openai".into();
        cfg.model = "gpt-6-luna".into();
        cfg.base_url = format!("{}/v1/", srv.uri());
        let client = new_backend(
            &Context::background(),
            &cfg,
            Some(map_env(&[("OPENAI_API_KEY", "secret")])),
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
        assert_eq!(req.method, http::Method::POST, "{}", tt.kind);
        assert_eq!(req.url.path(), "/v1/decisions", "{}", tt.kind);
        assert_eq!(
            req.headers.get("authorization").unwrap().to_str().unwrap(),
            "Bearer secret",
            "{}",
            tt.kind
        );
        let body: Value = serde_json::from_slice(&req.body).expect("request body is JSON");
        assert_eq!(body["model"], json!("gpt-6-luna"), "{}", tt.kind);
        let input = body["input"].as_str().expect("input is the state text");
        if let Some(text) = tt.state.as_str() {
            // String states pass through verbatim.
            assert_eq!(input, text, "{}", tt.kind);
        } else {
            // Non-string states ride as JSON text.
            let encoded: Value = serde_json::from_str(input).expect("input is JSON text");
            assert!(json_eq(&encoded, &tt.state), "{}: {input}", tt.kind);
        }
        let questions = body["questions"].as_array().expect("questions is an array");
        assert_eq!(questions.len(), 1, "{}", tt.kind);
        assert!(
            json_eq(&questions[0], &tt.question),
            "{}: question {}",
            tt.kind,
            questions[0]
        );

        let got = serde_json::to_value(&result).expect("result serializes");
        assert!(json_eq(&got, &tt.want), "{}: {got}", tt.kind);
    }
}

/// Go `TestOpenAIRejectsInvalidAnswers` (openai_test.go:85).
#[tokio::test]
async fn openai_rejects_invalid_answers() {
    let cases: Vec<(&str, &str)> = vec![
        ("boolean", r#"null"#),
        ("boolean", r#"{"type":"refusal","name":"evaluation"}"#),
        (
            "boolean",
            r#"{"type":"predicate","name":"other","probability":1}"#,
        ),
        (
            "boolean",
            r#"{"type":"predicate","name":"evaluation","probability":null}"#,
        ),
        (
            "boolean",
            r#"{"type":"predicate","name":"evaluation","probability":1.1}"#,
        ),
        (
            "boolean",
            r#"{"type":"noul","name":"evaluation","probability":1}"#,
        ),
        (
            "boolean",
            r#"{"type":"predicate","name":"evaluation","probability":1,"confidence":-1}"#,
        ),
        (
            "boolean",
            r#"{"type":"predicate","name":"evaluation","probability":1},{"type":"predicate","name":"evaluation","probability":0}"#,
        ),
        (
            "choice",
            r#"{"type":"choice","name":"evaluation","choice":true,"probabilities":[]}"#,
        ),
        (
            "choice",
            r#"{"type":"choice","name":"evaluation","choice":"safe","probabilities":[{"value":"safe","probability":1},{"value":"unsafe","probability":0},{"value":"safe","probability":0}]}"#,
        ),
        (
            "choice",
            r#"{"type":"choice","name":"evaluation","choice":"unsafe","probabilities":[{"value":"safe","probability":1},{"value":"unsafe","probability":0}]}"#,
        ),
        (
            "choice",
            r#"{"type":"choice","name":"evaluation","choice":"safe","probabilities":[{"value":"safe","probability":0.1},{"value":"unsafe","probability":0.1}]}"#,
        ),
        (
            "choice",
            r#"{"type":"choice","name":"evaluation","choice":"safe","probabilities":[{"value":null,"probability":1},{"value":"unsafe","probability":0}]}"#,
        ),
        (
            "score",
            r#"{"type":"score","name":"evaluation","score":0,"probabilities":[{"value":"0","probability":1}]}"#,
        ),
        (
            "score",
            r#"{"type":"score","name":"evaluation","score":0,"probabilities":[{"value":null,"probability":1}]}"#,
        ),
        (
            "score",
            r#"{"type":"score","name":"evaluation","score":0,"probabilities":[{"value":0.5,"probability":1}]}"#,
        ),
        (
            "score",
            r#"{"type":"score","name":"evaluation","score":3,"probabilities":[{"value":0,"probability":1},{"value":1,"probability":0},{"value":2,"probability":0}]}"#,
        ),
    ];
    for (kind, answer) in cases {
        let label = format!("{kind}{answer}");
        let srv = MockServer::start().await;
        Mock::given(method("POST"))
            .respond_with(ResponseTemplate::new(200).set_body_string(openai_response(answer)))
            .mount(&srv)
            .await;
        let mut cfg = test_config(kind);
        cfg.provider = "openai".into();
        cfg.base_url = srv.uri().to_string();
        let client = new_backend(
            &Context::background(),
            &cfg,
            Some(map_env(&[("OPENAI_API_KEY", "private-token")])),
            vec![],
        )
        .await
        .expect("client constructs");
        let records = record_collector();
        let ctx = observe(&Context::background(), records.clone());
        let outcome = client
            .into_evaluator()
            .evaluate(&ctx, serde_json::json!("private-state"))
            .await;
        let err = outcome.expect_err(&label).to_string();
        assert!(!err.contains("private-state"), "{label}: {err}");
        assert!(!err.contains("private-token"), "{label}: {err}");
        let recs = records.lock().unwrap();
        assert_eq!(recs.len(), 1, "{label}");
        assert_eq!(
            recs[0].usage,
            Some(Usage {
                input_tokens: 12,
                output_tokens: 0
            }),
            "{label}"
        );
    }
}

/// Go `TestOpenAIEndpointAndPricing` (openai_test.go:130).
#[tokio::test]
async fn openai_endpoint_and_pricing() {
    struct Case {
        endpoint: &'static str,
        want: &'static str,
        official: bool,
    }
    let official = "https://api.openai.com/v1/decisions";
    assert_eq!(official, format!("{OPENAI_BASE_URL}/decisions"));
    let cases = vec![
        Case {
            endpoint: "",
            want: official,
            official: true,
        },
        Case {
            endpoint: official,
            want: official,
            official: true,
        },
        Case {
            endpoint: "https://custom.example/v1/decisions",
            want: "https://custom.example/v1/decisions",
            official: false,
        },
    ];
    for tt in cases {
        let mut cfg = test_config("boolean");
        cfg.provider = "openai".into();
        cfg.model = "gpt-6-luna".into();
        cfg.endpoint = tt.endpoint.into();
        let backend = new_backend(&Context::background(), &cfg, Some(super::no_env()), vec![])
            .await
            .expect(tt.want);
        let Backend::OpenAI(p) = backend else {
            panic!("expected the openai backend")
        };
        assert_eq!(p.client.endpoint, tt.want, "{}", tt.want);
        if tt.endpoint.is_empty() {
            assert_eq!(p.client.token_key, "OPENAI_API_KEY", "{}", tt.want);
        }
        let cost = p.client.estimate_cost(
            "gpt-6-luna",
            Some(&Usage {
                input_tokens: 1_000_000,
                output_tokens: 0,
            }),
        );
        if tt.official {
            let cost = cost.unwrap_or_else(|| panic!("{}: cost known", tt.want));
            assert!((cost - 0.1).abs() < 1e-9, "{}: {cost}", tt.want);
        } else {
            assert!(cost.is_none(), "{}: {cost:?}", tt.want);
        }
        assert!(
            p.client
                .estimate_cost(
                    "future",
                    Some(&Usage {
                        input_tokens: 1,
                        output_tokens: 0
                    })
                )
                .is_none(),
            "{}",
            tt.want
        );
    }
}
