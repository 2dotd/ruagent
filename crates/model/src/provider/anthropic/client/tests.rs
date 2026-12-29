//! Wire-level ports (wiremock) of `client_test.go`, `token_key_test.go`,
//! `auth_test.go`, `title_retry_test.go`, `task_budget_test.go`,
//! `speed_test.go`, `cache_diagnostics_test.go` (request side),
//! the `TestNewClient_*` thinking rows and the context-length retry
//! (`retry.go`).

use super::*;
use crate::config::environment::MapEnvProvider;
use crate::config::{AuthConfig, ModelConfigExt, StructuredOutput};
use crate::provider::anthropic::thinking::tests::opts;
use crate::provider::options::{with_gateway, with_generating_title, with_structured_output};
use futures::StreamExt;
use pretty_assertions::assert_eq;
use ruagent_core::chat::ProviderState;
use wiremock::matchers::{method, path};
use wiremock::{Mock, MockServer, Request, ResponseTemplate};

pub(crate) const TEXT_SSE: &str = "event: message_start\ndata: {\"type\":\"message_start\",\"message\":{\"id\":\"msg_1\",\"type\":\"message\",\"role\":\"assistant\",\"model\":\"claude-sonnet-4-6\",\"content\":[],\"usage\":{\"input_tokens\":5,\"output_tokens\":1}}}\n\n\
event: content_block_start\ndata: {\"type\":\"content_block_start\",\"index\":0,\"content_block\":{\"type\":\"text\",\"text\":\"\"}}\n\n\
event: ping\ndata: {\"type\":\"ping\"}\n\n\
event: content_block_delta\ndata: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"text_delta\",\"text\":\"Hello\"}}\n\n\
event: content_block_stop\ndata: {\"type\":\"content_block_stop\",\"index\":0}\n\n\
event: message_delta\ndata: {\"type\":\"message_delta\",\"delta\":{\"stop_reason\":\"end_turn\"},\"usage\":{\"output_tokens\":2}}\n\n\
event: message_stop\ndata: {\"type\":\"message_stop\"}\n\n";

fn sse(body: &str) -> ResponseTemplate {
    ResponseTemplate::new(200)
        .insert_header("content-type", "text/event-stream")
        .set_body_string(body.to_owned())
}

async fn server() -> MockServer {
    let srv = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/v1/messages"))
        .respond_with(sse(TEXT_SSE))
        .mount(&srv)
        .await;
    srv
}

fn env(pairs: &[(&str, &str)]) -> Arc<dyn environment::Provider> {
    Arc::new(MapEnvProvider::new(pairs.iter().map(|(k, v)| (*k, *v))))
}

fn mc(model: &str, base: &str) -> ModelConfig {
    let mut c = ModelConfig::new("anthropic", model);
    c.base_url = base.into();
    c
}

async fn client(cfg: ModelConfig, o: Vec<Opt>) -> Client {
    Client::new(
        &Context::background(),
        cfg,
        env(&[("ANTHROPIC_API_KEY", "test-key")]),
        o,
    )
    .await
    .unwrap()
}

async fn drain(
    c: &Client,
    messages: &[Message],
    tools: &[Tool],
) -> Vec<ruagent_core::chat::MessageStreamResponse> {
    c.create_chat_completion_stream(&Context::background(), messages, tools)
        .await
        .unwrap()
        .map(|r| r.unwrap())
        .collect()
        .await
}

async fn requests(srv: &MockServer) -> Vec<Request> {
    srv.received_requests().await.unwrap()
}

fn body(r: &Request) -> Value {
    serde_json::from_slice(&r.body).unwrap()
}

fn header(r: &Request, k: &str) -> String {
    r.headers
        .get(k)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("")
        .to_owned()
}

#[tokio::test]
async fn new_client_requires_anthropic_provider() {
    let err = Client::new(
        &Context::background(),
        ModelConfig::new("openai", "x"),
        env(&[]),
        vec![],
    )
    .await
    .unwrap_err();
    assert!(err.to_string().contains("model type must be 'anthropic'"));
}

#[tokio::test]
async fn test_new_client_token_key() {
    for (name, token_key, pairs, want_key, want_err) in [
        (
            "token_key wins over the native variable",
            "OPENCODE_API_KEY",
            vec![
                ("OPENCODE_API_KEY", "opencode-key"),
                ("ANTHROPIC_API_KEY", "anthropic-key"),
            ],
            "opencode-key",
            "",
        ),
        (
            "only its own variable",
            "OPENCODE_API_KEY",
            vec![("OPENCODE_API_KEY", "opencode-key")],
            "opencode-key",
            "",
        ),
        (
            "missing token_key variable names it",
            "OPENCODE_API_KEY",
            vec![("ANTHROPIC_API_KEY", "anthropic-key")],
            "",
            "OPENCODE_API_KEY environment variable is required",
        ),
        (
            "empty token_key variable does not fall back",
            "OPENCODE_API_KEY",
            vec![
                ("OPENCODE_API_KEY", ""),
                ("ANTHROPIC_API_KEY", "anthropic-key"),
            ],
            "",
            "OPENCODE_API_KEY environment variable is required",
        ),
        (
            "no token_key keeps ANTHROPIC_API_KEY",
            "",
            vec![("ANTHROPIC_API_KEY", "anthropic-key")],
            "anthropic-key",
            "",
        ),
        (
            "no token_key and no native variable",
            "",
            vec![],
            "",
            "ANTHROPIC_API_KEY environment variable is required",
        ),
    ] {
        let srv = server().await;
        let mut cfg = mc("claude-sonnet-4-6", &srv.uri());
        cfg.token_key = token_key.into();
        let got = Client::new(&Context::background(), cfg, env(&pairs), vec![]).await;
        if !want_err.is_empty() {
            assert_eq!(
                got.unwrap_err().to_string(),
                format!("provider: {want_err}"),
                "{name}"
            );
            continue;
        }
        drain(&got.unwrap(), &[Message::user("hello")], &[]).await;
        let seen: Vec<String> = requests(&srv)
            .await
            .iter()
            .map(|r| header(r, "x-api-key"))
            .collect();
        assert_eq!(seen, vec![want_key.to_owned()], "{name}");
    }
}

#[tokio::test]
async fn auth_config_rows() {
    let with_auth = |kind: &str, federation: bool| {
        let mut c = ModelConfig::new("anthropic", "claude-sonnet-4-6");
        let mut a: AuthConfig = serde_json::from_value(json!({"type": kind})).unwrap();
        if federation {
            a.federation = serde_json::from_value(json!({"federation_rule_id": "r", "organization_id": "o", "service_account_id": "s", "identity_token": {"env": "ID_TOKEN"}})).unwrap();
        }
        c.auth = Some(a);
        c
    };
    let err = |r: Result<Client>| r.unwrap_err().to_string();
    assert!(err(Client::new(
        &Context::background(),
        with_auth("magic", false),
        env(&[]),
        vec![]
    )
    .await)
    .contains(r#"unsupported auth.type "magic""#));
    assert!(err(Client::new(
        &Context::background(),
        with_auth("workload_identity_federation", false),
        env(&[]),
        vec![]
    )
    .await)
    .contains("workload_identity_federation block is required"));
    // Federation is pending: a typed error, never a silent API-key fallback.
    assert!(err(Client::new(
        &Context::background(),
        with_auth("workload_identity_federation", true),
        env(&[("ANTHROPIC_API_KEY", "k")]),
        vec![]
    )
    .await)
    .contains("not supported yet"));
    assert!(err(Client::new(
        &Context::background(),
        with_auth("workload_identity_federation", true),
        env(&[]),
        vec![with_gateway("https://gw")]
    )
    .await)
    .contains("mutually exclusive"));
}

#[tokio::test]
async fn construction_validation_rows() {
    let with_opts = |model: &str, o: Value| {
        let mut c = ModelConfig::new("anthropic", model);
        c.provider_opts = opts(o);
        c
    };
    for (cfg, want) in [
        (
            with_opts("claude-sonnet-5", json!({"thinking_display": "display"})),
            "does not support thinking_display",
        ),
        (
            with_opts("claude-sonnet-4-6", json!({"speed": "turbo"})),
            "speed must be fast or standard",
        ),
        (
            with_opts(
                "claude-sonnet-4-6",
                json!({"cache_preserving_updates": true}),
            ),
            r#"model "claude-sonnet-4-6" does not support cache_preserving_updates"#,
        ),
        (
            with_opts("claude-sonnet-4-6", json!({"thinking_prefix_mismatch": 1})),
            "thinking_prefix_mismatch",
        ),
    ] {
        let err = Client::new(
            &Context::background(),
            cfg,
            env(&[("ANTHROPIC_API_KEY", "k")]),
            vec![],
        )
        .await
        .unwrap_err();
        assert!(err.to_string().contains(want), "{err}");
    }
    // The gateway branch builds a client now (Go anthropic/client.go):
    // the proxied endpoint is the gateway root.
    let c = Client::new(
        &Context::background(),
        ModelConfig::new("anthropic", "claude-sonnet-4-6"),
        env(&[("ANTHROPIC_API_KEY", "k")]),
        vec![with_gateway("https://gw")],
    )
    .await
    .unwrap();
    assert_eq!(c.endpoint, "https://gw/");
}

#[tokio::test]
async fn streams_text_with_standard_headers() {
    let srv = server().await;
    let c = client(mc("claude-sonnet-4-6", &srv.uri()), vec![]).await;
    assert_eq!(c.id().to_string(), "anthropic/claude-sonnet-4-6");
    let chunks = drain(
        &c,
        &[Message::system(" be brief \n"), Message::user("hi")],
        &[],
    )
    .await;
    let text: String = chunks
        .iter()
        .map(|r| r.choices[0].delta.content.clone())
        .collect();
    assert_eq!(text, "Hello");
    let last = chunks.last().unwrap();
    assert_eq!(
        last.choices[0].finish_reason,
        Some(ruagent_core::chat::FinishReason::Stop)
    );
    let state = last.choices[0].delta.provider_state.as_ref().unwrap();
    assert_eq!(state.content, json!([{"type": "text", "text": "Hello"}]));
    let usage = chunks.iter().find_map(|r| r.usage.clone()).unwrap();
    assert_eq!((usage.input_tokens, usage.output_tokens), (5, 2));

    let reqs = requests(&srv).await;
    let r = &reqs[0];
    assert_eq!(r.url.query(), None, "standard path");
    assert_eq!(header(r, "x-api-key"), "test-key");
    assert_eq!(header(r, "anthropic-version"), ANTHROPIC_VERSION);
    assert_eq!(
        header(r, "anthropic-beta"),
        BETA_FINE_GRAINED_TOOL_STREAMING
    );
    assert_eq!(
        body(r),
        json!({
            "model": "claude-sonnet-4-6",
            "max_tokens": 8192,
            "system": [{"type": "text", "text": "be brief"}],
            "messages": [{"role": "user", "content": [{"type": "text", "text": "hi", "cache_control": {"type": "ephemeral"}}]}],
            // Go always sets params.Tools, so the empty slice marshals as `[]`.
            "tools": [],
            "stream": true
        })
    );
}

#[tokio::test]
async fn test_create_chat_completion_stream_error_on_empty_messages() {
    let srv = server().await;
    let c = client(mc("claude-sonnet-5-5", &srv.uri()), vec![]).await;
    for msgs in [vec![], vec![Message::system("You are helpful.")]] {
        let err = c
            .create_chat_completion_stream(&Context::background(), &msgs, &[])
            .await
            .err()
            .unwrap();
        assert!(
            err.to_string()
                .contains("no messages to send after conversion"),
            "{err}"
        );
    }
    assert!(
        requests(&srv).await.is_empty(),
        "request should not have been sent"
    );
}

#[tokio::test]
async fn claude5_rejects_prefill() {
    let srv = server().await;
    let c = client(mc("claude-sonnet-5-5", &srv.uri()), vec![]).await;
    let err = c
        .create_chat_completion_stream(
            &Context::background(),
            &[Message::user("q"), Message::assistant("{")],
            &[],
        )
        .await
        .err()
        .unwrap();
    assert!(err
        .to_string()
        .contains("does not accept a final assistant message (prefill)"));
}

#[tokio::test]
async fn sampling_and_top_k_follow_thinking() {
    let srv = server().await;
    let mut cfg = mc("claude-sonnet-4-5", &srv.uri());
    cfg.temperature = Some(0.3);
    cfg.top_p = Some(0.8);
    cfg.provider_opts = opts(json!({"top_k": 40}));
    drain(
        &client(cfg.clone(), vec![]).await,
        &[Message::user("hi")],
        &[],
    )
    .await;
    cfg.thinking_budget = Some(crate::config::ThinkingBudget::tokens(2048));
    drain(&client(cfg, vec![]).await, &[Message::user("hi")], &[]).await;
    let reqs = requests(&srv).await;
    let (plain, thinking) = (body(&reqs[0]), body(&reqs[1]));
    assert_eq!(
        (
            plain["temperature"].clone(),
            plain["top_p"].clone(),
            plain["top_k"].clone()
        ),
        (json!(0.3), json!(0.8), json!(40))
    );
    assert_eq!(
        thinking["thinking"],
        json!({"type": "enabled", "budget_tokens": 2048})
    );
    assert!(thinking.get("temperature").is_none() && thinking.get("top_k").is_none());
}

#[tokio::test]
async fn beta_path_headers_and_structured_output() {
    let srv = server().await;
    let so = StructuredOutput {
        name: "answer".into(),
        schema: serde_json::from_value(json!({"type": "object"})).unwrap(),
        ..Default::default()
    };
    let c = client(
        mc("claude-sonnet-4-6", &srv.uri()),
        vec![with_structured_output(Some(so))],
    )
    .await;
    assert!(c.uses_beta());
    drain(&c, &[Message::user("hi")], &[]).await;
    let r = &requests(&srv).await[0];
    assert_eq!(r.url.query(), Some("beta=true"));
    assert_eq!(
        header(r, "anthropic-beta"),
        format!("{BETA_INTERLEAVED_THINKING},{BETA_FINE_GRAINED_TOOL_STREAMING},{BETA_STRUCTURED_OUTPUTS}")
    );
    assert_eq!(
        body(r)["output_config"],
        json!({"format": {"type": "json_schema", "schema": {"type": "object"}}})
    );
}

#[tokio::test]
async fn explicit_interleaved_false_keeps_the_header_off() {
    let srv = server().await;
    let mut cfg = mc("claude-sonnet-4-6", &srv.uri());
    cfg.provider_opts = opts(json!({"interleaved_thinking": false, "speed": "fast"}));
    let c = client(cfg, vec![]).await;
    drain(&c, &[Message::user("hi")], &[]).await;
    let r = &requests(&srv).await[0];
    assert_eq!(
        header(r, "anthropic-beta"),
        format!("{BETA_FINE_GRAINED_TOOL_STREAMING},fast-mode-2026-02-01")
    );
    assert_eq!(body(r)["speed"], "fast");
}

#[tokio::test]
async fn test_task_budget_routes_to_beta_api_with_beta_header() {
    let srv = server().await;
    let mut cfg = mc("claude-opus-4-7", &srv.uri());
    cfg.task_budget = serde_json::from_value(json!({"total": 128000})).unwrap();
    cfg.thinking_budget = Some(crate::config::ThinkingBudget::effort("high"));
    drain(&client(cfg, vec![]).await, &[Message::user("hi")], &[]).await;
    let r = &requests(&srv).await[0];
    assert_eq!(r.url.query(), Some("beta=true"));
    assert!(header(r, "anthropic-beta").contains(BETA_TASK_BUDGETS));
    assert_eq!(
        body(r)["output_config"],
        json!({"effort": "high", "task_budget": {"type": "tokens", "total": 128000}})
    );

    // No or zero budget stays on the standard path.
    for tb in [None, Some(json!({}))] {
        let mut cfg = mc("claude-opus-4-7", &srv.uri());
        cfg.task_budget = tb.map(|v| serde_json::from_value(v).unwrap());
        assert!(!client(cfg, vec![]).await.uses_beta());
    }
}

#[tokio::test]
async fn test_cache_diagnostics_first_turn_null_then_previous_message_id() {
    let srv = server().await;
    let mut cfg = mc("claude-sonnet-4-6", &srv.uri());
    cfg.provider_opts = opts(json!({"cache_diagnostics": true}));
    let c = client(cfg, vec![]).await;
    drain(&c, &[Message::user("hi")], &[]).await;
    let mut prior = Message::assistant("a");
    prior.provider_state = Some(ProviderState {
        provider: "anthropic".into(),
        message_id: "msg_prev".into(),
        ..Default::default()
    });
    let mut foreign = Message::assistant("b");
    foreign.provider_state = Some(ProviderState {
        provider: "openai".into(),
        message_id: "resp_x".into(),
        ..Default::default()
    });
    drain(
        &c,
        &[
            Message::user("hi"),
            prior,
            Message::user("again"),
            foreign,
            Message::user("more"),
        ],
        &[],
    )
    .await;
    let reqs = requests(&srv).await;
    assert!(header(&reqs[0], "anthropic-beta").contains(BETA_CACHE_DIAGNOSIS));
    assert_eq!(
        body(&reqs[0])["diagnostics"],
        json!({"previous_message_id": null})
    );
    assert_eq!(
        body(&reqs[1])["diagnostics"],
        json!({"previous_message_id": "msg_prev"})
    );

    // Off by default.
    assert!(!client(mc("claude-sonnet-4-6", &srv.uri()), vec![])
        .await
        .uses_beta());
}

#[tokio::test]
async fn fallbacks_param_on_the_beta_path() {
    let mut cfg = ModelConfig::new("anthropic", "claude-opus-4-8");
    cfg.provider_opts = opts(json!({"fallbacks": ["claude-sonnet-4-6"]}));
    let c = Client::bare(cfg, Default::default());
    let req = c.build_request(&[Message::user("hi")], &[]).unwrap();
    assert!(req.beta);
    assert!(req
        .betas
        .contains(&"server-side-fallback-2026-07-01".to_owned()));
    assert_eq!(
        req.body["fallbacks"],
        json!([{"model": "claude-sonnet-4-6"}])
    );
}

#[tokio::test]
async fn test_generating_title_disables_retries_and_fallbacks() {
    let srv = MockServer::start().await;
    Mock::given(method("POST"))
        .respond_with(
            ResponseTemplate::new(500)
                .insert_header("content-type", "application/json")
                .set_body_string(
                    r#"{"type":"error","error":{"type":"api_error","message":"boom"}}"#,
                ),
        )
        .mount(&srv)
        .await;
    let mut cfg = mc("claude-sonnet-4-6", &srv.uri());
    cfg.provider_opts = opts(json!({"fallbacks": ["claude-haiku-4-5"]}));
    // Fallbacks need the Claude API host; the title clone check runs per request.
    let mut c = Client::bare(
        cfg,
        crate::provider::options::apply(&[with_generating_title()]),
    );
    c.endpoint = srv.uri();
    let err = c
        .create_chat_completion_stream(&Context::background(), &[Message::user("hi")], &[])
        .await
        .err()
        .unwrap();
    assert!(matches!(err, Error::Status { status: 500, .. }), "{err:?}");
    let reqs = requests(&srv).await;
    assert_eq!(reqs.len(), 1, "no retries");
    assert!(!header(&reqs[0], "anthropic-beta").contains("server-side-fallback"));
}

#[tokio::test]
async fn http_error_is_wrapped_with_request_id_and_retry_after() {
    let srv = MockServer::start().await;
    Mock::given(method("POST"))
        .respond_with(
            ResponseTemplate::new(400)
                .insert_header("request-id", "req_9")
                .set_body_string(r#"{"type":"error","error":{"type":"invalid_request_error","message":"bad tool"}}"#),
        )
        .mount(&srv)
        .await;
    let c = client(mc("claude-sonnet-4-6", &srv.uri()), vec![]).await;
    let err = c
        .create_chat_completion_stream(&Context::background(), &[Message::user("hi")], &[])
        .await
        .err()
        .unwrap();
    match err {
        Error::Status {
            status, message, ..
        } => {
            assert_eq!(status, 400);
            assert!(
                message.contains("invalid_request_error: bad tool"),
                "{message}"
            );
            assert!(message.contains("req_9"), "{message}");
        }
        other => panic!("unexpected {other:?}"),
    }
    assert_eq!(requests(&srv).await.len(), 1, "400 is not retried");
}

const TOO_LONG: &str = r#"{"type":"error","error":{"type":"invalid_request_error","message":"prompt is too long: 199000 tokens > 200000 maximum"}}"#;

#[tokio::test]
async fn context_length_error_retries_once_with_clamped_max_tokens() {
    let srv = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/v1/messages/count_tokens"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({"input_tokens": 195000})))
        .mount(&srv)
        .await;
    Mock::given(method("POST"))
        .and(path("/v1/messages"))
        .respond_with(ResponseTemplate::new(400).set_body_string(TOO_LONG))
        .up_to_n_times(1)
        .mount(&srv)
        .await;
    Mock::given(method("POST"))
        .and(path("/v1/messages"))
        .respond_with(sse(TEXT_SSE))
        .mount(&srv)
        .await;
    let c = client(mc("claude-sonnet-4-6", &srv.uri()), vec![]).await;
    let chunks = drain(&c, &[Message::system("s"), Message::user("hi")], &[]).await;
    assert!(!chunks.is_empty());
    let reqs = requests(&srv).await;
    assert_eq!(reqs.len(), 3);
    let count = body(&reqs[1]);
    assert_eq!(reqs[1].url.path(), "/v1/messages/count_tokens");
    assert_eq!(count["model"], "claude-sonnet-4-6");
    assert!(count.get("system").is_some() && count.get("max_tokens").is_none());
    assert_eq!(body(&reqs[2])["max_tokens"], 200_000 - 195_000 - 1024);
}

#[tokio::test]
async fn context_length_error_without_clamping_room_is_returned() {
    let srv = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/v1/messages/count_tokens"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({"input_tokens": 10})))
        .mount(&srv)
        .await;
    Mock::given(method("POST"))
        .and(path("/v1/messages"))
        .respond_with(ResponseTemplate::new(400).set_body_string(TOO_LONG))
        .mount(&srv)
        .await;
    let c = client(mc("claude-sonnet-4-6", &srv.uri()), vec![]).await;
    let err = c
        .create_chat_completion_stream(&Context::background(), &[Message::user("hi")], &[])
        .await
        .err()
        .unwrap();
    assert!(matches!(err, Error::Status { status: 400, .. }));
    assert_eq!(requests(&srv).await.len(), 2, "one attempt plus the count");
}

#[tokio::test]
async fn test_count_anthropic_tokens() {
    let srv = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/v1/messages/count_tokens"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({"input_tokens": 150})))
        .mount(&srv)
        .await;
    let c = client(mc("claude-3-5-sonnet-20241022", &srv.uri()), vec![]).await;
    let tool = Tool {
        name: "test_tool".into(),
        description: "A test tool".into(),
        ..Default::default()
    };
    let req = c
        .build_request(
            &[Message::system("You are helpful"), Message::user("Hello")],
            &[tool],
        )
        .unwrap();
    assert_eq!(
        c.count_tokens(&Context::background(), &req).await.unwrap(),
        150
    );
    let r = &requests(&srv).await[0];
    assert_eq!(header(r, "content-type"), "application/json");
    assert!(!header(r, "x-api-key").is_empty());
    let b = body(r);
    assert_eq!(b["model"], "claude-3-5-sonnet-20241022");
    assert_eq!(b["tools"].as_array().unwrap().len(), 1);

    for status in [401, 500] {
        let srv = MockServer::start().await;
        Mock::given(method("POST"))
            .respond_with(
                ResponseTemplate::new(status)
                    .set_body_string(r#"{"error": {"message": "invalid api key"}}"#),
            )
            .mount(&srv)
            .await;
        let mut c = Client::bare(
            ModelConfig::new("anthropic", "claude-3-5-sonnet-20241022"),
            crate::provider::options::apply(&[with_generating_title()]),
        );
        c.endpoint = srv.uri();
        let req = c.build_request(&[Message::user("x")], &[]).unwrap();
        assert!(
            c.count_tokens(&Context::background(), &req).await.is_err(),
            "{status}"
        );
    }
}

#[tokio::test]
async fn registry_builds_the_anthropic_client() {
    let mut cfg = ModelConfig::new("anthropic", "claude-sonnet-4-6");
    cfg.base_url = "http://127.0.0.1:1".into();
    let p = crate::provider::providers::new_default_registry()
        .new_provider(
            &Context::background(),
            &cfg,
            env(&[("ANTHROPIC_API_KEY", "k")]),
            vec![],
        )
        .await
        .unwrap();
    assert_eq!(p.id().to_string(), "anthropic/claude-sonnet-4-6");
    assert!(p.as_any().downcast_ref::<Client>().is_some());
}

#[test]
fn test_clamp_max_tokens() {
    assert_eq!(clamp_max_tokens(200_000, 100_000, 8192), 8192);
    assert_eq!(clamp_max_tokens(200_000, 195_000, 8192), 3976);
    assert_eq!(clamp_max_tokens(200_000, 199_500, 8192), 1);
}
