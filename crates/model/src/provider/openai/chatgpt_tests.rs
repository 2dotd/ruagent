//! Ports of the ChatGPT Codex auth tests (`chatgpt_test.go`, 12 funcs).
//!
//! The tests drive the wired `Client::new` ChatGPT branch, Responses policy,
//! HTTP middleware, WebSocket header injector, stored-token policy, and the
//! OpenAI-catalog image-only capability alias. The overload test lives in
//! `chatgpt_overload_tests.rs`, matching Go's separate file. Four additional
//! edge-case tests remain at the bottom.

use super::chatgpt::{
    apply_chatgpt_responses_policy, chatgpt_auth_middleware, chatgpt_token_source_with_stored,
    extract_system_instructions, uses_custom_chatgpt_token_key, ChatGPTHeaderInjector,
    StoredTokenSource, CHATGPT_BETA_HEADER, CHATGPT_DEFAULT_INSTRUCTIONS, CHATGPT_WS_BETA_HEADER,
};
use super::client::Client;
use crate::config::environment::{self, MapEnvProvider};
use crate::config::{CapabilitiesConfig, ModelConfig, ModelConfigExt};
use crate::httpclient::{HttpClient, RetryPolicy};
use crate::modelsdev::{new_id, Modalities, Model, Store};
use crate::provider::catalog;
use crate::provider::options::{self, TokenSource};
use ruagent_core::chat::{
    Document, DocumentSource, Message, MessagePart, MessagePartType, MessageRole,
};
use ruagent_core::tools::ToolCall;
use ruagent_core::Context;
use ruagent_platform::chatgpt::{BASE_URL, ORIGINATOR, TOKEN_ENV_VAR};
use serde_json::{json, Map, Value};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, OnceLock};
use wiremock::matchers::{method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

/// Go `chatgptTestToken`: an unsigned JWT carrying the ChatGPT account
/// claim, the shape the injector parses the account id from.
fn chatgpt_test_token(account_id: &str) -> String {
    use base64::Engine as _;
    let header =
        base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(r#"{"alg":"none","typ":"JWT"}"#);
    let payload = base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(
        serde_json::to_vec(&json!({
            "https://api.openai.com/auth": {"chatgpt_account_id": account_id},
        }))
        .unwrap(),
    );
    format!("{header}.{payload}.sig")
}

fn map_env(pairs: &[(&str, &str)]) -> Arc<dyn environment::Provider> {
    Arc::new(MapEnvProvider::new(pairs.iter().map(|(k, v)| (*k, *v))))
}

fn credentials_lock() -> &'static tokio::sync::Mutex<()> {
    static LOCK: OnceLock<tokio::sync::Mutex<()>> = OnceLock::new();
    LOCK.get_or_init(|| tokio::sync::Mutex::new(()))
}

fn static_token_source(token: &str) -> TokenSource {
    let token = token.to_string();
    Arc::new(move |ctx: &Context| {
        let _ = ctx;
        let token = token.clone();
        Box::pin(async move { Ok::<String, String>(token) })
    })
}

/// Stored-login fallback serving a fixed token (Go's credentials file).
fn ok_stored(token: &str) -> StoredTokenSource {
    let token = token.to_string();
    Arc::new(move |ctx: &Context| {
        let _ = ctx;
        let token = token.clone();
        Box::pin(async move { Ok::<String, String>(token) })
    })
}

/// Stored-login fallback serving `tokens` in order and repeating the last —
/// Go's mid-session `/login` replacing the credentials file.
fn sequential_stored(tokens: Vec<String>) -> StoredTokenSource {
    let index = Arc::new(AtomicUsize::new(0));
    Arc::new(move |ctx: &Context| {
        let _ = ctx;
        let index = index.clone();
        let tokens = tokens.clone();
        Box::pin(async move {
            let n = index.fetch_add(1, Ordering::SeqCst);
            Ok(tokens[n.min(tokens.len() - 1)].clone())
        })
    })
}

/// Case-insensitive lookup over the WebSocket header-list shape.
fn header<'a>(headers: &'a [(String, String)], name: &str) -> Option<&'a str> {
    headers
        .iter()
        .find(|(k, _)| k.eq_ignore_ascii_case(name))
        .map(|(_, v)| v.as_str())
}

/// Builds a ChatGPT Responses body through the production client and policy.
async fn chatgpt_policy_body(
    messages: &[Message],
    configure: impl FnOnce(&mut ModelConfig),
) -> Map<String, Value> {
    let mut cfg = ModelConfig::new("chatgpt", "gpt-5.2");
    cfg.base_url = BASE_URL.into();
    cfg.token_key = TOKEN_ENV_VAR.into();
    configure(&mut cfg);
    let client = Client::new(
        &Context::background(),
        cfg,
        map_env(&[(TOKEN_ENV_VAR, &chatgpt_test_token("acc_body"))]),
        vec![],
    )
    .await
    .expect("chatgpt client constructs");
    let body = client
        .build_responses_request(&Context::background(), messages, &[])
        .expect("responses body builds");
    let Value::Object(map) = body else {
        panic!("expected an object body");
    };
    map
}

/// Go `TestChatGPTRequestShapeAndHeaders`.
///
/// Adapted: the end-to-end half (fake Codex backend + `NewClient`) waits on
/// the `Client::new` chatgpt branch. The body half runs through the real
/// request builder + policy, the header half through the injector and the
/// auth middleware over a wiremock round trip — what the pending wiring puts
/// on the wire per request. The `/responses` path assertion belongs to the
/// already-ported `uses_responses_api` dispatch (chatgpt short-circuit).
#[tokio::test]
async fn chatgpt_request_shape_and_headers() {
    let body = chatgpt_policy_body(
        &[
            Message::system("You are a pirate."),
            Message::system("Answer briefly."),
            Message::user("hi"),
        ],
        |cfg| {
            cfg.temperature = Some(0.5);
            cfg.max_tokens = Some(32_000);
        },
    )
    .await;

    assert_eq!(
        body["store"],
        json!(false),
        "the backend requires store=false"
    );
    assert_eq!(
        body["instructions"],
        json!("You are a pirate.\n\nAnswer briefly."),
        "system messages move into instructions"
    );
    assert!(
        body.get("temperature").is_none(),
        "sampling params are dropped"
    );
    assert!(
        body.get("max_output_tokens").is_none(),
        "output caps are dropped"
    );
    assert_eq!(
        body["reasoning"]["summary"],
        json!("auto"),
        "reasoning summaries must use the auto granularity"
    );

    let input = body["input"].as_array().expect("input array");
    assert!(!input.is_empty());
    for item in input {
        assert_ne!(
            item["role"],
            json!("system"),
            "no system message remains in the input"
        );
    }

    let token = chatgpt_test_token("acc_123");
    let injector = ChatGPTHeaderInjector::new(static_token_source(&token));

    // WebSocket handshake shape.
    let mut headers = Vec::new();
    injector
        .apply(&Context::background(), &mut headers, CHATGPT_BETA_HEADER)
        .await
        .unwrap();
    assert_eq!(
        header(&headers, "Authorization").unwrap(),
        format!("Bearer {token}")
    );
    assert_eq!(header(&headers, "chatgpt-account-id").unwrap(), "acc_123");
    assert_eq!(
        header(&headers, "OpenAI-Beta").unwrap(),
        CHATGPT_BETA_HEADER,
        "responses=experimental"
    );
    assert_eq!(header(&headers, "originator").unwrap(), ORIGINATOR);
    let session_id = header(&headers, "session_id").unwrap().to_string();
    assert!(!session_id.is_empty());

    // HTTP middleware shape, on the wire.
    let srv = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/responses"))
        .respond_with(ResponseTemplate::new(200))
        .mount(&srv)
        .await;
    let http =
        HttpClient::new().with_middleware(Arc::new(chatgpt_auth_middleware(Arc::new(injector))));
    let req = http
        .inner()
        .post(format!("{}/responses", srv.uri()))
        .body("{}")
        .build()
        .unwrap();
    http.send(&Context::background(), req, RetryPolicy::none())
        .await
        .unwrap();
    let got = srv.received_requests().await.unwrap().pop().unwrap();
    let wire = &got.headers;
    assert_eq!(
        wire.get("authorization").unwrap(),
        format!("Bearer {token}").as_str()
    );
    assert_eq!(wire.get("chatgpt-account-id").unwrap(), "acc_123");
    assert_eq!(wire.get("openai-beta").unwrap(), CHATGPT_BETA_HEADER);
    assert_eq!(wire.get("originator").unwrap(), ORIGINATOR);
    assert_eq!(wire.get("session_id").unwrap(), session_id.as_str());
}

/// Go `TestChatGPTIgnoresExplicitChatCompletionsAPIType`.
#[tokio::test]
async fn chatgpt_ignores_explicit_chatcompletions_api_type() {
    let mut cfg = ModelConfig::new("chatgpt", "gpt-5.2");
    cfg.base_url = BASE_URL.into();
    cfg.token_key = TOKEN_ENV_VAR.into();
    cfg.provider_opts
        .insert("api_type".into(), json!("openai_chatcompletions"));
    let client = Client::new(
        &Context::background(),
        cfg,
        map_env(&[(TOKEN_ENV_VAR, &chatgpt_test_token("acc_1"))]),
        vec![],
    )
    .await
    .unwrap();
    assert!(client.uses_responses_api());
}

/// Go `TestChatGPTDefaultInstructionsWhenNoSystemMessage`.
#[tokio::test]
async fn chatgpt_default_instructions_when_no_system_message() {
    let body = chatgpt_policy_body(&[Message::user("hi")], |_| {}).await;
    assert_eq!(body["instructions"], json!(CHATGPT_DEFAULT_INSTRUCTIONS));
}

/// Go `TestChatGPTKeepsToolCallItemsInInput`.
#[tokio::test]
async fn chatgpt_keeps_tool_call_items_in_input() {
    let mut assistant = Message::assistant("");
    assistant.tool_calls = vec![ToolCall::function("call_1", "shell", r#"{"cmd":"ls"}"#)];

    // A full agent turn: system + user + assistant tool call + tool result.
    let body = chatgpt_policy_body(
        &[
            Message::system("You are an agent."),
            Message::user("list files"),
            assistant,
            Message {
                role: MessageRole::Tool,
                tool_call_id: "call_1".to_owned(),
                content: "README.md".to_owned(),
                ..Default::default()
            },
        ],
        |_| {},
    )
    .await;

    assert_eq!(body["instructions"], json!("You are an agent."));

    let input = body["input"].as_array().expect("input array");
    let mut types = Vec::new();
    for item in input {
        if let Some(typ) = item["type"].as_str() {
            types.push(typ.to_string());
        }
        assert_ne!(
            item["role"],
            json!("system"),
            "no system message remains in the input"
        );
    }
    // The tool-call exchange must survive the instructions extraction: the
    // backend rejects an orphaned function_call/function_call_output pair.
    assert!(types.contains(&"function_call".to_string()));
    assert!(types.contains(&"function_call_output".to_string()));
}

/// Go `TestChatGPTNotSignedInFailsFastWithGuidance`.
#[tokio::test]
async fn chatgpt_not_signed_in_fails_fast_with_guidance() {
    let _guard = credentials_lock().lock().await;
    let dir = tempfile::tempdir().unwrap();
    let restore =
        ruagent_platform::chatgpt::set_credentials_path_for_tests(dir.path().join("missing.json"));
    let cfg = ModelConfig::new("chatgpt", "gpt-5.2");
    let err = Client::new(&Context::background(), cfg, map_env(&[]), vec![])
        .await
        .unwrap_err();
    restore();
    let message = err.to_string();
    assert!(message.contains("docker agent setup"), "{message}");
    assert!(message.contains(TOKEN_ENV_VAR), "{message}");
}

/// Go `TestDeferredChatGPTAuthSuggestsInteractiveLogin`.
#[tokio::test]
async fn deferred_chatgpt_auth_suggests_interactive_login() {
    let _guard = credentials_lock().lock().await;
    let dir = tempfile::tempdir().unwrap();
    let restore =
        ruagent_platform::chatgpt::set_credentials_path_for_tests(dir.path().join("missing.json"));
    let client = Client::new(
        &Context::background(),
        ModelConfig::new("chatgpt", "gpt-5.2"),
        map_env(&[]),
        vec![options::with_deferred_chatgpt_auth()],
    )
    .await
    .expect("deferred trusted auth does not probe at construction");
    let err = match client
        .create_response_stream(&Context::background(), &[Message::user("hi")], &[])
        .await
    {
        Ok(_) => panic!("missing deferred credential must fail before sending"),
        Err(err) => err,
    };
    restore();
    let message = err.to_string();
    assert!(message.contains("/login"), "{message}");
    assert!(message.contains("docker agent setup"), "{message}");
}

/// Go `TestChatGPTCustomEndpointRequiresExplicitCredentials`.
///
/// Adapted: Go drives `NewClient` against a fake backend with a chain env
/// (explicit map + ChatGPT login source); here the trust computation is
/// pinned as a pure check and the token source carries the policy. Go's
/// `WithoutChatGPTLogin` stripping and chain env have no mirror-env
/// counterpart (deviation 1 in `super`): a disallowed stored login simply
/// never resolves.
#[tokio::test]
async fn chatgpt_custom_endpoint_requires_explicit_credentials() {
    // Go's allowStored computation (client.go:84-86), pinned at its inputs.
    assert!(!catalog::is_chatgpt_login_endpoint(
        "https://example.invalid"
    ));
    assert!(catalog::is_chatgpt_login_endpoint(BASE_URL));

    // A custom endpoint never consults the stored login, even when it would
    // succeed: only the explicit token (or the guidance error) comes out.
    // Go also asserts the deferred variant fails the same way — with
    // allow_stored=false the construction probe runs regardless.
    let source =
        chatgpt_token_source_with_stored(map_env(&[]), "", true, false, ok_stored("stored-login"));
    let err = (source)(&Context::background()).await.unwrap_err();
    assert!(err.contains("set CHATGPT_OAUTH_TOKEN explicitly"), "{err}");
    assert!(err.contains(TOKEN_ENV_VAR), "{err}");

    // An explicit token wins and reaches both transports.
    let source = chatgpt_token_source_with_stored(
        map_env(&[(TOKEN_ENV_VAR, "explicit-token")]),
        "",
        true,
        false,
        ok_stored("stored-login"),
    );
    assert_eq!(
        (source)(&Context::background()).await.unwrap(),
        "explicit-token"
    );
    let injector = ChatGPTHeaderInjector::new(source);
    let mut headers = Vec::new();
    injector
        .apply(&Context::background(), &mut headers, CHATGPT_BETA_HEADER)
        .await
        .unwrap();
    assert_eq!(
        header(&headers, "Authorization").unwrap(),
        "Bearer explicit-token"
    );

    // Removing the explicit token fails the next resolution — and with it
    // the WebSocket handshake headers (Go asserts the same for the stream
    // and for `buildWSHeaderFn`, while the previous request's captured
    // headers stay intact).
    let source =
        chatgpt_token_source_with_stored(map_env(&[]), "", true, false, ok_stored("stored-login"));
    let injector = ChatGPTHeaderInjector::new(source);
    let mut headers = Vec::new();
    let err = injector
        .apply(&Context::background(), &mut headers, CHATGPT_BETA_HEADER)
        .await
        .unwrap_err();
    assert!(err.contains(TOKEN_ENV_VAR), "{err}");
}

/// Go `TestChatGPTFallsBackToStoredLogin`.
///
/// Adapted: Go swaps the credentials file via `SetCredentialsPathForTests`;
/// the stored-login fallback is injected instead (deviation 2). The env
/// provider knows nothing about the token: the client falls back to the
/// stored login (embedders without the chatgpt-login source).
#[tokio::test]
async fn chatgpt_falls_back_to_stored_login() {
    let token = chatgpt_test_token("acc_stored");
    let source = chatgpt_token_source_with_stored(map_env(&[]), "", true, true, ok_stored(&token));
    assert_eq!(
        (source.clone())(&Context::background()).await.unwrap(),
        token
    );

    let injector = ChatGPTHeaderInjector::new(source);
    let mut headers = Vec::new();
    injector
        .apply(&Context::background(), &mut headers, CHATGPT_BETA_HEADER)
        .await
        .unwrap();
    assert_eq!(
        header(&headers, "Authorization").unwrap(),
        format!("Bearer {token}")
    );
    assert_eq!(
        header(&headers, "chatgpt-account-id").unwrap(),
        "acc_stored"
    );
}

/// Go `TestChatGPTImageInputFromOpenAICatalog` (three subcases).
#[tokio::test]
async fn chatgpt_image_input_from_openai_catalog() {
    let store = Arc::new(Store::new().with_model(
        new_id("openai", "gpt-6.1-sol"),
        Model {
            modalities: Modalities {
                input: vec![
                    "text".into(),
                    "image".into(),
                    "pdf".into(),
                    "audio".into(),
                    "video".into(),
                ],
                ..Default::default()
            },
            ..Default::default()
        },
    ));
    for (name, override_caps, want_image) in [
        ("no override", None, true),
        (
            "explicit image true",
            Some(CapabilitiesConfig {
                image: true,
                ..Default::default()
            }),
            true,
        ),
        (
            "explicit image false",
            Some(CapabilitiesConfig::default()),
            false,
        ),
    ] {
        let mut cfg = ModelConfig::new("chatgpt", "gpt-6.1-sol");
        cfg.base_url = BASE_URL.into();
        cfg.token_key = TOKEN_ENV_VAR.into();
        cfg.capabilities = override_caps;
        let client = Client::new(
            &Context::background(),
            cfg,
            map_env(&[(TOKEN_ENV_VAR, &chatgpt_test_token("acc_images"))]),
            vec![options::with_models_dev_store(store.clone())],
        )
        .await
        .unwrap();
        let document = |name: &str, mime_type: &str, data: &[u8]| MessagePart {
            kind: Some(MessagePartType::Document),
            text: String::new(),
            image_url: None,
            file: None,
            document: Some(Document {
                name: name.into(),
                mime_type: mime_type.into(),
                source: DocumentSource {
                    inline_data: data.to_vec(),
                    ..Default::default()
                },
                ..Default::default()
            }),
        };
        let image = document("screenshot.png", "image/png", &[1, 2, 3]);
        let pdf = document("report.pdf", "application/pdf", b"%PDF");
        let text = MessagePart {
            kind: Some(MessagePartType::Text),
            text: "describe this image".into(),
            image_url: None,
            file: None,
            document: None,
        };
        let messages = vec![
            Message {
                role: MessageRole::User,
                multi_content: vec![text, image.clone(), pdf.clone()],
                ..Default::default()
            },
            Message {
                role: MessageRole::Assistant,
                tool_calls: vec![ToolCall::function("call_image", "screenshot", "{}")],
                ..Default::default()
            },
            Message {
                role: MessageRole::Tool,
                tool_call_id: "call_image".into(),
                content: "screenshot captured".into(),
                multi_content: vec![image, pdf],
                ..Default::default()
            },
        ];
        let body = client
            .build_responses_request(&Context::background(), &messages, &[])
            .unwrap();
        let input = body["input"].as_array().unwrap();
        assert_eq!(input.len(), 3, "{name}");
        assert_eq!(input[0]["role"], "user", "{name}");
        assert_eq!(input[1]["type"], "function_call", "{name}");
        assert_eq!(input[2]["type"], "function_call_output", "{name}");
        assert_eq!(input[2]["call_id"], "call_image", "{name}");
        if want_image {
            let output = input[2]["output"].as_array().unwrap();
            assert_eq!(output.len(), 2, "{name}");
            assert_eq!(output[0]["text"], "screenshot captured", "{name}");
        } else {
            assert_eq!(input[2]["output"], "screenshot captured", "{name}");
        }
        let mut images = 0;
        for item in input {
            let parts = if item["type"] == "function_call_output" {
                item["output"].as_array()
            } else {
                item["content"].as_array()
            };
            for part in parts.into_iter().flatten() {
                assert_ne!(part["type"], "input_file", "{name}: PDFs stay disabled");
                if part["type"] == "input_image" {
                    assert_eq!(part["image_url"], "data:image/png;base64,AQID", "{name}");
                    images += 1;
                }
            }
        }
        assert_eq!(images, if want_image { 2 } else { 0 }, "{name}");
    }
}

/// Go `TestChatGPTReLoginTakesEffectOnNextRequest`.
#[tokio::test]
async fn chatgpt_relogin_takes_effect_on_next_request() {
    let token1 = chatgpt_test_token("acc_first");
    let token2 = chatgpt_test_token("acc_second");
    let injector = ChatGPTHeaderInjector::new(chatgpt_token_source_with_stored(
        map_env(&[]),
        "",
        true,
        true,
        sequential_stored(vec![token1.clone(), token2.clone()]),
    ));

    let mut first = Vec::new();
    injector
        .apply(&Context::background(), &mut first, CHATGPT_BETA_HEADER)
        .await
        .unwrap();
    assert_eq!(
        header(&first, "Authorization").unwrap(),
        format!("Bearer {token1}")
    );
    assert_eq!(header(&first, "chatgpt-account-id").unwrap(), "acc_first");

    // Simulate mid-session /login replacing the stored credentials; the
    // existing client picks up the replacement on the next request, and the
    // memoized account id follows the new token.
    let mut second = Vec::new();
    injector
        .apply(&Context::background(), &mut second, CHATGPT_BETA_HEADER)
        .await
        .unwrap();
    assert_eq!(
        header(&second, "Authorization").unwrap(),
        format!("Bearer {token2}")
    );
    assert_eq!(header(&second, "chatgpt-account-id").unwrap(), "acc_second");
}

/// Go `TestChatGPTReLoginTakesEffectOverWebSocket`.
///
/// Adapted: the pool reuse/redial half is `buildWSHeaderFn` wiring (pending);
/// the pool mechanics live in `ws/tests.rs`. The handshake headers asserted
/// here are exactly what the pending chatgpt branch puts on the wire: Codex
/// WS beta, originator, a session id stable across requests, and fresh
/// Authorization/account-id after a re-login.
#[tokio::test]
async fn chatgpt_relogin_takes_effect_over_websocket() {
    let token1 = chatgpt_test_token("acc_ws_first");
    let token2 = chatgpt_test_token("acc_ws_second");
    // Request 1 opens on the first login; the file is replaced before the
    // next resolution (Go's request 2 reuses the pooled connection without
    // a new handshake, so it gets no headers of its own here).
    let injector = ChatGPTHeaderInjector::new(chatgpt_token_source_with_stored(
        map_env(&[]),
        "",
        true,
        true,
        sequential_stored(vec![token1.clone(), token2.clone()]),
    ));

    // Request 1 opens the WebSocket with account 1's token and Codex headers.
    let mut first = Vec::new();
    injector
        .apply(&Context::background(), &mut first, CHATGPT_WS_BETA_HEADER)
        .await
        .unwrap();
    assert_eq!(
        header(&first, "Authorization").unwrap(),
        format!("Bearer {token1}")
    );
    assert_eq!(
        header(&first, "chatgpt-account-id").unwrap(),
        "acc_ws_first"
    );
    assert_eq!(
        header(&first, "OpenAI-Beta").unwrap(),
        CHATGPT_WS_BETA_HEADER,
        "responses_websockets=2026-02-06"
    );
    assert_eq!(header(&first, "originator").unwrap(), ORIGINATOR);
    let session_id = header(&first, "session_id").unwrap().to_string();
    assert!(!session_id.is_empty());

    // Request 3 must redial with account 2 after the re-login, keeping the
    // same session id (Go also asserts the pooled reuse between 1 and 2).
    let mut third = Vec::new();
    injector
        .apply(&Context::background(), &mut third, CHATGPT_WS_BETA_HEADER)
        .await
        .unwrap();
    assert_eq!(
        header(&third, "Authorization").unwrap(),
        format!("Bearer {token2}")
    );
    assert_eq!(
        header(&third, "chatgpt-account-id").unwrap(),
        "acc_ws_second"
    );
    assert_eq!(
        header(&third, "OpenAI-Beta").unwrap(),
        CHATGPT_WS_BETA_HEADER
    );
    assert_eq!(header(&third, "originator").unwrap(), ORIGINATOR);
    assert_eq!(header(&third, "session_id").unwrap(), session_id);

    // An explicit provider_opts.http_headers override for OpenAI-Beta still
    // wins on the WebSocket handshake; Authorization is always replaced.
    let mut override_headers = vec![("OpenAI-Beta".to_string(), "custom-ws-beta".to_string())];
    injector
        .apply(
            &Context::background(),
            &mut override_headers,
            CHATGPT_WS_BETA_HEADER,
        )
        .await
        .unwrap();
    assert_eq!(
        header(&override_headers, "OpenAI-Beta").unwrap(),
        "custom-ws-beta"
    );
    assert_eq!(
        header(&override_headers, "Authorization").unwrap(),
        format!("Bearer {token2}")
    );
}

/// Go `TestDeferredChatGPTAuthNeverUsesStoredLoginForExplicitKey`.
///
/// Adapted: Go stores `{"access_token":"stored-login"}` and points the env
/// chain at it; the injected fallback stands in for that file. The
/// construction-probe halves (deferred vs not) are pending `Client::new`
/// wiring; the token-source policy is the same in both.
#[tokio::test]
async fn deferred_chatgpt_auth_never_uses_stored_login_for_explicit_key() {
    assert!(!uses_custom_chatgpt_token_key(TOKEN_ENV_VAR));
    assert!(uses_custom_chatgpt_token_key("CUSTOM_TOKEN"));

    // Untrusted endpoint + explicit key: the stored login is never consulted.
    let source = chatgpt_token_source_with_stored(
        map_env(&[]),
        "CUSTOM_TOKEN",
        true,
        false,
        ok_stored("stored-login"),
    );
    let err = (source)(&Context::background()).await.unwrap_err();
    assert!(err.contains("set CUSTOM_TOKEN"), "{err}");

    // Trusted endpoint + built-in key: the stored login is used. Go
    // additionally checks the custom key on the trusted endpoint with the
    // construction probe deferred — the stored fallback is key-agnostic
    // there (interactive login off, client.go:84-86).
    let source = chatgpt_token_source_with_stored(
        map_env(&[]),
        "CUSTOM_TOKEN",
        false,
        true,
        ok_stored("stored-login"),
    );
    assert_eq!(
        (source)(&Context::background()).await.unwrap(),
        "stored-login"
    );

    let source =
        chatgpt_token_source_with_stored(map_env(&[]), "", true, true, ok_stored("stored-login"));
    assert_eq!(
        (source)(&Context::background()).await.unwrap(),
        "stored-login"
    );
}

// --- Edge cases Go's suite does not cover ---

/// Go `extractSystemInstructions` trims each part and drops whitespace-only
/// text, while still removing every system item from the input; non-text
/// parts of a system message contribute nothing (Go: `OfInputText == nil`).
#[test]
fn extract_system_instructions_edge_cases() {
    // No `input` at all: nothing to extract, the body is untouched.
    let mut body = json!({"model": "gpt-5.2"});
    assert_eq!(
        extract_system_instructions(body.as_object_mut().unwrap()),
        ""
    );
    assert!(body.get("model").is_some());

    let mut body = json!({
        "input": [
            {"role": "system", "content": "plain string content"},
            {"role": "system", "content": [{"type": "input_text", "text": "   "}]},
            {"role": "system", "content": [
                {"type": "input_text", "text": "be brief"},
                {"type": "input_image", "image_url": "https://x/y.png"}
            ]},
            {"type": "message", "role": "user", "content": [{"type": "input_text", "text": "hi"}]}
        ]
    });
    assert_eq!(
        extract_system_instructions(body.as_object_mut().unwrap()),
        "be brief"
    );
    let input = body["input"].as_array().unwrap();
    assert_eq!(input.len(), 1, "every system item is removed");
    assert_eq!(input[0]["role"], json!("user"));
}

/// Go `applyChatGPTResponsesPolicy` on the edges: an empty body still gets
/// the defaults, an existing `instructions` is overwritten, `reasoning`
/// without a summary is left alone (no "auto" invented), and each dropped
/// sampling key goes independently.
#[test]
fn policy_edge_cases() {
    let mut body = Map::new();
    apply_chatgpt_responses_policy(&mut body);
    assert_eq!(body["store"], json!(false));
    assert_eq!(body["instructions"], json!(CHATGPT_DEFAULT_INSTRUCTIONS));
    assert!(body.get("reasoning").is_none(), "no reasoning key invented");

    let mut body = json!({
        "instructions": "stale",
        "input": [{"role": "system", "content": [{"type": "input_text", "text": "fresh"}]}]
    });
    apply_chatgpt_responses_policy(body.as_object_mut().unwrap());
    assert_eq!(body["instructions"], json!("fresh"), "extraction wins");

    let mut body = json!({"reasoning": {"effort": "high"}});
    apply_chatgpt_responses_policy(body.as_object_mut().unwrap());
    assert_eq!(body["reasoning"]["effort"], json!("high"));
    assert!(body["reasoning"].get("summary").is_none());

    let mut body = json!({"reasoning": {"summary": null}});
    apply_chatgpt_responses_policy(body.as_object_mut().unwrap());
    assert!(body["reasoning"]["summary"].is_null(), "null stays null");

    let mut body = json!({"reasoning": {"summary": "detailed"}});
    apply_chatgpt_responses_policy(body.as_object_mut().unwrap());
    assert_eq!(body["reasoning"]["summary"], json!("auto"));

    let mut body = json!({"top_p": 0.9});
    apply_chatgpt_responses_policy(body.as_object_mut().unwrap());
    assert!(body.get("top_p").is_none(), "top_p alone is dropped");
}

/// Go `chatgptTokenSource`'s `strings.TrimSpace(token) != ""` guard: a
/// whitespace-only env token counts as absent and falls through to the
/// stored login.
#[tokio::test]
async fn whitespace_env_token_falls_back_to_stored_login() {
    let source = chatgpt_token_source_with_stored(
        map_env(&[(TOKEN_ENV_VAR, "   ")]),
        "",
        false,
        true,
        ok_stored("stored-login"),
    );
    assert_eq!(
        (source)(&Context::background()).await.unwrap(),
        "stored-login"
    );
}

/// Go `usesCustomChatGPTTokenKey("")`: the empty key is the built-in default
/// (`cmp.Or` fills `TokenEnvVar`), not a custom one.
#[test]
fn empty_token_key_is_not_custom() {
    assert!(!uses_custom_chatgpt_token_key(""));
}
