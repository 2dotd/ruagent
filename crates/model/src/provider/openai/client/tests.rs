//! Ports of the Chat Completions client tests (`client_auth_test.go`,
//! `keyless_alias_test.go`, `api_type_test.go`, `max_tokens_test.go`,
//! `tool_choice_test.go`, `sampling_opts_test.go`, `extra_body_test.go`,
//! `service_tier_test.go` chat rows, `system_message_merge_test.go`,
//! `headers_test.go` wire rows, `context_window_test.go`,
//! `canonical_provider_test.go`, `copilot_endpoint_test.go`) against a
//! wiremock server.

use super::*;
use crate::config::environment::MapEnvProvider;
use crate::config::{ModelConfigExt, StructuredOutput};
use futures::StreamExt;
use pretty_assertions::assert_eq;
use std::sync::atomic::{AtomicUsize, Ordering};
use wiremock::matchers::{method, path};
use wiremock::{Mock, MockServer, Request, ResponseTemplate};

pub(crate) const CHAT_SSE: &str = "data: {\"id\":\"c1\",\"object\":\"chat.completion.chunk\",\"created\":1,\"model\":\"m\",\"choices\":[{\"index\":0,\"delta\":{\"role\":\"assistant\",\"content\":\"Hello\"},\"finish_reason\":null}]}\n\n\
data: {\"id\":\"c1\",\"object\":\"chat.completion.chunk\",\"created\":1,\"model\":\"m\",\"choices\":[{\"index\":0,\"delta\":{},\"finish_reason\":\"stop\"}]}\n\n\
data: {\"id\":\"c1\",\"object\":\"chat.completion.chunk\",\"created\":1,\"model\":\"m\",\"choices\":[],\"usage\":{\"prompt_tokens\":3,\"completion_tokens\":1,\"total_tokens\":4}}\n\ndata: [DONE]\n\n";

pub(crate) const RESPONSES_SSE: &str = "data: {\"type\":\"response.output_text.delta\",\"item_id\":\"m1\",\"output_index\":0,\"content_index\":0,\"delta\":\"Hi\"}\n\n\
data: {\"type\":\"response.completed\",\"response\":{\"id\":\"r1\",\"output\":[],\"usage\":{\"input_tokens\":3,\"output_tokens\":1,\"total_tokens\":4}}}\n\n";

pub(crate) fn sse(body: &str) -> ResponseTemplate {
    ResponseTemplate::new(200)
        .insert_header("content-type", "text/event-stream")
        .set_body_string(body.to_owned())
}

pub(crate) async fn server() -> MockServer {
    let srv = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/v1/chat/completions"))
        .respond_with(sse(CHAT_SSE))
        .mount(&srv)
        .await;
    Mock::given(method("POST"))
        .and(path("/v1/responses"))
        .respond_with(sse(RESPONSES_SSE))
        .mount(&srv)
        .await;
    srv
}

pub(crate) fn mc(provider: &str, model: &str, base: &str) -> ModelConfig {
    let mut c = ModelConfig::new(provider, model);
    c.base_url = format!("{base}/v1");
    c
}

pub(crate) fn env(pairs: &[(&str, &str)]) -> Arc<dyn environment::Provider> {
    Arc::new(MapEnvProvider::new(pairs.iter().map(|(k, v)| (*k, *v))))
}

pub(crate) async fn client(cfg: ModelConfig, opts: Vec<Opt>) -> Client {
    Client::new(
        &Context::background(),
        cfg,
        env(&[("OPENAI_API_KEY", "sk-test")]),
        opts,
    )
    .await
    .unwrap()
}

/// Builds a client, then replaces only its model config. This mirrors Go
/// tests that construct a `Client` struct directly, including providers whose
/// production constructor is not available yet.
pub(crate) async fn unchecked_client(cfg: ModelConfig) -> Client {
    let mut client = client(ModelConfig::new("openai", "gpt-5.4"), vec![]).await;
    client.cfg.model_config = cfg;
    client
}

pub(crate) async fn drain(
    c: &Client,
    messages: &[Message],
    tools: &[Tool],
) -> Vec<MessageStreamResponseLite> {
    let stream = c
        .create_chat_completion_stream(&Context::background(), messages, tools)
        .await
        .unwrap();
    stream
        .map(|r| {
            let r = r.unwrap();
            MessageStreamResponseLite {
                content: r.choices.iter().map(|c| c.delta.content.clone()).collect(),
                finish: r
                    .choices
                    .iter()
                    .find_map(|c| c.finish_reason.as_ref().map(|f| f.as_str().to_owned())),
            }
        })
        .collect()
        .await
}

#[derive(Debug)]
pub(crate) struct MessageStreamResponseLite {
    pub content: String,
    pub finish: Option<String>,
}

pub(crate) async fn last_body(srv: &MockServer) -> Value {
    let reqs = srv.received_requests().await.unwrap();
    serde_json::from_slice(&reqs.last().unwrap().body).unwrap()
}

pub(crate) async fn last_request(srv: &MockServer) -> Request {
    srv.received_requests().await.unwrap().pop().unwrap()
}

fn hello() -> Vec<Message> {
    vec![Message::user("hello")]
}

fn tool(name: &str) -> Tool {
    Tool {
        name: name.into(),
        description: format!("{name} tool"),
        parameters: json!({"type": "object", "properties": {"path": {"type": "string"}}, "required": ["path"]}),
        ..Default::default()
    }
}

#[tokio::test]
async fn streams_content_and_finish() {
    let srv = server().await;
    let c = client(mc("openai", "gpt-4o", &srv.uri()), vec![]).await;
    let chunks = drain(&c, &hello(), &[]).await;
    let text: String = chunks.iter().map(|c| c.content.as_str()).collect();
    assert_eq!(text, "Hello");
    assert!(chunks.iter().any(|c| c.finish.as_deref() == Some("stop")));
    let body = last_body(&srv).await;
    assert_eq!(body["model"], "gpt-4o");
    assert_eq!(body["stream"], true);
    assert_eq!(body["stream_options"], json!({"include_usage": true}));
    assert_eq!(
        body["messages"],
        json!([{"role": "user", "content": "hello"}])
    );
}

// --- client_auth_test.go ---

#[tokio::test]
async fn new_client_refreshes_configured_token_source() {
    let srv = server().await;
    let calls = Arc::new(AtomicUsize::new(0));
    let counter = calls.clone();
    let source: TokenSource = Arc::new(move |_ctx: &Context| {
        let n = counter.fetch_add(1, Ordering::SeqCst) + 1;
        Box::pin(async move { Ok::<_, String>(format!("token-{n}")) })
    });
    let c = Client::new(
        &Context::background(),
        mc("openai", "gpt-4o", &srv.uri()),
        env(&[]),
        vec![options::with_token_source(source)],
    )
    .await
    .unwrap();
    for _ in 0..2 {
        drain(&c, &hello(), &[]).await;
    }
    let auth: Vec<String> = srv
        .received_requests()
        .await
        .unwrap()
        .iter()
        .map(|r| {
            r.headers
                .get("authorization")
                .unwrap()
                .to_str()
                .unwrap()
                .to_owned()
        })
        .collect();
    assert_eq!(auth, ["Bearer token-2", "Bearer token-3"]);
}

#[tokio::test]
async fn token_source_error_fails_construction() {
    let source: TokenSource =
        Arc::new(|_ctx: &Context| Box::pin(async { Err::<String, _>("boom".to_string()) }));
    let err = Client::new(
        &Context::background(),
        mc("openai", "gpt-4o", "http://127.0.0.1:1"),
        env(&[]),
        vec![options::with_token_source(source)],
    )
    .await
    .unwrap_err();
    assert_eq!(err.to_string(), "provider: resolving access token: boom");
}

#[tokio::test]
async fn new_client_no_token_key_uses_env_provider() {
    let srv = server().await;
    let c = Client::new(
        &Context::background(),
        mc("openai", "gpt-4o", &srv.uri()),
        env(&[("OPENAI_API_KEY", "resolved-secret")]),
        vec![],
    )
    .await
    .unwrap();
    drain(&c, &hello(), &[]).await;
    let req = last_request(&srv).await;
    assert_eq!(
        req.headers.get("authorization").unwrap(),
        "Bearer resolved-secret"
    );
}

#[tokio::test]
async fn new_client_github_copilot_falls_back_to_gh_token() {
    let srv = server().await;
    let mut cfg = mc("github-copilot", "gpt-4o", &srv.uri());
    cfg.token_key = "GITHUB_TOKEN".into();
    let c = Client::new(
        &Context::background(),
        cfg,
        env(&[("GH_TOKEN", "gh-token")]),
        vec![],
    )
    .await
    .unwrap();
    drain(&c, &hello(), &[]).await;
    let req = last_request(&srv).await;
    assert_eq!(req.headers.get("authorization").unwrap(), "Bearer gh-token");
    assert_eq!(
        req.headers.get("copilot-integration-id").unwrap(),
        "copilot-developer-cli"
    );
}

#[tokio::test]
async fn missing_token_key_errors_with_alternatives() {
    let mut cfg = mc("github-copilot", "gpt-4o", "http://x");
    cfg.token_key = "GITHUB_TOKEN".into();
    let err = Client::new(&Context::background(), cfg, env(&[]), vec![])
        .await
        .unwrap_err();
    assert!(
        err.to_string()
            .contains("GITHUB_TOKEN or GH_TOKEN environment variable is required"),
        "{err}"
    );
}

#[tokio::test]
async fn keyless_alias_omits_openai_key() {
    let srv = server().await;
    let c = client(mc("ollama", "llama3.2", &srv.uri()), vec![]).await;
    drain(&c, &hello(), &[]).await;
    assert!(last_request(&srv)
        .await
        .headers
        .get("authorization")
        .is_none());
}

/// Go `keyless_alias_test.go` `TestBuildWSHeaderFn_KeylessAliasOmitsOpenAIKey`.
#[tokio::test]
async fn build_ws_header_fn_keyless_alias_omits_openai_key() {
    let c = client(ModelConfig::new("ollama", "llama3.2"), vec![]).await;
    let headers =
        ws_header_fn(&c.cfg.model_config, c.api_key.clone(), None)(&Context::background())
            .await
            .unwrap();
    assert!(!headers
        .iter()
        .any(|(name, _)| name.eq_ignore_ascii_case("authorization")));
}

#[tokio::test]
async fn custom_provider_without_token_key_sends_no_auth() {
    let srv = server().await;
    let mut cfg = mc("my_vllm", "qwen", &srv.uri());
    cfg.provider_opts
        .insert("api_type".into(), json!("openai_chatcompletions"));
    let c = client(cfg, vec![]).await;
    drain(&c, &hello(), &[]).await;
    assert!(last_request(&srv)
        .await
        .headers
        .get("authorization")
        .is_none());
}

#[tokio::test]
async fn gateway_and_chatgpt_build_clients() {
    // The gateway branch builds a client (Go openai/client.go gateway
    // branch); the proxied base URL carries the "/v1/" suffix. Go keeps
    // `Config.BaseURL` at the resolved endpoint (`resolvedBaseURL` stays the
    // default in gateway mode); only the request target is the gateway URL.
    let c = Client::new(
        &Context::background(),
        mc("openai", "gpt-4o", "http://x"),
        env(&[]),
        vec![options::with_gateway("https://gw.example")],
    )
    .await
    .unwrap();
    assert_eq!(c.cfg.base_url, "https://api.openai.com/v1");
    assert_eq!(
        c.gateway_base_url.as_deref(),
        Some("https://gw.example/v1/"),
        "requests target the gateway"
    );
    let mut chatgpt = ModelConfig::new("chatgpt", "gpt-5");
    chatgpt.base_url = ruagent_platform::chatgpt::BASE_URL.into();
    chatgpt.token_key = ruagent_platform::chatgpt::TOKEN_ENV_VAR.into();
    let c = Client::new(
        &Context::background(),
        chatgpt,
        env(&[(ruagent_platform::chatgpt::TOKEN_ENV_VAR, "a.b.c")]),
        vec![],
    )
    .await
    .unwrap();
    assert!(c.uses_responses_api());
}

// --- api_type_test.go ---

#[test]
fn test_get_api_type() {
    let with = |v: Value| {
        let mut c = ModelConfig::new("openai", "gpt-4o");
        c.provider_opts.insert("api_type".into(), v);
        c
    };
    assert_eq!(get_api_type(&ModelConfig::new("openai", "gpt-4o")), "");
    assert_eq!(
        get_api_type(&with(json!("openai_chatcompletions"))),
        "openai_chatcompletions"
    );
    assert_eq!(
        get_api_type(&with(json!("openai_responses"))),
        "openai_responses"
    );
    assert_eq!(get_api_type(&with(json!(""))), "");
    assert_eq!(get_api_type(&with(json!(123))), "");
    assert!(!is_custom_provider(&with(json!(""))));
    assert!(is_custom_provider(&with(json!("openai_chatcompletions"))));
}

#[tokio::test]
async fn api_type_routes_to_endpoint() {
    for (provider, model, api_type, want) in [
        ("openai", "gpt-4o", None, "/v1/chat/completions"),
        ("openai", "gpt-5", None, "/v1/responses"),
        (
            "openai",
            "gpt-5",
            Some("openai_chatcompletions"),
            "/v1/chat/completions",
        ),
        (
            "custom",
            "gpt-4o",
            Some("openai_responses"),
            "/v1/responses",
        ),
        (
            "custom",
            "gpt-5",
            Some("openai_chatcompletions"),
            "/v1/chat/completions",
        ),
        ("mistral", "gpt-5", None, "/v1/chat/completions"),
    ] {
        let srv = server().await;
        let mut cfg = mc(provider, model, &srv.uri());
        if let Some(t) = api_type {
            cfg.provider_opts.insert("api_type".into(), json!(t));
        }
        let c = client(cfg, vec![]).await;
        let chunks = drain(&c, &hello(), &[]).await;
        assert!(!chunks.is_empty(), "{provider}/{model}");
        assert_eq!(
            last_request(&srv).await.url.path(),
            want,
            "{provider}/{model}/{api_type:?}"
        );
    }
}

#[tokio::test]
async fn empty_messages_rejected() {
    let srv = server().await;
    let c = client(mc("openai", "gpt-4o", &srv.uri()), vec![]).await;
    let err = c
        .create_chat_completion_stream(&Context::background(), &[], &[])
        .await
        .err()
        .unwrap();
    assert_eq!(
        err.to_string(),
        "provider: at least one message is required"
    );
}

// --- max_tokens_test.go ---

async fn request_max_tokens(max: i64, window: i64) -> Option<i64> {
    let srv = server().await;
    let mut cfg = mc("openai", "my-model", &srv.uri());
    cfg.provider_opts
        .insert("api_type".into(), json!("openai_chatcompletions"));
    cfg.max_tokens = Some(max);
    if window > 0 {
        cfg.context_window = Some(window);
    }
    let c = client(cfg, vec![]).await;
    drain(&c, &hello(), &[]).await;
    last_body(&srv).await["max_tokens"].as_i64()
}

#[tokio::test]
async fn chat_completions_clamps_max_tokens_to_context_window() {
    assert_eq!(
        request_max_tokens(262144, 262144).await,
        Some(262144 - 1024)
    );
}

#[tokio::test]
async fn chat_completions_does_not_clamp_when_window_unknown() {
    assert_eq!(request_max_tokens(262144, 0).await, Some(262144));
}

#[tokio::test]
async fn chat_completions_does_not_clamp_max_tokens_below_window() {
    assert_eq!(request_max_tokens(4096, 262144).await, Some(4096));
}

#[test]
fn test_clamp_max_tokens() {
    for (name, configured, window, want) in [
        ("unknown window passes through", 262144, 0, 262144),
        ("negative window passes through", 500, -1, 500),
        ("equal to window is clamped", 262144, 262144, 262144 - 1024),
        (
            "above window minus headroom is clamped",
            300000,
            262144,
            262144 - 1024,
        ),
        ("below window minus headroom unchanged", 4096, 262144, 4096),
        ("window smaller than headroom floors at 1", 100, 512, 1),
    ] {
        assert_eq!(
            clamp_max_tokens(configured, window, "test-model"),
            want,
            "{name}"
        );
    }
}

#[tokio::test]
async fn responses_family_uses_max_completion_tokens_on_chat() {
    let srv = server().await;
    let mut cfg = mc("openai", "gpt-5", &srv.uri());
    cfg.provider_opts
        .insert("api_type".into(), json!("openai_chatcompletions"));
    cfg.max_tokens = Some(1000);
    let c = client(cfg, vec![]).await;
    drain(&c, &hello(), &[]).await;
    let body = last_body(&srv).await;
    assert_eq!(body["max_completion_tokens"], 1000);
    assert!(body.get("max_tokens").is_none());
}

// --- tool_choice_test.go ---

#[tokio::test]
async fn tool_choice_auto_with_tools() {
    let srv = server().await;
    let mut cfg = mc("openai", "gpt-4o", &srv.uri());
    cfg.parallel_tool_calls = Some(false);
    let c = client(cfg, vec![]).await;
    drain(&c, &hello(), &[tool("read_file")]).await;
    let body = last_body(&srv).await;
    assert_eq!(body["tool_choice"], "auto");
    assert_eq!(body["parallel_tool_calls"], false);
    assert_eq!(
        body["tools"][0],
        json!({"type": "function", "function": {
            "name": "read_file",
            "description": "read_file tool",
            "parameters": {"type": "object", "properties": {"path": {"type": "string"}}, "required": ["path"], "additionalProperties": false}
        }})
    );
}

#[tokio::test]
async fn no_tool_choice_without_tools() {
    let srv = server().await;
    let c = client(mc("openai", "gpt-4o", &srv.uri()), vec![]).await;
    drain(&c, &hello(), &[]).await;
    let body = last_body(&srv).await;
    assert!(body.get("tool_choice").is_none());
    assert!(body.get("tools").is_none());
}

// --- sampling_opts_test.go / extra_body_test.go ---

#[tokio::test]
async fn sampling_provider_opts_forwarded() {
    let srv = server().await;
    let mut cfg = mc("openai", "gpt-4o", &srv.uri());
    cfg.temperature = Some(0.5);
    cfg.top_p = Some(0.9);
    for (k, v) in [
        ("top_k", json!(40)),
        ("repetition_penalty", json!(1.1)),
        ("min_p", json!(0.05)),
        ("seed", json!(7)),
    ] {
        cfg.provider_opts.insert(k.into(), v);
    }
    let c = client(cfg, vec![]).await;
    drain(&c, &hello(), &[]).await;
    let body = last_body(&srv).await;
    assert_eq!(body["temperature"], 0.5);
    assert_eq!(body["top_p"], 0.9);
    assert_eq!(body["seed"], 7);
    assert_eq!(
        body["top_k"].to_string(),
        "40",
        "integer kept as integer on the wire"
    );
    assert_eq!(body["repetition_penalty"], 1.1);
    assert_eq!(body["min_p"], 0.05);
}

#[tokio::test]
async fn extra_body_merged_last() {
    let srv = server().await;
    let mut cfg = mc("openai", "gpt-4o", &srv.uri());
    cfg.provider_opts.insert(
        "extra_body".into(),
        json!({"chat_template_kwargs": {"enable_thinking": false}, "top_k": 5}),
    );
    cfg.provider_opts.insert("top_k".into(), json!(40));
    let c = client(cfg, vec![]).await;
    drain(&c, &hello(), &[]).await;
    let body = last_body(&srv).await;
    assert_eq!(
        body["chat_template_kwargs"],
        json!({"enable_thinking": false})
    );
    assert_eq!(body["top_k"], 5, "extra_body wins over sampling keys");
}

#[test]
fn extra_body_must_be_object() {
    let mut opts = BTreeMap::new();
    opts.insert("extra_body".to_string(), json!("nope"));
    let mut body = Map::new();
    assert!(apply_chat_provider_opts(&mut body, &opts).is_err());
}

// --- service_tier_test.go (chat rows) ---

#[tokio::test]
async fn service_tier_forwarded_and_non_string_ignored() {
    for (v, want) in [
        (json!("priority"), Some("priority")),
        (json!("flex"), Some("flex")),
        (json!(1), None),
    ] {
        let srv = server().await;
        let mut cfg = mc("openai", "gpt-4o", &srv.uri());
        cfg.provider_opts.insert("service_tier".into(), v);
        let c = client(cfg, vec![]).await;
        drain(&c, &hello(), &[]).await;
        assert_eq!(last_body(&srv).await["service_tier"].as_str(), want);
    }
}

// --- system_message_merge_test.go ---

#[tokio::test]
async fn merges_system_messages_for_self_hosted_endpoints() {
    let msgs = vec![
        Message::system("a"),
        Message::system("b"),
        Message::user("q"),
    ];
    // A custom base_url on the openai provider is a self-hosted server.
    let srv = server().await;
    let c = client(mc("openai", "qwen3", &srv.uri()), vec![]).await;
    drain(&c, &msgs, &[]).await;
    assert_eq!(
        last_body(&srv).await["messages"],
        json!([{"role": "system", "content": "a\nb"}, {"role": "user", "content": "q"}])
    );
}

#[test]
fn should_merge_rules() {
    let mut custom = ModelConfig::new("x", "m");
    custom
        .provider_opts
        .insert("api_type".into(), json!("openai_chatcompletions"));
    assert!(should_merge_consecutive_messages(&custom));
    assert!(!should_merge_consecutive_messages(&ModelConfig::new(
        "openai", "gpt-4o"
    )));
    let mut selfhosted = ModelConfig::new("openai", "qwen");
    selfhosted.base_url = "http://localhost:8000/v1".into();
    assert!(should_merge_consecutive_messages(&selfhosted));
    assert!(!should_merge_consecutive_messages(&ModelConfig::new(
        "anthropic",
        "claude"
    )));
}

#[tokio::test]
async fn replay_reasoning_opt_out_clears_reasoning() {
    let mut a = Message::assistant("answer");
    a.reasoning_content = "secret".into();
    let msgs = vec![Message::user("q"), a, Message::user("again")];
    let srv = server().await;
    let mut cfg = mc("openai", "gpt-4o", &srv.uri());
    cfg.provider_opts
        .insert("replay_reasoning".into(), json!(false));
    let c = client(cfg, vec![]).await;
    drain(&c, &msgs, &[]).await;
    assert!(last_body(&srv).await["messages"][1]
        .get("reasoning_content")
        .is_none());
}

// --- headers_test.go (wire) ---

#[tokio::test]
async fn custom_headers_and_query_params_on_wire() {
    let srv = server().await;
    let mut cfg = mc("openai", "gpt-4o", &srv.uri());
    cfg.provider_opts
        .insert("http_headers".into(), json!({"x-custom": "v\r\n"}));
    let c = client(cfg, vec![]).await;
    drain(&c, &hello(), &[]).await;
    assert_eq!(
        last_request(&srv).await.headers.get("x-custom").unwrap(),
        "v"
    );
}

// --- reasoning effort ---

#[tokio::test]
async fn reasoning_effort_rows() {
    let run = |model: &'static str, budget: Option<ThinkingBudget>, opts: Vec<Opt>| async move {
        let srv = server().await;
        let mut cfg = mc("openai", model, &srv.uri());
        cfg.provider_opts
            .insert("api_type".into(), json!("openai_chatcompletions"));
        cfg.thinking_budget = budget;
        cfg.max_tokens = Some(20);
        let c = client(cfg, opts).await;
        drain(&c, &hello(), &[]).await;
        last_body(&srv).await
    };
    let b = run("o3-mini", Some(ThinkingBudget::effort("high")), vec![]).await;
    assert_eq!(b["reasoning_effort"], "high");

    let b = run("o3-mini", None, vec![options::with_no_thinking()]).await;
    assert_eq!(b["reasoning_effort"], "low");
    assert_eq!(
        b["max_completion_tokens"], 256,
        "NoThinking floors a tiny max_tokens (o-series uses max_completion_tokens)"
    );

    let b = run("gpt-4o", Some(ThinkingBudget::effort("high")), vec![]).await;
    assert!(
        b.get("reasoning_effort").is_none(),
        "non-reasoning models ignore thinking_budget"
    );
}

/// Go thinking_budget_ignored_test.go Gemini rows: Gemini 3+ thinking
/// levels ride `reasoning_effort` on OpenAI-compatible gateways.
#[tokio::test]
async fn gemini_reasoning_effort_rows() {
    let run = |model: &'static str, budget: Option<ThinkingBudget>, opts: Vec<Opt>| async move {
        let srv = server().await;
        let mut cfg = mc("openai", model, &srv.uri());
        cfg.provider_opts
            .insert("api_type".into(), json!("openai_chatcompletions"));
        cfg.thinking_budget = budget;
        let c = client(cfg, opts).await;
        drain(&c, &hello(), &[]).await;
        last_body(&srv).await.get("reasoning_effort").cloned()
    };
    let e = |s: &str| Some(ThinkingBudget::effort(s));
    assert_eq!(run("google/gemini-4-neon", e("xhigh"), vec![]).await, Some(json!("xhigh")));
    assert_eq!(
        run("google/gemini-4-carbon", e("xhigh"), vec![]).await,
        Some(json!("high")),
        "clamped to the model's levels"
    );
    assert_eq!(run("google/gemini-4-neon", e("adaptive"), vec![]).await, None, "the model default");
    assert_eq!(run("google/gemini-4-neon", e("adaptive/low"), vec![]).await, Some(json!("low")));
    assert_eq!(
        run("google/gemini-4-neon", None, vec![options::with_no_thinking()]).await,
        Some(json!("low")),
        "thinking cannot be turned off"
    );
    assert_eq!(
        run("google/gemini-3-pro-image", e("high"), vec![]).await,
        None,
        "image models do not think"
    );
}

#[tokio::test]
async fn token_budget_on_openai_reasoning_model_errors() {
    let srv = server().await;
    let mut cfg = mc("openai", "o3-mini", &srv.uri());
    cfg.thinking_budget = Some(ThinkingBudget::tokens(1024));
    cfg.provider_opts
        .insert("api_type".into(), json!("openai_chatcompletions"));
    let c = client(cfg, vec![]).await;
    let err = c
        .create_chat_completion_stream(&Context::background(), &hello(), &[])
        .await
        .err()
        .unwrap();
    assert!(
        err.to_string()
            .contains("OpenAI reasoning models require a string thinking_budget"),
        "{err}"
    );
}

// --- structured output ---

#[tokio::test]
async fn structured_output_response_format_and_claude_shim() {
    let so = StructuredOutput {
        name: "answer".into(),
        description: "an answer".into(),
        schema: serde_json::from_value(
            json!({"type": "object", "properties": {"a": {"type": "string"}}}),
        )
        .unwrap(),
        strict: true,
        ..Default::default()
    };
    let srv = server().await;
    let c = client(
        mc("openai", "gpt-4o", &srv.uri()),
        vec![options::with_structured_output(Some(so.clone()))],
    )
    .await;
    drain(&c, &hello(), &[]).await;
    let body = last_body(&srv).await;
    assert_eq!(body["response_format"]["type"], "json_schema");
    assert_eq!(body["response_format"]["json_schema"]["name"], "answer");
    assert_eq!(
        body["messages"].as_array().unwrap().len(),
        1,
        "no shim for non-Claude"
    );

    let srv = server().await;
    let mut cfg = mc("custom", "claude-sonnet-4-5", &srv.uri());
    cfg.provider_opts
        .insert("api_type".into(), json!("openai_chatcompletions"));
    let c = client(cfg, vec![options::with_structured_output(Some(so))]).await;
    drain(&c, &[Message::system("sys"), Message::user("q")], &[]).await;
    let body = last_body(&srv).await;
    let sys = body["messages"][0]["content"].as_str().unwrap();
    assert!(
        sys.starts_with("sys\n\nYour entire reply MUST be a single JSON object"),
        "{sys}"
    );
    assert!(sys.contains("Schema name: answer"));
}

// --- errors / retries / cancellation ---

#[tokio::test]
async fn error_body_wrapped_with_request_id() {
    let srv = MockServer::start().await;
    Mock::given(method("POST"))
        .respond_with(
            ResponseTemplate::new(400)
                .insert_header("x-request-id", "req_9")
                .set_body_string(r#"{"error":"Invalid model"}"#),
        )
        .mount(&srv)
        .await;
    let c = client(mc("openai", "gpt-4o", &srv.uri()), vec![]).await;
    let err = c
        .create_chat_completion_stream(&Context::background(), &hello(), &[])
        .await
        .err()
        .unwrap();
    match &err {
        Error::Status { status, .. } => assert_eq!(*status, 400),
        other => panic!("{other:?}"),
    }
    assert!(err.to_string().contains("Request-ID: req_9"), "{err}");
}

#[tokio::test]
async fn title_generation_disables_retries() {
    let srv = MockServer::start().await;
    Mock::given(method("POST"))
        .respond_with(ResponseTemplate::new(429))
        .mount(&srv)
        .await;
    let c = client(
        mc("openai", "gpt-4o", &srv.uri()),
        vec![options::with_generating_title()],
    )
    .await;
    let err = c
        .create_chat_completion_stream(&Context::background(), &hello(), &[])
        .await
        .err()
        .unwrap();
    assert!(matches!(err, Error::Status { status: 429, .. }));
    assert_eq!(srv.received_requests().await.unwrap().len(), 1);
}

#[tokio::test]
async fn cancelled_context_aborts_request() {
    let srv = MockServer::start().await;
    Mock::given(method("POST"))
        .respond_with(sse(CHAT_SSE).set_delay(std::time::Duration::from_secs(10)))
        .mount(&srv)
        .await;
    let c = client(mc("openai", "gpt-4o", &srv.uri()), vec![]).await;
    let ctx = Context::background();
    let cancel = ctx.cancel.clone();
    tokio::spawn(async move {
        tokio::time::sleep(std::time::Duration::from_millis(30)).await;
        cancel.cancel();
    });
    let err = c
        .create_chat_completion_stream(&ctx, &hello(), &[])
        .await
        .err()
        .unwrap();
    assert!(matches!(err, Error::Cancelled), "{err:?}");
}

#[test]
fn id_is_provider_and_model() {
    let rt = tokio::runtime::Runtime::new().unwrap();
    let c = rt.block_on(client(mc("openai", "gpt-4o", "http://x"), vec![]));
    assert_eq!(c.id().to_string(), "openai/gpt-4o");
    assert!(c.as_any().downcast_ref::<Client>().is_some());
}

// --- context_window_test.go ---

// Go TestModelLevelContextWindowIsNotForwarded — the model-level
// context_window is capacity metadata, never a request parameter.
#[tokio::test]
async fn model_level_context_window_is_not_forwarded() {
    let srv = server().await;
    let mut cfg = mc("openai", "my-custom-model", &srv.uri());
    cfg.context_window = Some(32768);
    let c = client(cfg, vec![]).await;
    drain(&c, &hello(), &[]).await;
    let raw = String::from_utf8(last_request(&srv).await.body).unwrap();
    assert!(
        !raw.contains("context_window"),
        "model-level context_window must not be forwarded: {raw}"
    );
    assert!(
        !raw.contains("32768"),
        "the window value must not appear in the request: {raw}"
    );
}

// Go TestProviderOptsContextSizeIsIgnoredOnOpenAI — provider_opts.context_size
// is DMR-only: on an OpenAI-compatible provider it neither clamps max_tokens
// nor reaches the request body.
#[tokio::test]
async fn provider_opts_context_size_ignored_on_openai() {
    let srv = server().await;
    let mut cfg = mc("openai", "my-custom-model", &srv.uri());
    cfg.max_tokens = Some(262144);
    cfg.provider_opts
        .insert("context_size".into(), json!(262144));
    let c = client(cfg, vec![]).await;
    drain(&c, &hello(), &[]).await;
    let raw = String::from_utf8(last_request(&srv).await.body).unwrap();
    assert_eq!(
        serde_json::from_str::<Value>(&raw).unwrap()["max_tokens"].as_i64(),
        Some(262144),
        "a provider_opts window must not clamp a non-DMR request"
    );
    assert!(
        !raw.contains("context_size"),
        "context_size must not reach the body: {raw}"
    );
}

// --- canonical_provider_test.go ---

// Go TestCanonicalProviderBehavior — aliases behave exactly like their
// canonical provider and legacy alias names never enter the catalog.
#[test]
fn canonical_provider_behavior() {
    for legacy in ["fireworks", "together", "moonshot", "opencode-zen"] {
        let canonical = crate::modelsdev::canonical_provider_id(legacy);
        assert_eq!(
            auto_selects_responses_api(legacy),
            auto_selects_responses_api(canonical),
            "{legacy}"
        );
        assert_eq!(
            should_merge_consecutive_messages(&ModelConfig::new(legacy, "m")),
            should_merge_consecutive_messages(&ModelConfig::new(canonical, "m")),
            "{legacy}"
        );
        assert!(
            !catalog::providers().contains_key(legacy),
            "{legacy} must not be a catalog key"
        );
    }
    assert!(auto_selects_responses_api("opencode"));
    assert!(auto_selects_responses_api("opencode-zen"));
    assert!(!auto_selects_responses_api("opencode-go"));
    assert!(should_merge_consecutive_messages(&ModelConfig::new(
        "fireworks-ai",
        "m"
    )));
    assert!(should_merge_consecutive_messages(&ModelConfig::new(
        "togetherai",
        "m"
    )));
}

// --- copilot_endpoint_test.go ---

// Go TestCopilotEndpointSelection — GitHub Copilot auto-selects the Responses
// API for Responses-only models (gpt-5, Codex) and keeps chat-only models on
// /chat/completions (docker-agent#2885).
#[tokio::test]
async fn copilot_endpoint_selection() {
    for (name, model, want_path) in [
        (
            "copilot gpt-5 routes to responses",
            "gpt-5",
            "/v1/responses",
        ),
        (
            "copilot codex routes to responses",
            "gpt-5.3-codex",
            "/v1/responses",
        ),
        (
            "copilot gpt-4o stays on chat completions",
            "gpt-4o",
            "/v1/chat/completions",
        ),
        (
            "copilot gemini chat model stays on chat completions",
            "gemini-3.1-pro-preview",
            "/v1/chat/completions",
        ),
    ] {
        let srv = server().await;
        let mut cfg = mc("github-copilot", model, &srv.uri());
        cfg.token_key = "GITHUB_TOKEN".into();
        let c = Client::new(
            &Context::background(),
            cfg,
            env(&[("GITHUB_TOKEN", "ghp_secret")]),
            vec![],
        )
        .await
        .unwrap();
        drain(&c, &hello(), &[]).await;
        assert_eq!(last_request(&srv).await.url.path(), want_path, "{name}");
    }
}

// Go TestCopilotExplicitAPITypeWins — an explicit api_type in provider_opts
// overrides the auto-selection (gpt-5 would normally route to Responses).
#[tokio::test]
async fn copilot_explicit_api_type_wins() {
    let srv = server().await;
    let mut cfg = mc("github-copilot", "gpt-5", &srv.uri());
    cfg.token_key = "GITHUB_TOKEN".into();
    cfg.provider_opts
        .insert("api_type".into(), json!("openai_chatcompletions"));
    let c = Client::new(
        &Context::background(),
        cfg,
        env(&[("GITHUB_TOKEN", "ghp_secret")]),
        vec![],
    )
    .await
    .unwrap();
    drain(&c, &hello(), &[]).await;
    assert_eq!(
        last_request(&srv).await.url.path(),
        "/v1/chat/completions",
        "explicit api_type must take precedence"
    );
}

// Go TestDirectClientPreservesErrorBody — a non-OpenAI error body (Copilot's
// bare 400) is surfaced instead of discarded, via ErrorBodyMiddleware
// (docker-agent#2885). Rust surfaces the error when the stream is created;
// Go surfaces it at the first Recv.
#[tokio::test]
async fn direct_client_preserves_error_body() {
    const DETAIL: &str = "model is not supported by this endpoint";
    let srv = MockServer::start().await;
    Mock::given(method("POST"))
        .respond_with(ResponseTemplate::new(400).set_body_string(DETAIL))
        .mount(&srv)
        .await;
    let mut cfg = mc("github-copilot", "gpt-4o", &srv.uri());
    cfg.token_key = "GITHUB_TOKEN".into();
    let c = Client::new(
        &Context::background(),
        cfg,
        env(&[("GITHUB_TOKEN", "ghp_secret")]),
        vec![],
    )
    .await
    .unwrap();
    let err = c
        .create_chat_completion_stream(&Context::background(), &hello(), &[])
        .await
        .err()
        .unwrap();
    assert!(
        err.to_string().contains(DETAIL),
        "the underlying provider error body must be preserved: {err}"
    );
}
