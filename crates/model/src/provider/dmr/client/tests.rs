//! Ports of the dmr client-domain tests that cover construction and Chat
//! Completions request shaping (Go `client_test.go`). The remaining
//! discovery/availability constructor tests and the other client-level test
//! files land in the next slice; see docs/port/model.md.

use std::sync::Arc;

use super::*;
use crate::config::ModelConfigExt;

/// Port of `TestNewClientWithWrongType` (client_test.go): a config whose
/// provider is not "dmr" must be rejected at construction.
#[tokio::test]
async fn new_client_with_wrong_type() {
    let ctx = Context::background();
    let cfg = ModelConfig::new("openai", "gpt-4");
    let err = Client::new(&ctx, cfg, Arc::new(environment::OsEnvProvider), vec![])
        .await
        .unwrap_err();
    assert!(
        matches!(&err, Error::Provider(m) if m == "model type must be 'dmr'"),
        "unexpected error: {err:?}"
    );
}

/// Adaptation of `TestNewClientUsesModelsGateway` (client_test.go): Go builds
/// a gateway-scoped base URL and asserts the forwarded request contract
/// (X-Cagent-* headers, /engines/v1/ path). The RU openai/anthropic clients
/// reject gateway mode, so DMR does the same; the test asserts the rejection
/// instead. Gateway handling lands with the RU gateway work.
#[tokio::test]
async fn new_client_uses_models_gateway_rejected() {
    let ctx = Context::background();
    let cfg = ModelConfig::new("dmr", "ai/qwen3");
    let err = Client::new(
        &ctx,
        cfg,
        Arc::new(environment::OsEnvProvider),
        vec![options::with_gateway("http://127.0.0.1:9/engines?trace=1")],
    )
    .await
    .unwrap_err();
    assert!(
        matches!(&err, Error::Provider(m) if m == "models gateway is not supported yet for DMR clients"),
        "unexpected error: {err:?}"
    );
}

/// Adaptation of `TestNewClientGatewaySkipsLocalDiscovery`
/// (client_test.go): Go installs a docker CLI that predates Model Runner and
/// asserts the gateway config bypasses local discovery entirely. The RU port
/// rejects gateway mode before any discovery runs, so the rejection itself is
/// the assertion.
#[tokio::test]
async fn new_client_gateway_skips_local_discovery_rejected() {
    let ctx = Context::background();
    let cfg = ModelConfig::new("dmr", "ai/qwen3");
    let err = Client::new(
        &ctx,
        cfg,
        Arc::new(environment::OsEnvProvider),
        vec![options::with_gateway("http://host.docker.internal:12434/engines/")],
    )
    .await
    .unwrap_err();
    assert!(
        matches!(&err, Error::Provider(m) if m == "models gateway is not supported yet for DMR clients"),
        "unexpected error: {err:?}"
    );
}

/// Port of `TestNewClientWithExplicitBaseURL` (client_test.go): an explicit,
/// non-default BaseURL skips docker discovery and is used verbatim. The
/// configure call against the fictitious host fails and is swallowed, exactly
/// as in Go (debug-log only).
#[tokio::test]
async fn new_client_with_explicit_base_url() {
    let ctx = Context::background();
    let mut cfg = ModelConfig::new("dmr", "ai/qwen3");
    cfg.base_url = "https://custom.example.com:8080/api/v1".to_string();
    let client = Client::new(&ctx, cfg, Arc::new(environment::OsEnvProvider), vec![])
        .await
        .unwrap();
    assert_eq!(client.cfg.base_url, "https://custom.example.com:8080/api/v1");
}

/// Port of `TestNoThinkingSetsChatTemplateKwargsAndBumpsMaxTokens`
/// (client_test.go): drives the full streaming path against a wiremock
/// server and asserts the captured chat/completions body. Go's catch-all
/// handler returns `{"data":[]}` for non-chat paths; RU mocks the configure
/// endpoint explicitly (it must answer 202, as `configureModel` requires).
#[tokio::test]
async fn no_thinking_sets_chat_template_kwargs_and_bumps_max_tokens() {
    use futures::StreamExt;
    use wiremock::matchers::{method, path};
    use wiremock::{Mock, MockServer, ResponseTemplate};

    let server = MockServer::start().await;
    // Client::new configures the model before first use.
    Mock::given(method("POST"))
        .and(path("/engines/_configure"))
        .respond_with(ResponseTemplate::new(202))
        .mount(&server)
        .await;
    Mock::given(method("POST"))
        .and(path("/engines/v1/chat/completions"))
        .respond_with(
            ResponseTemplate::new(200)
                .insert_header("content-type", "text/event-stream")
                .set_body_string(
                    "data: {\"choices\":[{\"index\":0,\"delta\":{\"content\":\"hi\"}}]}\n\ndata: [DONE]\n\n",
                ),
        )
        .mount(&server)
        .await;

    let mut cfg = ModelConfig::new("dmr", "ai/qwen3");
    cfg.base_url = format!("{}/engines/v1/", server.uri());
    cfg.max_tokens = Some(20);
    let client = Client::new(
        &Context::background(),
        cfg,
        Arc::new(environment::OsEnvProvider),
        vec![options::with_no_thinking()],
    )
    .await
    .unwrap();

    let stream = client
        .create_chat_completion_stream(&Context::background(), &[Message::user("hi")], &[])
        .await
        .unwrap();
    // Drain like Go's Recv-until-EOF loop; chunk contents are not asserted
    // here (the stream adapter is covered by the oaistream/openai tests).
    let _chunks: Vec<_> = stream.collect().await;

    let reqs = server.received_requests().await.unwrap();
    let chat_req = reqs
        .iter()
        .find(|r| r.url.path().ends_with("/chat/completions"))
        .expect("chat/completions should have been called");
    let body: Value = serde_json::from_slice(&chat_req.body).unwrap();

    // max_tokens floor (20 -> 256).
    assert_eq!(body["max_tokens"], json!(NO_THINKING_MIN_OUTPUT_TOKENS));

    // chat_template_kwargs.enable_thinking=false on every engine.
    let ct = &body["chat_template_kwargs"];
    assert!(ct.is_object(), "chat_template_kwargs must be present");
    assert_eq!(ct["enable_thinking"], json!(false));
}
