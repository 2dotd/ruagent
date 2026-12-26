//! Ports of the dmr client-domain tests that cover construction and Chat
//! Completions request shaping (Go `client_test.go`). Discovery/availability
//! constructor tests (docker CLI shim + wiremock) land with the call/stream
//! slice; see docs/port/model.md.

use std::sync::Arc;

use super::*;
use crate::config::ModelConfigExt;

/// Builds a `Client` without going through [`Client::new`]: the construction
/// path requires a live DMR endpoint (or a docker CLI seam), while these tests
/// only exercise pure request shaping.
fn test_client(cfg: ModelConfig, opts: Vec<Opt>) -> Client {
    let model_options = options::apply(&opts);
    Client {
        cfg: Config::new(
            cfg,
            model_options,
            Arc::new(environment::OsEnvProvider),
            "http://127.0.0.1:1/engines/v1",
        ),
        http: HttpClient::new(),
        engine: String::new(),
        attachment_caps: modelinfo::caps_with(false, false, false, false),
    }
}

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
/// (client_test.go). Go drives the full streaming path and inspects the
/// captured chat/completions body; the RU port asserts the same two fields on
/// the built request body directly (the stream capture lands with the
/// call/stream slice).
#[test]
fn no_thinking_sets_chat_template_kwargs_and_bumps_max_tokens() {
    let mut cfg = ModelConfig::new("dmr", "ai/qwen3");
    cfg.max_tokens = Some(20);
    let client = test_client(cfg, vec![options::with_no_thinking()]);

    let body = client
        .build_chat_request(&[Message::user("hi")], &[])
        .unwrap();

    // max_tokens floor (20 -> 256).
    assert_eq!(body["max_tokens"], json!(NO_THINKING_MIN_OUTPUT_TOKENS));

    // chat_template_kwargs.enable_thinking=false on every engine.
    let ct = &body["chat_template_kwargs"];
    assert!(ct.is_object(), "chat_template_kwargs must be present");
    assert_eq!(ct["enable_thinking"], json!(false));
}
