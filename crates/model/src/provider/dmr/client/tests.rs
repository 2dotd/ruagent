//! Ports of the dmr client-domain tests: construction and Chat Completions
//! request shaping (Go `client_test.go`), the discovery/availability
//! constructor tests, and the remaining client-level test files
//! (`extra_body_test.go`, `reasoning_replay_test.go`,
//! `wrap_transport_test.go`, `context_window_model_test.go`, and the
//! parse-level half of `attachments_test.go`). See docs/port/model.md.

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use tokio::sync::Mutex;

use ruagent_core::chat::MessageRole;
use ruagent_core::tools::{FunctionCall, ToolCall};
use wiremock::matchers::{method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

use super::*;
use crate::config::{ModelConfigExt, ProviderOpts, ThinkingBudget};
use crate::httpclient::{HttpError, HttpResult, Middleware, Next};
use crate::provider::dmr::available::ModelNotAvailableError;
use crate::provider::dmr::configure::parse_dmr_provider_opts;
use crate::provider::dmr::dmrmodels::docker::{with_docker_cli, DockerCli, DockerCliError};
use crate::provider::dmr::testutil::{env_lock, EnvGuard};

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

/// provider_opts fixture: (key, value) pairs into a fresh `ProviderOpts`.
fn opts(pairs: &[(&str, Value)]) -> ProviderOpts {
    pairs
        .iter()
        .map(|(k, v)| ((*k).to_string(), v.clone()))
        .collect()
}

/// Go's shell `docker` shim (PATH + `DMR_ARGS_FILE`), replaced by an
/// injectable fake (same adaptation as the `dmrmodels`/`pull` tests):
/// `model status --json` answers with the endpoint payload; every other
/// invocation succeeds with empty stdout (the Go shim's fall-through
/// `exit 0`).
struct StatusCli {
    endpoint: String,
    calls: Mutex<Vec<Vec<String>>>,
}

impl StatusCli {
    fn new(endpoint: String) -> Arc<Self> {
        Arc::new(Self {
            endpoint,
            calls: Mutex::new(Vec::new()),
        })
    }

    /// Every recorded invocation, space-joined like Go's args file.
    async fn argv_log(&self) -> Vec<String> {
        self.calls
            .lock()
            .await
            .iter()
            .map(|c| c.join(" "))
            .collect()
    }
}

#[async_trait]
impl DockerCli for StatusCli {
    async fn run(
        &self,
        _ctx: &Context,
        args: &[String],
    ) -> std::result::Result<String, DockerCliError> {
        self.calls.lock().await.push(args.to_vec());
        if args.iter().map(String::as_str).eq(["model", "status", "--json"]) {
            return Ok(format!(
                r#"{{"endpoint":"{}","running":true}}"#,
                self.endpoint
            ));
        }
        Ok(String::new())
    }
}

/// Go's `dmrRoundTripperFunc` that counts and fails: setup traffic must not
/// pass through the transport wrapper (the availability check runs before
/// the wrapper is installed).
#[derive(Default)]
struct FailingCountMiddleware(AtomicUsize);

#[async_trait]
impl Middleware for FailingCountMiddleware {
    async fn handle(
        &self,
        _ctx: &Context,
        _req: reqwest::Request,
        _next: Next<'_>,
    ) -> HttpResult {
        self.0.fetch_add(1, Ordering::SeqCst);
        Err(HttpError::Other(
            "transport wrapper must not intercept setup".into(),
        ))
    }
}

/// Go's counting pass-through wrapper (direct-mode assertion).
#[derive(Default)]
struct PassCountMiddleware(AtomicUsize);

#[async_trait]
impl Middleware for PassCountMiddleware {
    async fn handle(
        &self,
        ctx: &Context,
        req: reqwest::Request,
        next: Next<'_>,
    ) -> HttpResult {
        self.0.fetch_add(1, Ordering::SeqCst);
        next.run(ctx, req).await
    }
}

/// Port of `TestExtraBodyRequests` (extra_body_test.go): 6 subcases —
/// 3 engines (""/llama.cpp/vllm) × merge/override. `provider_opts.extra_body`
/// keys merge into the chat request (override mode: extra keys replace the
/// NoThinking/vLLM defaults); the `extra_body` wrapper key itself is never
/// sent; requests must not mutate the config.
#[tokio::test]
async fn extra_body_requests() {
    use futures::StreamExt;

    for engine in ["", "llama.cpp", ENGINE_VLLM] {
        for override_ in [false, true] {
            let server = MockServer::start().await;
            Mock::given(method("POST"))
                .and(path("/chat/completions"))
                .respond_with(
                    ResponseTemplate::new(200)
                        .insert_header("content-type", "text/event-stream")
                        .set_body_string(
                            "data: {\"choices\":[{\"index\":0,\"delta\":{\"content\":\"hi\"}}]}\n\ndata: [DONE]\n\n",
                        ),
                )
                .mount(&server)
                .await;

            let mut extra_body = json!({
                "reasoning_effort": "none",
                "thinking": {"type": "disabled"},
            });
            if override_ {
                extra_body["chat_template_kwargs"] = json!({"vendor_option": false});
                extra_body["thinking_token_budget"] = json!(123);
                extra_body["max_tokens"] = json!(128);
            }
            let cfg = ModelConfig {
                provider: "dmr".into(),
                model: "ai/qwen3".into(),
                base_url: server.uri(),
                max_tokens: Some(20),
                thinking_budget: Some(ThinkingBudget::effort("none")),
                provider_opts: opts(&[("extra_body", extra_body.clone())]),
                ..Default::default()
            };
            let original_opts = cfg.provider_opts.clone();
            // WithGeneratingTitle: no configure call, matching Go.
            let mut client = Client::new(
                &Context::background(),
                cfg,
                Arc::new(environment::OsEnvProvider),
                vec![options::with_no_thinking(), options::with_generating_title()],
            )
            .await
            .unwrap();
            client.engine = engine.to_string();

            for _ in 0..2 {
                let stream = client
                    .create_chat_completion_stream(
                        &Context::background(),
                        &[Message::user("hi")],
                        &[],
                    )
                    .await
                    .unwrap();
                let _chunks: Vec<_> = stream.collect().await;
            }

            let reqs = server.received_requests().await.unwrap();
            assert_eq!(reqs.len(), 2);
            for req in &reqs {
                assert_eq!(req.url.path(), "/chat/completions");
                let body: Value = serde_json::from_slice(&req.body).unwrap();
                assert!(
                    body.get("extra_body").is_none(),
                    "extra_body wrapper must not be sent"
                );
                assert_eq!(body["model"], json!("ai/qwen3"));
                assert_eq!(body["reasoning_effort"], json!("none"));
                assert_eq!(body["thinking"], json!({"type": "disabled"}));
                if override_ {
                    assert_eq!(body["chat_template_kwargs"], json!({"vendor_option": false}));
                    assert_eq!(body["thinking_token_budget"], json!(123));
                    assert_eq!(body["max_tokens"], json!(128));
                } else {
                    assert_eq!(body["chat_template_kwargs"], json!({"enable_thinking": false}));
                    assert_eq!(body["max_tokens"], json!(NO_THINKING_MIN_OUTPUT_TOKENS));
                    if engine == ENGINE_VLLM {
                        assert_eq!(body["thinking_token_budget"], json!(0));
                    } else {
                        assert!(body.get("thinking_token_budget").is_none());
                    }
                }
            }

            // Requests must not mutate the config (Go: JSONEq before/after).
            assert_eq!(client.cfg.model_config.provider_opts, original_opts);
        }
    }
}

/// Port of `TestInvalidExtraBody` (extra_body_test.go): a non-object
/// `provider_opts.extra_body` is rejected at request-build time with Go's
/// exact error text.
#[tokio::test]
async fn invalid_extra_body() {
    let cfg = ModelConfig {
        provider: "dmr".into(),
        model: "ai/qwen3".into(),
        base_url: "http://localhost:1/v1".into(),
        provider_opts: opts(&[("extra_body", json!("not an object"))]),
        ..Default::default()
    };
    let client = Client::new(
        &Context::background(),
        cfg,
        Arc::new(environment::OsEnvProvider),
        vec![options::with_generating_title()],
    )
    .await
    .unwrap();
    // MessageStream is not Debug, so no unwrap_err here.
    let err = match client
        .create_chat_completion_stream(&Context::background(), &[Message::user("hello")], &[])
        .await
    {
        Ok(_) => panic!("expected an error"),
        Err(e) => e,
    };
    assert!(matches!(&err, Error::Other(_)), "unexpected error: {err:?}");
    assert_eq!(err.to_string(), "provider_opts.extra_body must be an object");
}

/// Port of `TestNewClientDisableAutoPullUsesAvailabilityAPI`
/// (client_test.go): 2 subcases — with `WithDisableAutoPull` the docker CLI
/// is queried for `model status` only (no pull), and availability is
/// verified through the read-only `/models` API. The Go test skips on
/// Windows (shell shim); the RU `DockerCli` fake is portable, so no skip.
#[allow(clippy::await_holding_lock)] // serializes env mutation; single-threaded runtime
#[tokio::test]
async fn new_client_disable_auto_pull_uses_availability_api() {
    // "available model"
    {
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/engines/v1/models"))
            .respond_with(ResponseTemplate::new(200).set_body_string(
                r#"{"data":[{"id":"ai/qwen3:latest"}]}"#,
            ))
            .mount(&server)
            .await;

        let _lock = env_lock();
        let _env = EnvGuard::set("MODEL_RUNNER_HOST", "");
        let cli = StatusCli::new(format!("{}/engines/v1/", server.uri()));
        let ctx = with_docker_cli(&Context::background(), cli.clone());
        Client::new(
            &ctx,
            ModelConfig::new("dmr", "ai/qwen3:latest"),
            Arc::new(environment::OsEnvProvider),
            vec![options::with_disable_auto_pull()],
        )
        .await
        .expect("available model should construct");

        let argv = cli.argv_log().await;
        assert!(
            argv.iter().any(|a| a.contains("model status --json")),
            "{argv:?}"
        );
        assert!(!argv.iter().any(|a| a.contains("model pull")), "{argv:?}");
    }

    // "missing model is rejected without pulling"
    {
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/engines/v1/models"))
            .respond_with(ResponseTemplate::new(200).set_body_string(
                r#"{"data":[{"id":"ai/gemma3:latest"}]}"#,
            ))
            .mount(&server)
            .await;

        let _lock = env_lock();
        let _env = EnvGuard::set("MODEL_RUNNER_HOST", "");
        let cli = StatusCli::new(format!("{}/engines/v1/", server.uri()));
        let ctx = with_docker_cli(&Context::background(), cli.clone());
        let err = Client::new(
            &ctx,
            ModelConfig::new("dmr", "ai/qwen3:latest"),
            Arc::new(environment::OsEnvProvider),
            vec![options::with_disable_auto_pull()],
        )
        .await
        .expect_err("missing model should be rejected");

        // Go: var notAvailable *ModelNotAvailableError; require.ErrorAs
        let Error::Other(cause) = &err else {
            panic!("expected Error::Other, got {err:?}");
        };
        let not_available = cause
            .downcast_ref::<ModelNotAvailableError>()
            .expect("ModelNotAvailableError cause");
        assert_eq!(not_available.model, "ai/qwen3:latest");

        let argv = cli.argv_log().await;
        assert!(!argv.iter().any(|a| a.contains("model pull")), "{argv:?}");
    }
}

/// Port of `TestNewClientAvailabilityCheckBypassesTransportWrapper`
/// (client_test.go): setup preflight (the endpoint-discovery connectivity
/// probe plus the availability check) must not pass through the registered
/// transport wrapper.
#[allow(clippy::await_holding_lock)] // serializes env mutation; single-threaded runtime
#[tokio::test]
async fn new_client_availability_check_bypasses_transport_wrapper() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/engines/v1/models"))
        .respond_with(ResponseTemplate::new(200).set_body_string(
            r#"{"data":[{"id":"ai/qwen3:latest"}]}"#,
        ))
        .mount(&server)
        .await;

    let _lock = env_lock();
    let _env = EnvGuard::set("MODEL_RUNNER_HOST", "");
    let cli = StatusCli::new(format!("{}/engines/v1/", server.uri()));
    let ctx = with_docker_cli(&Context::background(), cli);
    let wrapper = Arc::new(FailingCountMiddleware::default());
    Client::new(
        &ctx,
        ModelConfig::new("dmr", "ai/qwen3:latest"),
        Arc::new(environment::OsEnvProvider),
        vec![
            options::with_disable_auto_pull(),
            options::with_generating_title(),
            options::with_http_transport_wrapper(wrapper.clone()),
        ],
    )
    .await
    .expect("availability check should succeed");

    let reqs = server.received_requests().await.unwrap();
    let model_calls = reqs
        .iter()
        .filter(|r| r.url.path().ends_with("/models"))
        .count();
    // One /models probe from endpoint discovery and one from availability.
    assert_eq!(model_calls, 2);
    assert_eq!(wrapper.0.load(Ordering::SeqCst), 0);
}

/// Port of `TestNewClientDisableAutoPullChecksModelRunnerHostAvailability`
/// (client_test.go): with `MODEL_RUNNER_HOST` set, docker discovery is
/// skipped entirely — one `/models` request (availability only) — and the
/// transport wrapper still does not intercept setup. Go also empties PATH so
/// the real `docker` binary cannot run; RU needs no PATH trick because
/// discovery is env-gated before the CLI seam is reached.
#[allow(clippy::await_holding_lock)] // serializes env mutation; single-threaded runtime
#[tokio::test]
async fn new_client_disable_auto_pull_checks_model_runner_host_availability() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/engines/v1/models"))
        .respond_with(ResponseTemplate::new(200).set_body_string(
            r#"{"data":[{"id":"ai/qwen3:latest"}]}"#,
        ))
        .mount(&server)
        .await;

    let _lock = env_lock();
    let _env = EnvGuard::set("MODEL_RUNNER_HOST", &server.uri());
    let wrapper = Arc::new(FailingCountMiddleware::default());
    Client::new(
        &Context::background(),
        ModelConfig::new("dmr", "ai/qwen3:latest"),
        Arc::new(environment::OsEnvProvider),
        vec![
            options::with_disable_auto_pull(),
            options::with_generating_title(),
            options::with_http_transport_wrapper(wrapper.clone()),
        ],
    )
    .await
    .expect("availability check should succeed");

    let reqs = server.received_requests().await.unwrap();
    let model_calls = reqs
        .iter()
        .filter(|r| r.url.path().ends_with("/models"))
        .count();
    assert_eq!(model_calls, 1);
    assert_eq!(wrapper.0.load(Ordering::SeqCst), 0);
}

/// Port of `TestConvertMessages_ReasoningReplay`
/// (reasoning_replay_test.go): 3 subcases — Chat Completions reasoning
/// replay defaults on and `provider_opts.replay_reasoning: false` turns it
/// off. Go asserts on marshaled JSON; RU pattern-matches the typed
/// `ChatMessage` instead.
#[test]
fn convert_messages_reasoning_replay() {
    for (provider_opts, want_sent) in [
        (json!({}), true),
        (json!({"replay_reasoning": false}), false),
        (json!({"replay_reasoning": true}), true),
    ] {
        let client = Client {
            cfg: Config::new(
                ModelConfig {
                    provider: "dmr".into(),
                    model: "ai/qwen3".into(),
                    provider_opts: provider_opts
                        .as_object()
                        .unwrap()
                        .iter()
                        .map(|(k, v)| (k.clone(), v.clone()))
                        .collect(),
                    ..Default::default()
                },
                options::apply(&[]),
                Arc::new(environment::OsEnvProvider),
                "",
            ),
            http: HttpClient::new(),
            engine: String::new(),
            attachment_caps: modelinfo::caps_with(false, false, false, false),
        };

        let converted = client.convert_messages(&[
            Message::user("weather?"),
            Message {
                role: MessageRole::Assistant,
                content: "checking".into(),
                reasoning_content: "I should call the weather tool".into(),
                tool_calls: vec![ToolCall {
                    id: "c1".into(),
                    function: FunctionCall {
                        name: "weather".into(),
                        arguments: "{}".into(),
                    },
                    ..Default::default()
                }],
                ..Default::default()
            },
        ]);

        let assistant = converted
            .iter()
            .find_map(|m| match m {
                oaistream::types::ChatMessage::Assistant(a) => Some(a),
                _ => None,
            })
            .expect("assistant turn must survive conversion");

        if want_sent {
            assert_eq!(
                assistant.reasoning_content.as_deref(),
                Some("I should call the weather tool"),
                "reasoning replay must be on for {provider_opts}"
            );
        } else {
            assert!(
                assistant.reasoning_content.is_none(),
                "reasoning must not be replayed for {provider_opts}"
            );
        }
        assert_eq!(assistant.tool_calls.len(), 1);
    }
}

/// Port of `TestParseDMRProviderOptsAttachmentCaps`
/// (attachments_test.go): 5 subcases — `supports_images`/`supports_pdf`
/// parse from bool and string forms; invalid values are rejected. Written
/// here rather than in `configure::tests` because the Go home is
/// attachments_test.go (client-domain, parse-level half).
#[test]
fn parse_dmr_provider_opts_attachment_caps() {
    // unset defaults to text-only
    let res = parse_dmr_provider_opts("llama.cpp", Some(&ModelConfig::default())).unwrap();
    assert!(!res.supports_images);
    assert!(!res.supports_pdf);

    // bool values
    let cfg = ModelConfig {
        provider_opts: opts(&[("supports_images", json!(true)), ("supports_pdf", json!(false))]),
        ..Default::default()
    };
    let res = parse_dmr_provider_opts("llama.cpp", Some(&cfg)).unwrap();
    assert!(res.supports_images);
    assert!(!res.supports_pdf);

    // string values parse
    let cfg = ModelConfig {
        provider_opts: opts(&[("supports_images", json!("true")), ("supports_pdf", json!("1"))]),
        ..Default::default()
    };
    let res = parse_dmr_provider_opts("llama.cpp", Some(&cfg)).unwrap();
    assert!(res.supports_images);
    assert!(res.supports_pdf);

    // invalid string rejected
    let cfg = ModelConfig {
        provider_opts: opts(&[("supports_images", json!("yes-please"))]),
        ..Default::default()
    };
    let err = parse_dmr_provider_opts("llama.cpp", Some(&cfg)).unwrap_err();
    assert!(err.to_string().contains("supports_images"), "got {err}");

    // invalid type rejected
    let cfg = ModelConfig {
        provider_opts: opts(&[("supports_pdf", json!(3))]),
        ..Default::default()
    };
    let err = parse_dmr_provider_opts("llama.cpp", Some(&cfg)).unwrap_err();
    assert!(err.to_string().contains("supports_pdf"), "got {err}");
}

/// Port of `TestNewClientAppliesHTTPTransportWrapperInDirectMode`
/// (wrap_transport_test.go): a registered transport wrapper must see
/// direct-mode DMR requests. Go's `dmrRoundTripperFunc` → RU `Middleware`.
#[tokio::test]
async fn new_client_applies_http_transport_wrapper_in_direct_mode() {
    use futures::StreamExt;

    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/engines/v1/chat/completions"))
        .respond_with(
            ResponseTemplate::new(200)
                .insert_header("content-type", "text/event-stream")
                .set_body_string(
                    "data: {\"choices\":[{\"index\":0,\"delta\":{\"content\":\"ok\"}}]}\n\ndata: [DONE]\n\n",
                ),
        )
        .mount(&server)
        .await;
    // Client::new configures the model before first use.
    Mock::given(method("POST"))
        .and(path("/engines/_configure"))
        .respond_with(ResponseTemplate::new(202).set_body_string("{}"))
        .mount(&server)
        .await;

    let wrapper = Arc::new(PassCountMiddleware::default());
    let mut cfg = ModelConfig::new("dmr", "ai/qwen3");
    cfg.base_url = format!("{}/engines/v1/", server.uri());
    let client = Client::new(
        &Context::background(),
        cfg,
        Arc::new(environment::OsEnvProvider),
        vec![options::with_http_transport_wrapper(wrapper.clone())],
    )
    .await
    .unwrap();

    let stream = client
        .create_chat_completion_stream(&Context::background(), &[Message::user("hello")], &[])
        .await
        .unwrap();
    let _chunks: Vec<_> = stream.collect().await;

    assert!(
        wrapper.0.load(Ordering::SeqCst) >= 1,
        "direct-mode DMR requests must pass through the registered transport wrapper"
    );
}

/// Go's `captureConfigureBody` (context_window_model_test.go): starts
/// `NewClient` against a fake runner and returns the body of the
/// `_configure` request it sends, which is what reconfigures the engine.
/// The fake answers 200 — RU's `configure_model` requires 202, so the
/// configure call fails and is swallowed at debug level, exactly as Go's
/// `NewClient` tolerates; the captured body is still the reconfiguration
/// payload.
async fn capture_configure_body(cfg: ModelConfig) -> String {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/engines/_configure"))
        .respond_with(ResponseTemplate::new(200).set_body_string("{}"))
        .mount(&server)
        .await;

    let mut cfg = cfg;
    cfg.base_url = format!("{}/engines/v1/", server.uri());
    Client::new(
        &Context::background(),
        cfg,
        Arc::new(environment::OsEnvProvider),
        vec![],
    )
    .await
    .expect("NewClient should succeed");

    let reqs = server.received_requests().await.unwrap();
    let req = reqs
        .iter()
        .find(|r| r.url.path() == "/engines/_configure")
        .expect("NewClient should have sent the _configure request");
    String::from_utf8(req.body.clone()).expect("configure body is UTF-8")
}

/// Port of `TestModelLevelContextWindowDoesNotReconfigureEngine`
/// (context_window_model_test.go): the model-level `context_window` never
/// reaches the engine configuration; only `provider_opts.context_size` does.
#[tokio::test]
async fn model_level_context_window_does_not_reconfigure_engine() {
    let body = capture_configure_body(ModelConfig {
        provider: "dmr".into(),
        model: "ai/qwen3".into(),
        context_window: Some(32_768),
        ..Default::default()
    })
    .await;
    assert!(
        !body.contains("context-size"),
        "model-level context_window must not configure the engine"
    );
    assert!(!body.contains("32768"));
}

/// Port of `TestProviderOptsContextSizeStillConfiguresEngine`
/// (context_window_model_test.go): `provider_opts.context_size` is still
/// sent to `_configure`.
#[tokio::test]
async fn provider_opts_context_size_still_configures_engine() {
    let body = capture_configure_body(ModelConfig {
        provider: "dmr".into(),
        model: "ai/qwen3".into(),
        provider_opts: opts(&[("context_size", json!(8192))]),
        ..Default::default()
    })
    .await;
    let parsed: Value = serde_json::from_str(&body).unwrap();
    assert_eq!(parsed["context-size"], json!(8192));
}
