//! Port of Go `typesafe_test.go`: the TypeSafe backend end to end against
//! wiremock — request shape, answer validation, transport and cancellation
//! behaviour. No real API calls.

use std::sync::Arc;

use ruagent_core::Context;
use ruagent_platform::evaluator::Usage;
use serde_json::{json, Value};
use wiremock::matchers::{method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

use super::json_eq;
use super::no_env;
use super::observe;
use super::record_collector;
use super::response_body;
use super::test_config;
use super::wait_until;
use super::{map_env, StallPhase, StalledServer};
use super::{new_backend, Backend, MAX_RESPONSE_BYTES};

/// Go `TestEvaluatePrimitives` (typesafe_test.go:28).
#[tokio::test]
async fn evaluate_primitives() {
    struct Case {
        name: &'static str,
        kind: &'static str,
        state: Value,
        answer: &'static str,
        question: Value,
        want_result: Value,
    }
    let question_noul = json!({"type": "noul", "instructions": "Assess the state."});
    let question_choice = json!({
        "type": "choice",
        "instructions": "Assess the state.",
        "criteria": {"safe": "Safe to proceed", "unsafe": "Do not proceed"},
    });
    let question_score = json!({
        "type": "score",
        "instructions": "Assess the state.",
        "criteria": ["Low", "Medium", "High"],
    });
    let usage = json!({"input_tokens": 12, "output_tokens": 3});
    let cases = vec![
        Case {
            name: "boolean zero",
            kind: "boolean",
            state: json!("plain text"),
            answer: r#"{"type":"noul","noul":0}"#,
            question: question_noul.clone(),
            want_result: json!({
                "type": "boolean", "model": "jev-resolved", "probability": 0, "usage": usage,
            }),
        },
        Case {
            name: "boolean one",
            kind: "boolean",
            state: json!(""),
            answer: r#"{"type":"noul","noul":1,"confidence":null}"#,
            question: question_noul.clone(),
            want_result: json!({
                "type": "boolean", "model": "jev-resolved", "probability": 1, "usage": usage,
            }),
        },
        Case {
            name: "choice",
            kind: "choice",
            state: json!({"tool": "shell", "args": ["echo", "hello"]}),
            answer: r#"{"type":"choice","choice":"safe","probabilities":{"safe":1,"unsafe":0},"confidence":1}"#,
            question: question_choice.clone(),
            want_result: json!({
                "type": "choice", "model": "jev-resolved", "choice": "safe",
                "probabilities": {"safe": 1, "unsafe": 0}, "confidence": 1, "usage": usage,
            }),
        },
        Case {
            name: "tied choice zero confidence",
            kind: "choice",
            state: json!({}),
            answer: r#"{"type":"choice","choice":"unsafe","probabilities":{"safe":0.5,"unsafe":0.5},"confidence":0}"#,
            question: question_choice.clone(),
            want_result: json!({
                "type": "choice", "model": "jev-resolved", "choice": "unsafe",
                "probabilities": {"safe": 0.5, "unsafe": 0.5}, "confidence": 0, "usage": usage,
            }),
        },
        Case {
            name: "score zero",
            kind: "score",
            state: json!(["first", {"message": "second"}]),
            answer: r#"{"type":"score","score":0,"probabilities":{"0":1,"1":0,"2":0},"confidence":0}"#,
            question: question_score.clone(),
            want_result: json!({
                "type": "score", "model": "jev-resolved", "score": 0,
                "probabilities": {"0": 1, "1": 0, "2": 0}, "confidence": 0, "usage": usage,
            }),
        },
        Case {
            name: "score rounded",
            kind: "score",
            state: json!([]),
            // The legend is answer noise: it must not reach the result.
            answer: r#"{"type":"score","score":1,"probabilities":{"0":0.3333,"1":0.3333,"2":0.3333},"legend":{"0":"Low","1":"Medium","2":"High"}}"#,
            question: question_score.clone(),
            want_result: json!({
                "type": "score", "model": "jev-resolved", "score": 1,
                "probabilities": {"0": 0.3333, "1": 0.3333, "2": 0.3333}, "usage": usage,
            }),
        },
        Case {
            name: "score maximum",
            kind: "score",
            state: json!(["raw JSON"]),
            answer: r#"{"type":"score","score":2,"probabilities":{"0":0,"1":0,"2":1}}"#,
            question: question_score,
            want_result: json!({
                "type": "score", "model": "jev-resolved", "score": 2,
                "probabilities": {"0": 0, "1": 0, "2": 1}, "usage": usage,
            }),
        },
    ];
    for tt in cases {
        let srv = MockServer::start().await;
        Mock::given(method("POST"))
            .respond_with(ResponseTemplate::new(200).set_body_string(response_body(tt.answer)))
            .mount(&srv)
            .await;
        let mut cfg = test_config(tt.kind);
        cfg.base_url = format!("{}/proxy/", srv.uri());
        let client = new_backend(
            &Context::background(),
            &cfg,
            Some(map_env(&[("TYPESAFE_API_KEY", "test-secret")])),
            vec![],
        )
        .await
        .expect("client constructs");
        let result = client
            .into_evaluator()
            .evaluate(&Context::background(), tt.state.clone())
            .await
            .expect(tt.name);

        let reqs = srv.received_requests().await.unwrap();
        assert_eq!(reqs.len(), 1, "{}", tt.name);
        let req = &reqs[0];
        assert_eq!(req.method, http::Method::POST, "{}", tt.name);
        assert_eq!(req.url.path(), "/proxy/v1/systemone", "{}", tt.name);
        assert_eq!(
            req.headers.get("authorization").unwrap().to_str().unwrap(),
            "Bearer test-secret",
            "{}",
            tt.name
        );
        assert_eq!(
            req.headers.get("content-type").unwrap().to_str().unwrap(),
            "application/json",
            "{}",
            tt.name
        );
        assert!(
            !req.headers.get("user-agent").unwrap().is_empty(),
            "{}",
            tt.name
        );
        let body: Value = serde_json::from_slice(&req.body).expect("request body is JSON");
        assert_eq!(body["model"], json!("jev-test"), "{}", tt.name);
        assert_eq!(
            body["questions"].as_object().unwrap().len(),
            1,
            "{}",
            tt.name
        );
        assert!(
            json_eq(&body["questions"]["evaluation"], &tt.question),
            "{}: question {}",
            tt.name,
            body["questions"]["evaluation"]
        );
        assert!(
            json_eq(&body["state"], &tt.state),
            "{}: state {}",
            tt.name,
            body["state"]
        );

        let got = serde_json::to_value(&result).expect("result serializes");
        assert!(json_eq(&got, &tt.want_result), "{}: {got}", tt.name);
    }
}

/// Go `TestEvaluateRejectsInvalidAnswers` (typesafe_test.go:123).
#[tokio::test]
async fn evaluate_rejects_invalid_answers() {
    let cases: Vec<(&str, &str, &str)> = vec![
        ("null answer", "boolean", r#"null"#),
        ("empty answer", "boolean", r#"{}"#),
        ("missing type", "boolean", r#"{"noul":0.5}"#),
        ("wrong type", "boolean", r#"{"type":"choice","noul":0.5}"#),
        ("missing noul", "boolean", r#"{"type":"noul"}"#),
        ("null noul", "boolean", r#"{"type":"noul","noul":null}"#),
        (
            "string noul",
            "boolean",
            r#"{"type":"noul","noul":"private-state"}"#,
        ),
        ("negative noul", "boolean", r#"{"type":"noul","noul":-0.1}"#),
        ("large noul", "boolean", r#"{"type":"noul","noul":1.1}"#),
        (
            "overflow noul",
            "boolean",
            r#"{"type":"noul","noul":1e400}"#,
        ),
        (
            "bad confidence",
            "boolean",
            r#"{"type":"noul","noul":0.5,"confidence":-0.1}"#,
        ),
        (
            "large confidence",
            "boolean",
            r#"{"type":"noul","noul":0.5,"confidence":1.1}"#,
        ),
        (
            "missing choice",
            "choice",
            r#"{"type":"choice","probabilities":{"safe":1,"unsafe":0}}"#,
        ),
        (
            "null choice",
            "choice",
            r#"{"type":"choice","choice":null,"probabilities":{"safe":1,"unsafe":0}}"#,
        ),
        (
            "unknown choice",
            "choice",
            r#"{"type":"choice","choice":"private-state","probabilities":{"safe":1,"unsafe":0}}"#,
        ),
        (
            "not highest choice",
            "choice",
            r#"{"type":"choice","choice":"unsafe","probabilities":{"safe":0.8,"unsafe":0.2}}"#,
        ),
        (
            "missing probabilities",
            "choice",
            r#"{"type":"choice","choice":"safe"}"#,
        ),
        (
            "null probabilities",
            "choice",
            r#"{"type":"choice","choice":"safe","probabilities":null}"#,
        ),
        (
            "missing key",
            "choice",
            r#"{"type":"choice","choice":"safe","probabilities":{"safe":1}}"#,
        ),
        (
            "extra key",
            "choice",
            r#"{"type":"choice","choice":"safe","probabilities":{"safe":1,"unsafe":0,"extra":0}}"#,
        ),
        (
            "replaced key",
            "choice",
            r#"{"type":"choice","choice":"safe","probabilities":{"safe":1,"extra":0}}"#,
        ),
        (
            "null probability",
            "choice",
            r#"{"type":"choice","choice":"safe","probabilities":{"safe":1,"unsafe":null}}"#,
        ),
        (
            "negative probability",
            "choice",
            r#"{"type":"choice","choice":"safe","probabilities":{"safe":1,"unsafe":-0.1}}"#,
        ),
        (
            "large probability",
            "choice",
            r#"{"type":"choice","choice":"safe","probabilities":{"safe":1.1,"unsafe":0}}"#,
        ),
        (
            "bad sum",
            "choice",
            r#"{"type":"choice","choice":"safe","probabilities":{"safe":0.5,"unsafe":0.1}}"#,
        ),
        (
            "missing score",
            "score",
            r#"{"type":"score","probabilities":{"0":1,"1":0,"2":0}}"#,
        ),
        (
            "null score",
            "score",
            r#"{"type":"score","score":null,"probabilities":{"0":1,"1":0,"2":0}}"#,
        ),
        (
            "negative score",
            "score",
            r#"{"type":"score","score":-1,"probabilities":{"0":1,"1":0,"2":0}}"#,
        ),
        (
            "large score",
            "score",
            r#"{"type":"score","score":3,"probabilities":{"0":0,"1":0,"2":1}}"#,
        ),
        (
            "string score",
            "score",
            r#"{"type":"score","score":"private-state","probabilities":{"0":1,"1":0,"2":0}}"#,
        ),
        (
            "score level names",
            "score",
            r#"{"type":"score","score":1,"probabilities":{"Low":0,"Medium":1,"High":0}}"#,
        ),
        (
            "score wrong indices",
            "score",
            r#"{"type":"score","score":1,"probabilities":{"1":1,"2":0,"3":0}}"#,
        ),
    ];
    for (name, kind, answer) in cases {
        let srv = MockServer::start().await;
        Mock::given(method("POST"))
            .respond_with(ResponseTemplate::new(200).set_body_string(response_body(answer)))
            .mount(&srv)
            .await;
        let mut cfg = test_config(kind);
        cfg.base_url = srv.uri().to_string();
        let client = new_backend(
            &Context::background(),
            &cfg,
            Some(map_env(&[("TYPESAFE_API_KEY", "private-token")])),
            vec![],
        )
        .await
        .expect("client constructs");
        let records = record_collector();
        let ctx = observe(&Context::background(), records.clone());
        let outcome = client
            .into_evaluator()
            .evaluate(&ctx, json!("private-state"))
            .await;
        let err = outcome.expect_err(name).to_string();
        let recs = records.lock().unwrap();
        assert_eq!(recs.len(), 1, "{name}");
        assert_eq!(recs[0].model, "jev-resolved", "{name}");
        assert_eq!(
            recs[0].usage,
            Some(Usage {
                input_tokens: 12,
                output_tokens: 3
            }),
            "{name}"
        );
        assert!(!err.contains("private-state"), "{name}: {err}");
        assert!(!err.contains("private-token"), "{name}: {err}");
    }
}

/// Go `TestEvaluateInvalidResponses` (typesafe_test.go:192).
#[tokio::test]
async fn evaluate_invalid_responses() {
    let cases: Vec<(&str, String)> = vec![
        ("invalid json", "private-state".into()),
        ("null response", "null".into()),
        ("empty object", "{}".into()),
        (
            "missing answer",
            r#"{"model":"jev","answers":{"other":{"type":"noul","noul":0}}}"#.into(),
        ),
        (
            "missing model",
            r#"{"answers":{"evaluation":{"type":"noul","noul":0}}}"#.into(),
        ),
        (
            "trailing json",
            response_body(r#"{"type":"noul","noul":0}"#) + "{}",
        ),
        (
            "negative usage",
            r#"{"model":"jev","answers":{"evaluation":{"type":"noul","noul":0}},"usage":{"input_tokens":-1}}"#.into(),
        ),
        (
            "oversized",
            " ".repeat(MAX_RESPONSE_BYTES) + &response_body(r#"{"type":"noul","noul":0}"#),
        ),
    ];
    for (name, body) in cases {
        let srv = MockServer::start().await;
        Mock::given(method("POST"))
            .respond_with(ResponseTemplate::new(200).set_body_string(body.clone()))
            .mount(&srv)
            .await;
        let mut cfg = test_config("boolean");
        cfg.base_url = srv.uri().to_string();
        let client = new_backend(
            &Context::background(),
            &cfg,
            Some(map_env(&[("TYPESAFE_API_KEY", "private-token")])),
            vec![],
        )
        .await
        .expect("client constructs");
        let records = record_collector();
        let ctx = observe(&Context::background(), records.clone());
        let outcome = client
            .into_evaluator()
            .evaluate(&ctx, json!("private-state"))
            .await;
        let err = outcome.expect_err(name).to_string();
        let recs = records.lock().unwrap();
        assert_eq!(recs.len(), 1, "{name}");
        assert_eq!(recs[0].usage, None, "{name}");
        assert_eq!(recs[0].cost, None, "{name}");
        assert!(!err.contains("private-state"), "{name}: {err}");
    }
}

/// Go `TestScoreAllowsBoundaryRounding` (typesafe_test.go:226).
#[tokio::test]
async fn score_allows_boundary_rounding() {
    for score in [-0.0001f64, 2.0001] {
        let srv = MockServer::start().await;
        let body = response_body(&format!(
            r#"{{"type":"score","score":{score},"probabilities":{{"0":0,"1":0,"2":1}}}}"#
        ));
        Mock::given(method("POST"))
            .respond_with(ResponseTemplate::new(200).set_body_string(body))
            .mount(&srv)
            .await;
        let mut cfg = test_config("score");
        cfg.base_url = srv.uri().to_string();
        let client = new_backend(
            &Context::background(),
            &cfg,
            Some(map_env(&[("TYPESAFE_API_KEY", "token")])),
            vec![],
        )
        .await
        .expect("client constructs");
        let result = client
            .into_evaluator()
            .evaluate(&Context::background(), json!("state"))
            .await
            .expect("boundary score accepted");
        let got = result.score.expect("score present");
        assert!((got - score).abs() < 1e-10, "{score}: {got}");
    }
}

/// Go `TestEvaluateTruncatedResponse` (typesafe_test.go:249).
///
/// Deviation: wiremock cannot announce a `Content-Length` the payload does
/// not match (hyper rejects it server-side), so the short write runs against
/// the raw loopback listener — same wire bytes Go's httptest server produces,
/// no real API calls.
#[tokio::test]
async fn evaluate_truncated_response() {
    let server = StalledServer::start(StallPhase::Truncated).await;
    let mut cfg = test_config("boolean");
    cfg.base_url = server.base_url.clone();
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
    let err = client
        .into_evaluator()
        .evaluate(&ctx, json!("state"))
        .await
        .expect_err("truncated response")
        .to_string();
    assert!(err.contains("failed to read evaluator response"), "{err}");
    assert!(!err.contains("private-state"), "{err}");
    let recs = records.lock().unwrap();
    assert_eq!(recs.len(), 1);
    assert_eq!(recs[0].usage, None);
    assert_eq!(recs[0].cost, None);
}

/// Go `TestEvaluateHTTPFailures` (typesafe_test.go:273).
#[tokio::test]
async fn evaluate_http_failures() {
    for status in [204u16, 401, 422, 429, 500] {
        let srv = MockServer::start().await;
        Mock::given(method("POST"))
            .respond_with(
                ResponseTemplate::new(status).set_body_string("private-state private-token"),
            )
            .mount(&srv)
            .await;
        let mut cfg = test_config("boolean");
        cfg.base_url = srv.uri().to_string();
        let client = new_backend(
            &Context::background(),
            &cfg,
            Some(map_env(&[("TYPESAFE_API_KEY", "private-token")])),
            vec![],
        )
        .await
        .expect("client constructs");
        let err = client
            .into_evaluator()
            .evaluate(&Context::background(), json!("private-state"))
            .await
            .expect_err("http failure")
            .to_string();
        assert!(err.contains(&status.to_string()), "{status}: {err}");
        assert!(!err.contains("private-state"), "{status}: {err}");
        assert!(!err.contains("private-token"), "{status}: {err}");
    }
}

/// Go `TestEvaluateDoesNotFollowRedirects` (typesafe_test.go:297).
#[tokio::test]
async fn evaluate_does_not_follow_redirects() {
    let target = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/private-state"))
        .respond_with(ResponseTemplate::new(200))
        .mount(&target)
        .await;
    for status in [302u16, 307, 308] {
        let srv = MockServer::start().await;
        Mock::given(method("POST"))
            .respond_with(
                ResponseTemplate::new(status)
                    .insert_header("location", format!("{}/private-state", target.uri())),
            )
            .mount(&srv)
            .await;
        let mut cfg = test_config("boolean");
        cfg.base_url = srv.uri().to_string();
        let client = new_backend(
            &Context::background(),
            &cfg,
            Some(map_env(&[("TYPESAFE_API_KEY", "private-token")])),
            vec![],
        )
        .await
        .expect("client constructs");
        let err = client
            .into_evaluator()
            .evaluate(&Context::background(), json!("private-state"))
            .await
            .expect_err("redirect not followed")
            .to_string();
        assert!(!err.contains("private-state"), "{status}: {err}");
        assert!(
            target.received_requests().await.unwrap().is_empty(),
            "{status}: redirect was followed"
        );
    }
}

/// Go `TestEvaluateCancellationAndTimeout` (typesafe_test.go:324).
///
/// Deviation: the "body" phase (headers flushed, body withheld) cannot be
/// expressed with wiremock, which always frames a complete response (same
/// limitation as crates/tools `skills/cache.rs` deviation 18), so those two
/// subcases run against a raw loopback listener — still no real API calls.
#[tokio::test]
async fn evaluate_cancellation_and_timeout() {
    for (phase, cancel_request) in [
        (StallPhase::Headers, true),
        (StallPhase::Headers, false),
        (StallPhase::Body, true),
        (StallPhase::Body, false),
    ] {
        let label = format!("{phase:?}/cancel={cancel_request}");
        let mut cfg = test_config("boolean");
        let env = map_env(&[("TYPESAFE_API_KEY", "private-token")]);
        if !cancel_request {
            cfg.timeout = ruagent_config::latest::Duration(
                ruagent_config::godur::GoDuration::from_nanos(100_000_000),
            );
        }
        let ctx = Context::background();
        let cancel = ctx.cancel.clone();
        let want = if cancel_request {
            "context canceled"
        } else {
            "context deadline exceeded"
        };
        if phase == StallPhase::Headers {
            // wiremock stalls the whole response.
            let srv = MockServer::start().await;
            Mock::given(method("POST"))
                .respond_with(
                    ResponseTemplate::new(200)
                        .set_body_string(response_body(r#"{"type":"noul","noul":0}"#))
                        .set_delay(std::time::Duration::from_secs(30)),
                )
                .mount(&srv)
                .await;
            cfg.base_url = srv.uri().to_string();
            let client = new_backend(&Context::background(), &cfg, Some(env), vec![])
                .await
                .expect("client constructs");
            let task = tokio::spawn(async move {
                client
                    .into_evaluator()
                    .evaluate(&ctx, json!("private-state"))
                    .await
            });
            if cancel_request {
                wait_until_request(&srv).await;
                cancel.cancel();
            }
            let err = task
                .await
                .expect("task joins")
                .expect_err(&label)
                .to_string();
            assert!(err.contains(want), "{label}: {err}");
        } else {
            let server = StalledServer::start(phase).await;
            cfg.base_url = server.base_url.clone();
            let client = new_backend(&Context::background(), &cfg, Some(env), vec![])
                .await
                .expect("client constructs");
            let task = tokio::spawn(async move {
                client
                    .into_evaluator()
                    .evaluate(&ctx, json!("private-state"))
                    .await
            });
            if cancel_request {
                wait_until(|| server.reached()).await;
                cancel.cancel();
            }
            let err = task
                .await
                .expect("task joins")
                .expect_err(&label)
                .to_string();
            assert!(err.contains(want), "{label}: {err}");
        }
    }
}

async fn wait_until_request(srv: &MockServer) {
    for _ in 0..500 {
        if !srv.received_requests().await.unwrap().is_empty() {
            return;
        }
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
    panic!("request did not reach test server");
}

/// Go `TestEvaluateConcurrentRequestCredentials` (typesafe_test.go:384).
#[tokio::test]
async fn evaluate_concurrent_request_credentials() {
    #[derive(Clone)]
    struct Credential(String);

    /// Go's envFunc asserts the key name and reads the credential from the
    /// request context.
    struct CtxCredential;

    #[async_trait::async_trait]
    impl ruagent_platform::environment::Provider for CtxCredential {
        async fn get(&self, ctx: &Context, name: &str) -> Option<String> {
            assert_eq!(name, "SESSION_TOKEN");
            ctx.value::<Credential>().map(|c| c.0.clone())
        }
    }

    let srv = MockServer::start().await;
    Mock::given(method("POST"))
        .respond_with(
            ResponseTemplate::new(200)
                .set_body_string(response_body(r#"{"type":"noul","noul":0}"#)),
        )
        .mount(&srv)
        .await;
    let mut cfg = test_config("boolean");
    cfg.base_url = srv.uri().to_string();
    cfg.token_key = "SESSION_TOKEN".into();
    let client = new_backend(
        &Context::background(),
        &cfg,
        Some(Arc::new(CtxCredential)),
        vec![],
    )
    .await
    .expect("client constructs");
    let evaluator = client.into_evaluator();
    let mut handles = Vec::new();
    for i in 0..12 {
        let ev = evaluator.clone();
        let credential = format!("session-{i}");
        handles.push(tokio::spawn(async move {
            let ctx = Context::background().with_value(Credential(credential.clone()));
            let result = ev
                .evaluate(&ctx, json!(credential))
                .await
                .expect("evaluation succeeds");
            assert!(!result.model.is_empty());
        }));
    }
    for handle in handles {
        handle.await.expect("task joins");
    }
    let reqs = srv.received_requests().await.unwrap();
    assert_eq!(reqs.len(), 12);
    for req in &reqs {
        let body: Value = serde_json::from_slice(&req.body).expect("request body is JSON");
        let credential = body["state"]
            .as_str()
            .expect("state is the credential")
            .to_string();
        assert_eq!(
            req.headers.get("authorization").unwrap().to_str().unwrap(),
            format!("Bearer {credential}"),
            "credential must ride its own request"
        );
    }
}

/// Go `TestNewSnapshotsCriteria` (typesafe_test.go:425).
#[tokio::test]
async fn new_snapshots_criteria() {
    for kind in ["choice", "score"] {
        let mut cfg = test_config(kind);
        let backend = new_backend(&Context::background(), &cfg, Some(no_env()), vec![])
            .await
            .expect("client constructs");
        let Backend::Typesafe(p) = &backend else {
            panic!("expected the typesafe backend")
        };
        let before = p.question.clone();
        if kind == "choice" {
            cfg.choices.insert("safe".into(), "changed".into());
            cfg.choices.remove("unsafe");
        } else {
            cfg.levels[0] = "changed".into();
        }
        assert_eq!(before, p.question, "{kind}");
    }
}

/// Go `TestEvaluateTransportErrorRedaction` (typesafe_test.go:447).
#[tokio::test]
async fn evaluate_transport_error_redaction() {
    let mut cfg = test_config("boolean");
    cfg.base_url = "http://127.0.0.1:1/private-state".into();
    let client = new_backend(
        &Context::background(),
        &cfg,
        Some(map_env(&[("TYPESAFE_API_KEY", "private-token\n")])),
        vec![],
    )
    .await
    .expect("client constructs");
    let err = client
        .into_evaluator()
        .evaluate(&Context::background(), json!("private-state"))
        .await
        .expect_err("unreachable port")
        .to_string();
    assert!(!err.contains("private-state"), "{err}");
    assert!(!err.contains("private-token"), "{err}");
}
