//! Rerank wire shape and score parsing (Go speed_test.go "rerank carries
//! speed and the beta once", plus the request shape `Rerank` builds).

use pretty_assertions::assert_eq;
use ruagent_core::provider::{Document, Provider};
use serde_json::json;

use super::*;
use crate::config::{ModelConfig, ModelConfigExt};
use crate::provider::anthropic::anthropictest::{text_reply, Server};
use crate::provider::anthropic::thinking::BETA_FAST_MODE;

fn doc(content: &str) -> Document {
    Document {
        content: content.into(),
        ..Default::default()
    }
}

#[tokio::test]
async fn test_rerank_carries_speed_and_structured_output() {
    let srv = Server::new([text_reply("msg_r", r#"{"scores":[0.5]}"#, 10)]).await;
    let mut cfg = ModelConfig::new("anthropic", "claude-opus-4-8");
    cfg.provider_opts.insert("speed".into(), json!("fast"));
    let client = Client::scripted(cfg, vec![], srv.url());

    let reranker = client.as_reranking().expect("anthropic reranks");
    let scores = reranker
        .rerank(&Context::background(), "query", &[doc("doc")], "")
        .await
        .unwrap();
    assert_eq!(scores, vec![0.5]);

    let req = &srv.requests()[0];
    assert_eq!(req.body["speed"], "fast");
    assert_eq!(req.betas.iter().filter(|b| *b == BETA_FAST_MODE).count(), 1);
    assert!(req.betas.contains(&BETA_STRUCTURED_OUTPUTS.to_owned()));
    assert!(
        req.body.get("temperature").is_none(),
        "Opus 4.8 rejects sampling"
    );
    assert_eq!(req.body["max_tokens"], 8192);
    assert_eq!(req.body["output_config"]["format"]["type"], "json_schema");
    let content = req.body["messages"][0]["content"].as_array().unwrap();
    assert_eq!(
        content.len(),
        2,
        "system and documents prompts as two text blocks"
    );
}

#[tokio::test]
async fn test_rerank_edges() {
    let srv = Server::new([text_reply("msg_r", r#"{"scores":[0.5]}"#, 10)]).await;
    let client = Client::scripted(
        ModelConfig::new("anthropic", "claude-sonnet-4-6"),
        vec![],
        srv.url(),
    );
    let ctx = Context::background();
    // No documents: no request.
    assert!(client.rerank(&ctx, "q", &[], "").await.unwrap().is_empty());
    assert!(srv.requests().is_empty());
    // A score count mismatch is an error.
    let err = client
        .rerank(&ctx, "q", &[doc("a"), doc("b")], "")
        .await
        .unwrap_err();
    assert!(err.to_string().contains("2"), "{err}");
    assert_eq!(
        srv.requests()[0].body["temperature"],
        0.0,
        "deterministic scoring by default"
    );
}
