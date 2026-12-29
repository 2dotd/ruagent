//! Port of `pkg/model/provider/openai_alias_providers_test.go`.
//!
//! An integration-test binary (own process) because several cases set
//! process env vars the OpenAI client reads at construction
//! (`OPENAI_API_KEY`, alias keys, live opt-ins); in the lib test binary they
//! would race unrelated parallel tests. Env-mutating cases hold [`env_lock`].
//!
//! Not ported: `TestOpenAIAliasProvider_LiveAPI` only ever performs paid
//! requests against real alias APIs (no network in tests). Its opt-in gate is
//! covered by `live_api_requires_explicit_opt_in` against a local server.

use std::ffi::OsString;
use std::sync::{Arc, OnceLock};

use tokio::sync::{Mutex, MutexGuard};

use futures::StreamExt;
use ruagent_core::chat::Message;
use ruagent_core::provider::MessageStream;
use ruagent_core::Context;
use ruagent_model::config::environment::{self, MapEnvProvider, OsEnvProvider};
use ruagent_model::config::{ModelConfig, ModelConfigExt};
use ruagent_model::modelsdev::canonical_provider_id;
use ruagent_model::provider::options;
use ruagent_model::provider::providers::new_default_registry;
use serde_json::{json, Value};
use wiremock::matchers::method;
use wiremock::{Mock, MockServer, ResponseTemplate};

/// Go `openAIAliasProvider`.
#[derive(Clone)]
struct Alias {
    provider: &'static str,
    env_var: &'static str,
    test_key: &'static str,
    model: &'static str,
    greeting: &'static str,
    /// Open-model hosts coalesce consecutive system messages (issue #3344).
    merges_system_messages: bool,
    /// Paid gateways require an explicit live-test opt-in.
    live_opt_in_env_var: &'static str,
}

const fn alias(
    provider: &'static str,
    env_var: &'static str,
    test_key: &'static str,
    model: &'static str,
    greeting: &'static str,
    merges_system_messages: bool,
    live_opt_in_env_var: &'static str,
) -> Alias {
    Alias {
        provider,
        env_var,
        test_key,
        model,
        greeting,
        merges_system_messages,
        live_opt_in_env_var,
    }
}

/// Go `openAIAliasProviders` (same rows, same order).
const ALIASES: &[Alias] = &[
    alias(
        "api-route",
        "API_ROUTE_API_KEY",
        "test-api-route-key",
        "gpt-6.1-sol",
        "Hello from API Route",
        true,
        "DOCKER_AGENT_RUN_API_ROUTE_LIVE_TEST",
    ),
    alias(
        "lunaroute",
        "LUNAROUTE_API_KEY",
        "lr_test-lunaroute-key",
        "glm-5.3",
        "Hello from Lunaroute",
        true,
        "DOCKER_AGENT_RUN_LUNAROUTE_LIVE_TEST",
    ),
    alias(
        "orcarouter",
        "ORCAROUTER_API_KEY",
        "test-orcarouter-key",
        "orcarouter/auto",
        "Hello from OrcaRouter",
        true,
        "DOCKER_AGENT_RUN_ORCAROUTER_LIVE_TEST",
    ),
    alias(
        "atlascloud",
        "ATLASCLOUD_API_KEY",
        "test-atlascloud-key",
        "qwen/qwen3.8-max",
        "Hello from Atlas Cloud",
        true,
        "",
    ),
    alias(
        "popnow",
        "POPNOW_API_KEY",
        "test-popnow-key",
        "deepseek/v4-flash/chat",
        "Hello from PopNow",
        true,
        "DOCKER_AGENT_RUN_POPNOW_LIVE_TEST",
    ),
    alias(
        "runcrate",
        "RUNCRATE_API_KEY",
        "test-runcrate-key",
        "deepseek-ai/DeepSeek-V4.1-Flash",
        "Hello from Runcrate",
        true,
        "",
    ),
    alias(
        "cloudgpu",
        "CLOUDGPU_API_KEY",
        "test-cloudgpu-key",
        "deepseek-v4.1-flash",
        "Hello from CloudGPU",
        true,
        "",
    ),
    alias(
        "obscurify",
        "OBSCURIFY_API_KEY",
        "test-obscurify-key",
        "deepseek/deepseek-v4-flash",
        "Hello from Obscurify.ai",
        true,
        "DOCKER_AGENT_RUN_OBSCURIFY_LIVE_TEST",
    ),
    alias(
        "hopbase",
        "HOPBASE_API_KEY",
        "test-hopbase-key",
        "glm-5.3",
        "Hello from HopBase",
        true,
        "DOCKER_AGENT_RUN_HOPBASE_LIVE_TEST",
    ),
    alias(
        "straitly",
        "STRAITLY_API_KEY",
        "test-straitly-key",
        "deepseek/deepseek-v4-1-flash",
        "Hello from Straitly",
        false,
        "DOCKER_AGENT_RUN_STRAITLY_LIVE_TEST",
    ),
    alias(
        "morse",
        "MORSE_API_KEY",
        "test-morse-key",
        "deepseek/deepseek-v4.1-flash",
        "Hello from Morse",
        false,
        "DOCKER_AGENT_RUN_MORSE_LIVE_TEST",
    ),
    alias(
        "uncensoredlabs",
        "UNCENSOREDLABS_API_KEY",
        "test-uncensoredlabs-key",
        "deepseek-v4.1-flash-fast",
        "Hello from UncensoredLabs",
        false,
        "DOCKER_AGENT_RUN_UNCENSOREDLABS_LIVE_TEST",
    ),
    alias(
        "lunomi",
        "LUNOMI_API_KEY",
        "test-lunomi-key",
        "deepseek-v4.1-flash-uncensored",
        "Hello from Lunomi",
        false,
        "DOCKER_AGENT_RUN_LUNOMI_LIVE_TEST",
    ),
    alias(
        "airub",
        "AIRUB_API_KEY",
        "test-airub-key",
        "claude-sonnet-5-5",
        "Hello from airub",
        false,
        "DOCKER_AGENT_RUN_AIRUB_LIVE_TEST",
    ),
    alias(
        "infer",
        "INFER_API_KEY",
        "test-infer-key",
        "infer/claude-opus-5-5:low-cost",
        "Hello from Infer",
        false,
        "DOCKER_AGENT_RUN_INFER_LIVE_TEST",
    ),
    alias(
        "trustedrouter",
        "TRUSTEDROUTER_API_KEY",
        "sk-tr-v1-test-key",
        "trustedrouter/auto",
        "Hello from TrustedRouter",
        true,
        "DOCKER_AGENT_RUN_TRUSTEDROUTER_LIVE_TEST",
    ),
    alias(
        "nodecode",
        "NODECODE_API_KEY",
        "test-nodecode-key",
        "nodecode-cyber-v1",
        "Hello from Nodecode",
        false,
        "DOCKER_AGENT_RUN_NODECODE_LIVE_TEST",
    ),
    alias(
        "scrokroad",
        "SCROKROAD_API_KEY",
        "test-scrokroad-key",
        "deepseek-v4.1-flash",
        "Hello from Scrokroad",
        false,
        "DOCKER_AGENT_RUN_SCROKROAD_LIVE_TEST",
    ),
    alias(
        "inference",
        "INFERENCE_API_KEY",
        "test-inference-key",
        "glm-5.3",
        "Hello from Inference.net",
        false,
        "DOCKER_AGENT_RUN_INFERENCE_LIVE_TEST",
    ),
    alias(
        "bf16",
        "BF16_API_KEY",
        "test-bf16-key",
        "deepseek/deepseek-v4.1-flash-uncensored-fast",
        "Hello from BF16",
        false,
        "DOCKER_AGENT_RUN_BF16_LIVE_TEST",
    ),
    alias(
        "niceai",
        "NICEAI_API_KEY",
        "test-niceai-key",
        "gpt-6.2-sol",
        "Hello from NiceAI",
        false,
        "DOCKER_AGENT_RUN_NICEAI_LIVE_TEST",
    ),
    alias(
        "deepseek",
        "DEEPSEEK_API_KEY",
        "sk-test-deepseek-key",
        "deepseek-v4-pro",
        "Hello from DeepSeek",
        false,
        "",
    ),
    alias(
        "cerebras",
        "CEREBRAS_API_KEY",
        "csk-test-cerebras-key",
        "gpt-oss-120b",
        "Hello from Cerebras",
        true,
        "",
    ),
    alias(
        "fireworks",
        "FIREWORKS_API_KEY",
        "fw-test-fireworks-key",
        "accounts/fireworks/models/kimi-k3",
        "Hello from Fireworks",
        true,
        "",
    ),
    alias(
        "together",
        "TOGETHER_API_KEY",
        "test-together-key",
        "meta-llama/Llama-3.3-70B-Instruct-Turbo",
        "Hello from Together",
        true,
        "",
    ),
    alias(
        "huggingface",
        "HF_TOKEN",
        "hf_test-huggingface-key",
        "meta-llama/Llama-3.3-70B-Instruct",
        "Hello from Hugging Face",
        true,
        "",
    ),
    alias(
        "nvidia",
        "NVIDIA_API_KEY",
        "nvapi-test-nvidia-key",
        "nvidia/llama-3.1-nemotron-70b-instruct",
        "Hello from NVIDIA NIM",
        true,
        "",
    ),
    alias(
        "moonshot",
        "MOONSHOT_API_KEY",
        "sk-test-moonshot-key",
        "kimi-k2-0905-preview",
        "Hello from Moonshot",
        false,
        "",
    ),
    alias(
        "vercel",
        "AI_GATEWAY_API_KEY",
        "vck-test-vercel-key",
        "openai/gpt-5",
        "Hello from Vercel",
        true,
        "",
    ),
    alias(
        "cloudflare-workers-ai",
        "CLOUDFLARE_API_TOKEN",
        "cf-test-workers-ai-key",
        "@cf/meta/llama-3.1-8b-instruct",
        "Hello from Cloudflare Workers AI",
        true,
        "",
    ),
    alias(
        "cloudflare-ai-gateway",
        "CLOUDFLARE_API_TOKEN",
        "cf-test-ai-gateway-key",
        "workers-ai/@cf/meta/llama-3.1-8b-instruct",
        "Hello from Cloudflare AI Gateway",
        true,
        "",
    ),
];

/// Go `t.Setenv` serialization: one env-mutating case at a time.
async fn env_lock() -> MutexGuard<'static, ()> {
    static LOCK: OnceLock<Mutex<()>> = OnceLock::new();
    LOCK.get_or_init(|| Mutex::new(())).lock().await
}

/// Go `t.Setenv` + cleanup. Callers hold [`env_lock`].
struct EnvGuard {
    key: String,
    prev: Option<OsString>,
}

impl EnvGuard {
    fn set(key: &str, value: &str) -> Self {
        let prev = std::env::var_os(key);
        std::env::set_var(key, value);
        Self {
            key: key.to_owned(),
            prev,
        }
    }
}

impl Drop for EnvGuard {
    fn drop(&mut self) {
        match self.prev.take() {
            Some(v) => std::env::set_var(&self.key, v),
            None => std::env::remove_var(&self.key),
        }
    }
}

fn map_env(pairs: &[(&str, &str)]) -> Arc<dyn environment::Provider> {
    Arc::new(MapEnvProvider::new(pairs.iter().map(|(k, v)| (*k, *v))))
}

/// Go `writeSSEChunk`.
fn sse_chunk(data: &Value) -> String {
    format!("data: {data}\n\n")
}

fn sse(body: String) -> ResponseTemplate {
    ResponseTemplate::new(200)
        .insert_header("content-type", "text/event-stream")
        .set_body_string(body)
}

async fn done_server() -> MockServer {
    let srv = MockServer::start().await;
    Mock::given(method("POST"))
        .respond_with(sse("data: [DONE]\n\n".into()))
        .mount(&srv)
        .await;
    srv
}

async fn last_auth(srv: &MockServer) -> String {
    let reqs = srv.received_requests().await.unwrap();
    reqs.last()
        .expect("a request reached the mock")
        .headers
        .get("authorization")
        .and_then(|v| v.to_str().ok())
        .unwrap_or_default()
        .to_owned()
}

/// Go `collectStreamContent`.
async fn collect_stream_content(mut stream: MessageStream) -> String {
    let mut out = String::new();
    while let Some(item) = stream.next().await {
        let resp = item.expect("stream item must be Ok");
        for choice in &resp.choices {
            out.push_str(&choice.delta.content);
        }
    }
    out
}

/// One full-stack request per alias (and per canonical models.dev ID):
/// alias TokenEnvVar auth, chat-completions routing, verbatim model, ordered
/// reassembly, and system-message coalescing for open-model hosts.
#[tokio::test]
async fn end_to_end_request() {
    let mut rows: Vec<Alias> = ALIASES.to_vec();
    for a in ALIASES {
        let canonical = canonical_provider_id(a.provider);
        if canonical != a.provider {
            let mut c = a.clone();
            c.provider = Box::leak(canonical.to_owned().into_boxed_str());
            rows.push(c);
        }
    }
    for a in rows {
        let name = a.provider;
        let mut body = String::new();
        for delta in a.greeting.split_inclusive(' ') {
            body += &sse_chunk(&json!({
                "id": "chatcmpl-test", "object": "chat.completion.chunk", "model": a.model,
                "choices": [{"index": 0, "delta": {"content": delta}, "finish_reason": null}],
            }));
        }
        body += &sse_chunk(&json!({
            "id": "chatcmpl-test", "object": "chat.completion.chunk", "model": a.model,
            "choices": [{"index": 0, "delta": {}, "finish_reason": "stop"}],
        }));
        body += "data: [DONE]\n\n";
        let srv = MockServer::start().await;
        Mock::given(method("POST"))
            .respond_with(sse(body))
            .mount(&srv)
            .await;

        // TokenKey and api_type come from the built-in alias.
        let mut cfg = ModelConfig::new(a.provider, a.model);
        cfg.base_url = srv.uri();
        let p = new_default_registry()
            .new_provider(
                &Context::background(),
                &cfg,
                map_env(&[(a.env_var, a.test_key)]),
                vec![],
            )
            .await
            .unwrap_or_else(|e| panic!("{name}: {e}"));
        let stream = p
            .create_chat_completion_stream(
                &Context::background(),
                &[
                    Message::system("AGENT-INSTRUCTION: you are helpful."),
                    Message::system("TOOLSET-INSTRUCTION: use tools wisely."),
                    Message::user("PING-MARKER"),
                ],
                &[],
            )
            .await
            .unwrap_or_else(|e| panic!("{name}: {e}"));
        let content = collect_stream_content(stream).await;

        let reqs = srv.received_requests().await.unwrap();
        let req = reqs.last().unwrap_or_else(|| panic!("{name}: no request"));
        let payload: Value = serde_json::from_slice(&req.body).unwrap();
        let messages = payload["messages"].as_array().cloned().unwrap_or_default();
        let raw = serde_json::to_string(&messages).unwrap();
        let system_count = messages
            .iter()
            .filter(|m| m["role"] == json!("system"))
            .count();

        assert_eq!(req.method.as_str(), "POST", "{name}");
        assert_eq!(
            req.headers
                .get("authorization")
                .and_then(|v| v.to_str().ok())
                .unwrap_or_default(),
            format!("Bearer {}", a.test_key),
            "{name}: auth must use {}",
            a.env_var
        );
        assert_eq!(req.url.path(), "/chat/completions", "{name}");
        assert_eq!(payload["model"], json!(a.model), "{name}");
        for marker in ["AGENT-INSTRUCTION", "TOOLSET-INSTRUCTION", "PING-MARKER"] {
            assert!(raw.contains(marker), "{name}: request must carry {marker}");
        }
        assert_eq!(content, a.greeting, "{name}: deltas reassembled in order");
        let want = if a.merges_system_messages { 1 } else { 2 };
        assert_eq!(system_count, want, "{name}: system message count");
    }
}

/// A keyless alias must not receive the OpenAI credential from either the
/// provider chain or the process environment.
#[tokio::test]
async fn keyless_alias_does_not_send_openai_key() {
    let _lock = env_lock().await;
    let _env = EnvGuard::set("OPENAI_API_KEY", "sk-from-os-env");
    let srv = done_server().await;
    let mut cfg = ModelConfig::new("ollama", "llama3.2");
    cfg.base_url = srv.uri();
    let p = new_default_registry()
        .new_provider(
            &Context::background(),
            &cfg,
            map_env(&[("OPENAI_API_KEY", "sk-from-provider-chain")]),
            vec![],
        )
        .await
        .unwrap();
    let mut stream = p
        .create_chat_completion_stream(&Context::background(), &[Message::user("hi")], &[])
        .await
        .unwrap();
    let _ = stream.next().await;
    assert!(!last_auth(&srv).await.contains("sk-"));
}

/// Behind a models gateway only the gateway token may be sent; without one
/// the OS `OPENAI_API_KEY` must not be filled in.
#[tokio::test]
async fn keyless_alias_gateway_authorization() {
    let _lock = env_lock().await;
    let _env = EnvGuard::set("OPENAI_API_KEY", "sk-from-os-env");
    for (name, docker_token, want) in [
        ("no gateway token", "", ""),
        ("docker token", "docker-jwt", "Bearer docker-jwt"),
    ] {
        let srv = done_server().await;
        let cfg = ModelConfig::new("ollama", "llama3.2");
        let p = new_default_registry()
            .new_provider(
                &Context::background(),
                &cfg,
                map_env(&[("DOCKER_TOKEN", docker_token)]),
                vec![options::with_gateway(srv.uri())],
            )
            .await
            .unwrap_or_else(|e| panic!("{name}: {e}"));
        let mut stream = p
            .create_chat_completion_stream(&Context::background(), &[Message::user("hi")], &[])
            .await
            .unwrap_or_else(|e| panic!("{name}: {e}"));
        let _ = stream.next().await;
        assert_eq!(last_auth(&srv).await, want, "{name}");
    }
}

/// Go `runOpenAIAliasProviderLiveAPI`: returns whether the run was skipped.
async fn run_live_api(a: &Alias, base_url: &str) -> bool {
    if !a.live_opt_in_env_var.is_empty()
        && std::env::var(a.live_opt_in_env_var).as_deref() != Ok("1")
    {
        return true;
    }
    if std::env::var(a.env_var).unwrap_or_default().is_empty() {
        return true;
    }
    let mut cfg = ModelConfig::new(a.provider, a.model);
    cfg.base_url = base_url.to_owned();
    let p = new_default_registry()
        .new_provider(
            &Context::background(),
            &cfg,
            Arc::new(OsEnvProvider),
            vec![],
        )
        .await
        .unwrap();
    let stream = p
        .create_chat_completion_stream(
            &Context::background(),
            &[Message::user("Reply with the single word: pong")],
            &[],
        )
        .await
        .unwrap();
    let content = collect_stream_content(stream).await;
    assert!(!content.is_empty(), "{}: empty completion", a.provider);
    false
}

/// Credentials alone never enable paid inference: only an opt-in of exactly
/// "1" sends one request, to the local server.
#[tokio::test]
async fn live_api_requires_explicit_opt_in() {
    let _lock = env_lock().await;
    for a in ALIASES.iter().filter(|a| !a.live_opt_in_env_var.is_empty()) {
        let name = a.provider;
        let srv = MockServer::start().await;
        Mock::given(method("POST"))
            .respond_with(sse(sse_chunk(&json!({
                "id": "chatcmpl-test", "object": "chat.completion.chunk", "model": a.model,
                "choices": [{"index": 0, "delta": {"content": "pong"}, "finish_reason": null}],
            })) + "data: [DONE]\n\n"))
            .mount(&srv)
            .await;
        let _key = EnvGuard::set(a.env_var, "credential-alone-must-not-send-a-request");
        for opt_in in ["", "0", "true"] {
            let _opt = EnvGuard::set(a.live_opt_in_env_var, opt_in);
            assert!(
                run_live_api(a, &srv.uri()).await,
                "{name}: opt-in={opt_in:?} must skip"
            );
        }
        assert!(srv.received_requests().await.unwrap().is_empty(), "{name}");

        let _opt = EnvGuard::set(a.live_opt_in_env_var, "1");
        assert!(
            !run_live_api(a, &srv.uri()).await,
            "{name}: explicit opt-in runs"
        );
        let reqs = srv.received_requests().await.unwrap();
        assert_eq!(reqs.len(), 1, "{name}");
        let host = srv.uri().trim_start_matches("http://").to_owned();
        assert_eq!(
            reqs[0]
                .headers
                .get("host")
                .and_then(|v| v.to_str().ok())
                .unwrap_or_default(),
            host,
            "{name}"
        );
    }
}
