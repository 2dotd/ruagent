//! Rerank rows of `service_tier_test.go` (`TestServiceTier`) and
//! `extra_body_test.go` (`TestExtraBodyRequests`, `TestInvalidExtraBody`),
//! plus Rust edge cases for the response handling.

use pretty_assertions::assert_eq;
use ruagent_core::provider::{Document, Provider, RerankingProvider};
use ruagent_core::Context;
use serde_json::{json, Value};
use wiremock::matchers::{method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

use super::super::client::tests::{client, last_body, mc};
use super::super::client::Client;
use crate::config::ModelConfig;

const SCORES_REPLY: &str =
    r#"{"choices":[{"message":{"role":"assistant","content":"{\"scores\":[0.9]}"}}]}"#;

async fn rerank_server(reply: &str) -> MockServer {
    let srv = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/v1/chat/completions"))
        .respond_with(
            ResponseTemplate::new(200)
                .insert_header("content-type", "application/json")
                .set_body_string(reply.to_owned()),
        )
        .mount(&srv)
        .await;
    srv
}

fn hello_doc() -> Vec<Document> {
    vec![Document {
        content: "hello".into(),
        ..Default::default()
    }]
}

async fn rerank(c: &Client, documents: &[Document]) -> ruagent_core::Result<Vec<f64>> {
    c.rerank(&Context::background(), "hello", documents, "")
        .await
}

/// Go `TestServiceTier/rerank`: unset, null, empty and non-string tiers are
/// dropped; every string tier is forwarded verbatim.
#[tokio::test]
async fn service_tier_rerank_rows() {
    let mut rows: Vec<(&str, Option<Value>, Option<&str>)> = vec![
        ("unset", None, None),
        ("null", Some(Value::Null), None),
        ("empty", Some(json!("")), None),
        ("number ignored", Some(json!(1)), None),
        ("boolean ignored", Some(json!(true)), None),
    ];
    for tier in [
        "auto",
        "default",
        "flex",
        "scale",
        "priority",
        "fast",
        "ultrafast",
        "future-tier",
    ] {
        rows.push((tier, Some(json!(tier)), Some(tier)));
    }
    for (name, opt, want) in rows {
        let srv = rerank_server(SCORES_REPLY).await;
        let mut cfg = mc("openai", "gpt-4.1", &srv.uri());
        if let Some(v) = opt {
            cfg.provider_opts.insert("service_tier".into(), v);
        }
        let c = client(cfg, vec![]).await;
        assert_eq!(rerank(&c, &hello_doc()).await.unwrap(), vec![0.9], "{name}");
        let body = last_body(&srv).await;
        assert_eq!(body["service_tier"].as_str(), want, "{name}");
    }
}

/// Go `TestExtraBodyRequests/rerank/*`: sampling opts and `extra_body` merge
/// into the rerank request, the wrapper keys are never sent, and requests do
/// not mutate the config.
#[tokio::test]
async fn extra_body_rerank_rows() {
    for extra in [
        json!({}),
        json!({"chat_template_kwargs": {"enable_thinking": false}}),
        json!({"reasoning_effort": "none"}),
        json!({"thinking": {"type": "disabled"}}),
        json!({"top_k": 10, "seed": 7, "temperature": 0, "max_tokens": 128}),
    ] {
        let srv = rerank_server(SCORES_REPLY).await;
        let mut cfg: ModelConfig = mc("openai", "qwen3", &srv.uri());
        cfg.max_tokens = Some(512);
        cfg.temperature = Some(0.7);
        for (k, v) in [
            ("api_type", json!("openai_chatcompletions")),
            ("transport", json!("sse")),
            ("top_k", json!(40.0)),
            ("min_p", json!(0.05)),
            ("seed", json!(42.0)),
            ("extra_body", extra.clone()),
        ] {
            cfg.provider_opts.insert(k.into(), v);
        }
        let original = cfg.clone();
        let c = client(cfg, vec![crate::provider::options::with_no_thinking()]).await;
        for _ in 0..2 {
            assert_eq!(
                rerank(&c, &hello_doc()).await.unwrap(),
                vec![0.9],
                "{extra}"
            );
            let body = last_body(&srv).await;
            for key in ["extra_body", "api_type", "transport"] {
                assert!(body.get(key).is_none(), "{extra}: {key} must not be sent");
            }
            assert_eq!(body["model"], json!("qwen3"), "{extra}");
            let mut want = json!({"top_k": 40, "min_p": 0.05, "seed": 42, "temperature": 0.7});
            for (k, v) in extra.as_object().unwrap() {
                want[k] = v.clone();
            }
            for (k, v) in want.as_object().unwrap() {
                assert_eq!(
                    body[k].as_f64().map(Value::from).unwrap_or(body[k].clone()),
                    v.as_f64().map(Value::from).unwrap_or(v.clone()),
                    "{extra}: {k}"
                );
            }
        }
        assert_eq!(
            c.cfg.model_config, original,
            "requests must not mutate the config"
        );
    }
}

/// Go `TestInvalidExtraBody` (rerank half): a non-object `extra_body` fails
/// before any request is sent.
#[tokio::test]
async fn invalid_extra_body_rerank() {
    let srv = rerank_server(SCORES_REPLY).await;
    let mut cfg = mc("openai", "qwen3", &srv.uri());
    cfg.provider_opts
        .insert("extra_body".into(), json!("not an object"));
    cfg.provider_opts
        .insert("api_type".into(), json!("openai_chatcompletions"));
    let c = client(cfg, vec![]).await;
    let err = rerank(&c, &hello_doc()).await.unwrap_err();
    assert!(
        err.to_string()
            .contains("provider_opts.extra_body must be an object"),
        "{err}"
    );
    assert!(srv.received_requests().await.unwrap().is_empty());
}

#[tokio::test]
async fn rerank_request_shape_and_dispatch() {
    let srv = rerank_server(SCORES_REPLY).await;
    let c = client(mc("openai", "gpt-4.1", &srv.uri()), vec![]).await;
    assert!(c.as_reranking().is_some(), "the client exposes reranking");
    let docs = [Document {
        content: "hello".into(),
        source_path: "a.md".into(),
        ..Default::default()
    }];
    c.as_reranking()
        .unwrap()
        .rerank(&Context::background(), "q", &docs, "prefer code")
        .await
        .unwrap();
    let body = last_body(&srv).await;
    assert_eq!(body["temperature"], json!(0.0), "deterministic by default");
    assert!(body.get("max_tokens").is_none() && body.get("stream").is_none());
    assert_eq!(
        body["response_format"]["json_schema"]["name"],
        json!("rerank_scores")
    );
    assert_eq!(body["messages"][0]["role"], json!("system"));
    let system = body["messages"][0]["content"].as_str().unwrap();
    assert!(system.contains("prefer code") && system.contains("exactly one numeric score"));
    assert_eq!(
        body["messages"][1]["content"],
        json!("Query:\nq\n\nDocuments:\n[0] (source: a.md):\nhello\n\n")
    );
}

#[tokio::test]
async fn rerank_edge_cases() {
    // No documents: no request at all.
    let srv = rerank_server(SCORES_REPLY).await;
    let c = client(mc("openai", "gpt-4.1", &srv.uri()), vec![]).await;
    assert!(rerank(&c, &[]).await.unwrap().is_empty());
    assert!(srv.received_requests().await.unwrap().is_empty());

    for (name, reply, want) in [
        (
            "array content parts",
            r#"{"choices":[{"message":{"content":[{"type":"text","text":"{\"scores\":"},{"type":"text","text":"[0.4]}"}]}}]}"#,
            Ok(vec![0.4]),
        ),
        (
            "prose around JSON",
            r#"{"choices":[{"message":{"content":"Scores: {\"scores\":[0.2]} done"}}]}"#,
            Ok(vec![0.2]),
        ),
        (
            "no choices",
            r#"{"choices":[]}"#,
            Err("openai rerank response contained no choices"),
        ),
        (
            "null content",
            r#"{"choices":[{"message":{"content":null}}]}"#,
            Err("openai message has no content"),
        ),
        (
            "wrong count",
            r#"{"choices":[{"message":{"content":"{\"scores\":[0.1,0.2]}"}}]}"#,
            Err("expected 1 scores, got 2"),
        ),
    ] {
        let srv = rerank_server(reply).await;
        let c = client(mc("openai", "gpt-4.1", &srv.uri()), vec![]).await;
        match (rerank(&c, &hello_doc()).await, want) {
            (Ok(got), Ok(want)) => assert_eq!(got, want, "{name}"),
            (Err(e), Err(want)) => assert!(e.to_string().contains(want), "{name}: {e}"),
            (got, want) => panic!("{name}: got {got:?}, want {want:?}"),
        }
    }

    // A non-2xx reply keeps its status type for retry/backoff gates.
    let srv = MockServer::start().await;
    Mock::given(method("POST"))
        .respond_with(ResponseTemplate::new(429).set_body_string("slow down"))
        .mount(&srv)
        .await;
    let c = client(mc("openai", "gpt-4.1", &srv.uri()), vec![]).await;
    match rerank(&c, &hello_doc()).await {
        Err(ruagent_core::Error::Status { status, .. }) => assert_eq!(status, 429),
        other => panic!("want a 429 status error, got {other:?}"),
    }
}
