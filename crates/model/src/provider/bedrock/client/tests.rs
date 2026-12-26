//! Port of `bedrock/client_test.go` and `bedrock/title_retry_test.go`.
//!
//! Wire-level tests intercept at the middleware layer where Go intercepts at
//! the RoundTripper: [`Capture`] mirrors Go's `roundTripperFunc` — it records
//! the request and returns a canned response without touching the network.
//!
//! Deviations (see docs/port/model.md for the full ledger):
//! - Go `getProviderOpt[T]` is bedrock-local; strings go through `opt_string`,
//!   integers through `providerutil::get_provider_opt_int64`.
//! - Log-assertion tests (content-capture-off, coerced-token-budget warning)
//!   are N/A: the repo has no log-capture helper.
//! - `TestInterleavedThinkingEnabled_NilProviderOpts` merges into the NotSet
//!   case: a BTreeMap is never nil.

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Mutex;

use async_trait::async_trait;
use base64::Engine as _;
use pretty_assertions::assert_eq;
use ruagent_core::chat::{MessageImageUrl, MessagePart, MessagePartType};
use ruagent_core::tools::ToolCall;
use ruagent_platform::modelsdev::Id;
use serde_json::{json, Value};

use super::super::awsconfig::opt_string;
use super::super::convert::{convert_assistant_content, convert_image_url};
use super::super::types::{
    ContentBlock, ConversationRole, ConverseMessage, ImageFormat, SystemBlock,
};
use super::*;
use crate::config::environment::MapEnvProvider;
use crate::config::ModelConfigExt;
use crate::httpclient::{HttpResult, Middleware, Next};
use crate::provider::catalog;

/// Go `roundTripperFunc`: intercept the request at the transport, record what
/// the Go tests asserted on, and return a canned response without network.
struct Capture {
    attempts: AtomicUsize,
    captured: Mutex<Option<Captured>>,
    status: u16,
    body: Vec<u8>,
}

/// What the transport saw — the Rust equivalent of Go's `*http.Request`
/// fields the tests read.
struct Captured {
    host: String,
    path: String,
    authorization: String,
    x_amz_date: String,
    body: Vec<u8>,
}

impl Capture {
    fn new(status: u16, body: &str) -> Self {
        Self {
            attempts: AtomicUsize::new(0),
            captured: Mutex::new(None),
            status,
            body: body.as_bytes().to_vec(),
        }
    }

    fn take(&self) -> Captured {
        self.captured
            .lock()
            .unwrap()
            .take()
            .expect("request must reach the transport")
    }

    fn attempts(&self) -> usize {
        self.attempts.load(Ordering::SeqCst)
    }
}

#[async_trait]
impl Middleware for Capture {
    async fn handle(&self, _ctx: &Context, req: reqwest::Request, _next: Next<'_>) -> HttpResult {
        self.attempts.fetch_add(1, Ordering::SeqCst);
        let body = req
            .body()
            .and_then(|b| b.as_bytes())
            .map(<[u8]>::to_vec)
            .unwrap_or_default();
        *self.captured.lock().unwrap() = Some(Captured {
            host: req.url().host_str().unwrap_or_default().to_owned(),
            path: req.url().path().to_owned(),
            authorization: header_of(&req, "authorization"),
            x_amz_date: header_of(&req, "x-amz-date"),
            body,
        });
        let resp = http::Response::builder()
            .status(self.status)
            .header(http::header::CONTENT_TYPE, "application/json")
            .body(self.body.clone())
            .expect("canned response");
        Ok(reqwest::Response::from(resp))
    }
}

fn header_of(req: &reqwest::Request, name: &str) -> String {
    req.headers()
        .get(name)
        .and_then(|v| v.to_str().ok())
        .unwrap_or_default()
        .to_owned()
}

fn env(pairs: &[(&str, &str)]) -> Arc<MapEnvProvider> {
    Arc::new(MapEnvProvider::new(pairs.iter().copied()))
}

fn no_env() -> Arc<MapEnvProvider> {
    Arc::new(MapEnvProvider::new(std::iter::empty::<(&str, &str)>()))
}

/// Go `bedrockThinkingClient`: max_tokens 64000 plus the given budget.
fn thinking_client(model: &str, budget: Option<ThinkingBudget>) -> Client {
    let mut cfg = ModelConfig::new("amazon-bedrock", model);
    cfg.max_tokens = Some(64000);
    cfg.thinking_budget = budget;
    Client::bare(cfg, options::apply(&[]))
}

/// A client whose outermost transport middleware is `capture` — the Rust
/// stand-in for Go `options.WithHTTPTransportWrapper`.
async fn wire_client(
    cfg: ModelConfig,
    env_pairs: &[(&str, &str)],
    capture: Arc<Capture>,
    extra: Vec<Opt>,
) -> Client {
    let mut opts = vec![options::with_http_transport_wrapper(capture)];
    opts.extend(extra);
    Client::new(&Context::background(), cfg, env(env_pairs), opts)
        .await
        .expect("client construction")
}

async fn stream_error(client: &Client, messages: &[Message]) -> Error {
    match client
        .create_chat_completion_stream(&Context::background(), messages, &[])
        .await
    {
        Ok(_) => panic!("expected a stream error"),
        Err(err) => err,
    }
}

/// Go `convertMessages(ctx, msgs, id, store, nil, caching, false)`:
/// client_test.go never enables `thinks`; the empty store is `None` here.
fn convert(msgs: &[Message], caching: bool) -> (Vec<ConverseMessage>, Vec<SystemBlock>) {
    convert_messages(msgs, &Id::default(), None, None, caching, false)
}

fn text_part(text: &str) -> MessagePart {
    MessagePart {
        kind: Some(MessagePartType::Text),
        text: text.into(),
        image_url: None,
        file: None,
        document: None,
    }
}

fn image_url(url: &str) -> MessageImageUrl {
    MessageImageUrl {
        url: url.into(),
        detail: None,
    }
}

fn test_tool(description: &str) -> Tool {
    Tool {
        name: "test_tool".into(),
        description: description.into(),
        parameters: json!({
            "type": "object",
            "properties": {"arg1": {"type": "string"}},
        }),
        ..Default::default()
    }
}

fn tool_result_id(block: &ContentBlock) -> &str {
    match block {
        ContentBlock::ToolResult(tr) => &tr.tool_use_id,
        other => panic!("expected tool result, got {other:?}"),
    }
}

// ---------------------------------------------------------------------------
// Go TestConvertMessages_* (convert layer, exercised through the client tests)
// ---------------------------------------------------------------------------

// Go TestConvertMessages_UserText.
#[test]
fn convert_messages_user_text() {
    let msgs = vec![Message::user("Hello, world!")];

    let (bedrock_msgs, system) = convert(&msgs, false);

    assert_eq!(bedrock_msgs.len(), 1);
    assert!(system.is_empty());
    assert_eq!(bedrock_msgs[0].role, ConversationRole::User);
    assert_eq!(
        bedrock_msgs[0].content,
        vec![ContentBlock::Text("Hello, world!".into())]
    );
}

// Go TestConvertMessages_SystemExtraction.
#[test]
fn convert_messages_system_extraction() {
    let msgs = vec![Message::system("Be helpful"), Message::user("Hi")];

    let (bedrock_msgs, system) = convert(&msgs, false);

    assert_eq!(bedrock_msgs.len(), 1); // Only user message
    assert_eq!(system, vec![SystemBlock::Text("Be helpful".into())]); // System extracted
}

// Go TestConvertMessages_AssistantWithToolCalls.
#[test]
fn convert_messages_assistant_with_tool_calls() {
    let mut msg = Message::assistant("");
    msg.tool_calls.push(ToolCall::function(
        "tool-1",
        "get_weather",
        r#"{"location":"NYC"}"#,
    ));

    let (bedrock_msgs, _) = convert(&[msg], false);

    assert_eq!(bedrock_msgs.len(), 1);
    assert_eq!(bedrock_msgs[0].content.len(), 1);

    // Verify tool use block
    match &bedrock_msgs[0].content[0] {
        ContentBlock::ToolUse { id, name, input } => {
            assert_eq!(id, "tool-1");
            assert_eq!(name, "get_weather");
            assert_eq!(input, &json!({"location": "NYC"}));
        }
        other => panic!("expected tool use block, got {other:?}"),
    }
}

// Go TestConvertMessages_ToolResult.
#[test]
fn convert_messages_tool_result() {
    let msgs = vec![Message::tool_result("tool-1", "Weather is sunny", false)];

    let (bedrock_msgs, _) = convert(&msgs, false);

    assert_eq!(bedrock_msgs.len(), 1);
    assert_eq!(bedrock_msgs[0].role, ConversationRole::User);

    // Verify tool result block
    assert_eq!(tool_result_id(&bedrock_msgs[0].content[0]), "tool-1");
}

// Go TestConvertMessages_EmptyContent. Whitespace-only messages are filtered
// by the session layer before they reach the provider; the converter passes
// them through as-is (empty content blocks).
#[test]
fn convert_messages_empty_content() {
    let msgs = vec![Message::user(""), Message::user("   ")];

    let (bedrock_msgs, _) = convert(&msgs, false);
    // Both messages produce user turns with empty or whitespace content.
    assert_eq!(bedrock_msgs.len(), 2);
}

// Go TestConvertMessages_MultiContent.
#[test]
fn convert_messages_multi_content() {
    let mut msg = Message::user("");
    msg.multi_content = vec![text_part("First part"), text_part("Second part")];

    let (bedrock_msgs, _) = convert(&[msg], false);

    assert_eq!(bedrock_msgs.len(), 1);
    assert_eq!(bedrock_msgs[0].content.len(), 2);
}

// Go TestConvertMessages_ConsecutiveToolResults.
#[test]
fn convert_messages_consecutive_tool_results() {
    // Simulates assistant calling multiple tools and getting multiple results
    let mut assistant = Message::assistant("");
    assistant.tool_calls = vec![
        ToolCall::function("tool-1", "action1", "{}"),
        ToolCall::function("tool-2", "action2", "{}"),
    ];
    let msgs = vec![
        Message::user("Do two things"),
        assistant,
        Message::tool_result("tool-1", "Result 1", false),
        Message::tool_result("tool-2", "Result 2", false),
        Message::user("Continue"),
    ];

    let (bedrock_msgs, _) = convert(&msgs, false);

    // Expect: user, assistant, user (grouped tool results), user
    assert_eq!(bedrock_msgs.len(), 4);

    // First message: user text
    assert_eq!(bedrock_msgs[0].role, ConversationRole::User);

    // Second message: assistant with tool calls
    assert_eq!(bedrock_msgs[1].role, ConversationRole::Assistant);
    assert_eq!(bedrock_msgs[1].content.len(), 2); // Two tool use blocks

    // Third message: user with GROUPED tool results (critical fix!)
    assert_eq!(bedrock_msgs[2].role, ConversationRole::User);
    assert_eq!(bedrock_msgs[2].content.len(), 2); // Both tool results in single message
    assert_eq!(tool_result_id(&bedrock_msgs[2].content[0]), "tool-1");
    assert_eq!(tool_result_id(&bedrock_msgs[2].content[1]), "tool-2");

    // Fourth message: user text
    assert_eq!(bedrock_msgs[3].role, ConversationRole::User);
}

// ---------------------------------------------------------------------------
// Go TestConvertToolConfig*
// ---------------------------------------------------------------------------

// Go TestConvertToolConfig.
#[test]
fn convert_tool_config_spec() {
    let tools = vec![test_tool("A test tool")];

    let config = convert_tool_config(&tools, false).expect("tool config");

    let tools_arr = config["tools"].as_array().expect("tools array");
    assert_eq!(tools_arr.len(), 1);
    assert_eq!(tools_arr[0]["toolSpec"]["name"], json!("test_tool"));
    assert_eq!(
        tools_arr[0]["toolSpec"]["description"],
        json!("A test tool")
    );
}

// Go TestConvertToolConfig_Empty (nil and empty slice are both `&[]` here).
#[test]
fn convert_tool_config_empty() {
    assert!(convert_tool_config(&[], false).is_none());
}

// Go TestConvertToolConfig_WithCaching.
#[test]
fn convert_tool_config_with_caching() {
    let tools = vec![test_tool("A test tool")];

    let config = convert_tool_config(&tools, true).expect("tool config");

    let tools_arr = config["tools"].as_array().expect("tools array");
    assert_eq!(tools_arr.len(), 2); // tool spec + cache point
                                    // Last tool should be cache point
    assert_eq!(tools_arr[1], json!({"cachePoint": {"type": "default"}}));
}

// Go TestConvertToolConfig_WithoutCaching.
#[test]
fn convert_tool_config_without_caching() {
    let tools = vec![test_tool("A test tool")];

    let config = convert_tool_config(&tools, false).expect("tool config");

    let tools_arr = config["tools"].as_array().expect("tools array");
    assert_eq!(tools_arr.len(), 1); // just tool spec, no cache point
}

// ---------------------------------------------------------------------------
// Go TestGetProviderOpt* (adapted: opt_string + providerutil integer getter)
// ---------------------------------------------------------------------------

// Go TestGetProviderOpt.
#[test]
fn get_provider_opt() {
    let mut cfg = ModelConfig::new("amazon-bedrock", "anthropic.claude-v2");
    cfg.provider_opts = serde_json::from_value(json!({
        "region": "us-west-2",
        "role_arn": "arn:aws:iam::123:role/Test",
        "number": 42,
    }))
    .unwrap();

    assert_eq!(opt_string(&cfg, "region"), "us-west-2");
    assert_eq!(opt_string(&cfg, "nonexistent"), "");
    assert_eq!(
        opt_string(&ModelConfig::new("amazon-bedrock", "m"), "region"),
        ""
    );
    assert_eq!(
        providerutil::get_provider_opt_int64(&cfg.provider_opts, "number"),
        Some(42)
    );
}

// Go TestGetProviderOpt_TypeMismatch — wrong types return zero values.
#[test]
fn get_provider_opt_type_mismatch() {
    let mut cfg = ModelConfig::new("amazon-bedrock", "anthropic.claude-v2");
    cfg.provider_opts = serde_json::from_value(json!({
        "region": "us-west-2", // string
        "number": 42,          // int
        "float": 2.5,           // float
        "bool": true,          // bool
    }))
    .unwrap();

    // string as int → none (Go: zero)
    assert_eq!(
        providerutil::get_provider_opt_int64(&cfg.provider_opts, "region"),
        None
    );
    // int as string → empty
    assert_eq!(opt_string(&cfg, "number"), "");
    // bool as string → empty
    assert_eq!(opt_string(&cfg, "bool"), "");
}

// ---------------------------------------------------------------------------
// Go TestConvertImageURL_*
// ---------------------------------------------------------------------------

// Go TestConvertImageURL_NonDataURL.
#[test]
fn convert_image_url_non_data_url() {
    assert!(convert_image_url(&image_url("https://example.com/image.png")).is_none());
}

// Go TestConvertImageURL_InvalidDataURLFormat (missing comma separator).
#[test]
fn convert_image_url_invalid_data_url_format() {
    assert!(convert_image_url(&image_url("data:image/pngbase64invaliddata")).is_none());
}

// Go TestConvertImageURL_InvalidBase64.
#[test]
fn convert_image_url_invalid_base64() {
    assert!(convert_image_url(&image_url("data:image/png;base64,not-valid-base64!!!")).is_none());
}

// Go TestConvertImageURL_AllFormats.
#[test]
fn convert_image_url_all_formats() {
    let valid = base64::engine::general_purpose::STANDARD.encode("fake image data");

    let cases = [
        ("JPEG", "image/jpeg", ImageFormat::Jpeg),
        ("PNG", "image/png", ImageFormat::Png),
        ("GIF", "image/gif", ImageFormat::Gif),
        ("WebP", "image/webp", ImageFormat::Webp),
        ("Unknown defaults to JPEG", "image/bmp", ImageFormat::Jpeg),
    ];

    for (name, mime, want) in cases {
        let result = convert_image_url(&image_url(&format!("data:{mime};base64,{valid}")))
            .unwrap_or_else(|| panic!("{name}"));
        match result {
            ContentBlock::Image { format, .. } => assert_eq!(format, want, "{name}"),
            other => panic!("{name}: expected image block, got {other:?}"),
        }
    }
}

// Go TestConvertImageURL_ValidImage.
#[test]
fn convert_image_url_valid_image() {
    let image_data: Vec<u8> = vec![0x89, 0x50, 0x4E, 0x47]; // PNG magic bytes
    let valid = base64::engine::general_purpose::STANDARD.encode(&image_data);

    let result = convert_image_url(&image_url(&format!("data:image/png;base64,{valid}")))
        .expect("image block");
    match result {
        ContentBlock::Image { format, bytes } => {
            assert_eq!(format, ImageFormat::Png);
            assert_eq!(bytes, image_data);
        }
        other => panic!("expected image block, got {other:?}"),
    }
}

// ---------------------------------------------------------------------------
// Go TestNewClient_* validation
// ---------------------------------------------------------------------------

// Go TestNewClient_WrongProvider.
#[tokio::test]
async fn new_client_wrong_provider() {
    let cfg = ModelConfig::new("openai", "gpt-4");
    let err = Client::new(&Context::background(), cfg, no_env(), vec![])
        .await
        .unwrap_err();
    assert!(
        err.to_string()
            .contains("model type must be 'amazon-bedrock'"),
        "{err}"
    );
}

// The bearer token replaces SigV4: the header is set and no signature is
// computed. Intercepted at the transport.
//
// Go TestNewClient_BearerTokenRequest.
#[tokio::test]
async fn new_client_bearer_token_request() {
    let capture = Arc::new(Capture::new(403, r#"{"message":"denied"}"#));
    let mut cfg = ModelConfig::new("amazon-bedrock", "anthropic.claude-v2");
    cfg.token_key = "BEDROCK_TOKEN".into();
    cfg.provider_opts = serde_json::from_value(json!({"region": "eu-west-1"})).unwrap();
    let client = wire_client(
        cfg,
        &[("BEDROCK_TOKEN", "test-api-key-12345")],
        capture.clone(),
        vec![],
    )
    .await;

    let err = stream_error(&client, &[Message::user("hi")]).await;
    match err {
        Error::Status { status, .. } => assert_eq!(status, 403),
        other => panic!("expected a status error, got {other:?}"),
    }

    let got = capture.take();
    assert_eq!(got.host, "bedrock-runtime.eu-west-1.amazonaws.com");
    assert_eq!(got.path, "/model/anthropic.claude-v2/converse-stream");
    assert_eq!(got.authorization, "Bearer test-api-key-12345");
    assert!(got.x_amz_date.is_empty(), "no SigV4 signing");
}

// Go TestNewClient_EndpointResolution.
#[tokio::test]
async fn new_client_endpoint_resolution() {
    let catalog_default = catalog::lookup("amazon-bedrock").base_url;
    let cases = [
        (
            "catalog default",
            catalog_default.as_str(),
            "",
            "bedrock-runtime.eu-west-1.amazonaws.com",
        ),
        (
            "custom base URL",
            "https://custom.example",
            "",
            "custom.example",
        ),
        (
            "endpoint option wins",
            "https://custom.example",
            "https://vpc.example",
            "vpc.example",
        ),
    ];
    for (name, base_url, endpoint_url, want_host) in cases {
        let capture = Arc::new(Capture::new(403, r#"{"message":"denied"}"#));
        let mut cfg = ModelConfig::new("amazon-bedrock", "anthropic.claude-v2");
        cfg.base_url = base_url.into();
        cfg.provider_opts = serde_json::from_value(json!({
            "region": "eu-west-1",
            "endpoint_url": endpoint_url,
        }))
        .unwrap();
        let client = wire_client(
            cfg,
            &[("AWS_BEARER_TOKEN_BEDROCK", "test-token")],
            capture.clone(),
            vec![],
        )
        .await;

        stream_error(&client, &[Message::user("hi")]).await;
        let got = capture.take();
        assert_eq!(got.host, want_host, "{name}");
    }
}

// Go TestNewClient_WithBearerToken.
#[tokio::test]
async fn new_client_with_bearer_token() {
    let mut cfg = ModelConfig::new("amazon-bedrock", "anthropic.claude-v2");
    cfg.token_key = "MY_BEDROCK_TOKEN".into();
    cfg.provider_opts = serde_json::from_value(json!({"region": "us-east-1"})).unwrap();

    Client::new(
        &Context::background(),
        cfg,
        env(&[("MY_BEDROCK_TOKEN", "test-bearer-token")]),
        vec![],
    )
    .await
    .expect("client construction");
}

// Go TestNewClient_WithBearerTokenFromEnv.
#[tokio::test]
async fn new_client_with_bearer_token_from_env() {
    let mut cfg = ModelConfig::new("amazon-bedrock", "anthropic.claude-v2");
    cfg.provider_opts = serde_json::from_value(json!({"region": "us-east-1"})).unwrap();

    Client::new(
        &Context::background(),
        cfg,
        env(&[("AWS_BEARER_TOKEN_BEDROCK", "env-bearer-token")]),
        vec![],
    )
    .await
    .expect("client construction");
}

// Go TestNewClient_RefusesMythos5.
#[tokio::test]
async fn new_client_refuses_mythos5() {
    let env_pairs = [
        ("AWS_BEARER_TOKEN_BEDROCK", "token"),
        ("AWS_REGION", "us-east-1"),
    ];

    let err = Client::new(
        &Context::background(),
        ModelConfig::new("amazon-bedrock", "us.anthropic.claude-mythos-5"),
        env(&env_pairs),
        vec![],
    )
    .await
    .unwrap_err();
    // Go EqualError on the raw message; Error::Provider carries it verbatim
    // (Display adds a "provider: " prefix in Rust).
    match err {
        Error::Provider(msg) => assert_eq!(
            msg,
            "amazon-bedrock: model \"us.anthropic.claude-mythos-5\" is only available on Bedrock Mantle, which docker-agent does not support"
        ),
        other => panic!("expected a provider error, got {other:?}"),
    }

    Client::new(
        &Context::background(),
        ModelConfig::new("amazon-bedrock", "anthropic.claude-mythos-5-1"),
        env(&env_pairs),
        vec![],
    )
    .await
    .expect("mythos-5-1 is not mantle-only");
}

// Go TestNewClient_RejectsFallbacks.
#[tokio::test]
async fn new_client_rejects_fallbacks() {
    let env_pairs = [
        ("AWS_BEARER_TOKEN_BEDROCK", "token"),
        ("AWS_REGION", "us-east-1"),
    ];
    for fallbacks in [json!("default"), json!(["anthropic.claude-sonnet-4-6"])] {
        let mut cfg = ModelConfig::new("amazon-bedrock", "anthropic.claude-opus-4-8");
        cfg.provider_opts.insert("fallbacks".into(), fallbacks);
        let err = Client::new(&Context::background(), cfg, env(&env_pairs), vec![])
            .await
            .unwrap_err();
        assert!(err.to_string().contains("requires the Claude API"), "{err}");
    }

    // An empty list is no fallback.
    let mut cfg = ModelConfig::new("amazon-bedrock", "anthropic.claude-opus-4-8");
    cfg.provider_opts.insert("fallbacks".into(), json!([]));
    Client::new(&Context::background(), cfg, env(&env_pairs), vec![])
        .await
        .expect("an empty list is no fallback");
}

// Go TestNewClient_ThinkingPrefixMismatchValidation.
#[tokio::test]
async fn new_client_thinking_prefix_mismatch_validation() {
    let env_pairs = [
        ("AWS_BEARER_TOKEN_BEDROCK", "token"),
        ("AWS_REGION", "us-east-1"),
    ];
    for value in [json!("invalid"), json!(""), json!(42), Value::Null] {
        let mut cfg = ModelConfig::new("amazon-bedrock", "anthropic.claude-fable-5-2");
        cfg.provider_opts
            .insert("thinking_prefix_mismatch".into(), value);
        let err = Client::new(&Context::background(), cfg, env(&env_pairs), vec![])
            .await
            .unwrap_err();
        assert!(
            err.to_string()
                .contains("thinking_prefix_mismatch must be error or drop_block"),
            "{err}"
        );
    }
    for value in ["error", "drop_block"] {
        let mut cfg = ModelConfig::new("amazon-bedrock", "anthropic.claude-fable-5-2");
        cfg.provider_opts
            .insert("thinking_prefix_mismatch".into(), json!(value));
        Client::new(&Context::background(), cfg, env(&env_pairs), vec![])
            .await
            .expect("valid thinking_prefix_mismatch");
    }
}

// ---------------------------------------------------------------------------
// Go TestBuildAdditionalModelRequestFields_*
// ---------------------------------------------------------------------------

// Go TestBuildAdditionalModelRequestFields_Enabled.
#[test]
fn build_additional_model_request_fields_enabled() {
    let client = thinking_client(
        "global.anthropic.claude-sonnet-4-6",
        Some(ThinkingBudget::tokens(16384)),
    );

    assert!(
        client.build_additional_model_request_fields().is_some(),
        "expected document for valid thinking_budget"
    );
}

// Go TestBuildAdditionalModelRequestFields_Nil.
#[test]
fn build_additional_model_request_fields_nil() {
    let client = thinking_client("global.anthropic.claude-sonnet-4-6", None);

    assert!(
        client.build_additional_model_request_fields().is_none(),
        "expected None when ThinkingBudget is None"
    );
}

// Go TestBuildAdditionalModelRequestFields_BelowMinimum.
#[test]
fn build_additional_model_request_fields_below_minimum() {
    let client = thinking_client(
        "global.anthropic.claude-sonnet-4-6",
        Some(ThinkingBudget::tokens(500)), // Below 1024 minimum
    );

    assert!(
        client.build_additional_model_request_fields().is_none(),
        "expected None when ThinkingBudget.tokens < 1024"
    );
}

// Go TestBuildAdditionalModelRequestFields_ExceedsMaxTokens.
#[test]
fn build_additional_model_request_fields_exceeds_max_tokens() {
    let mut cfg = ModelConfig::new("amazon-bedrock", "global.anthropic.claude-sonnet-4-6");
    cfg.max_tokens = Some(32000);
    cfg.thinking_budget = Some(ThinkingBudget::tokens(64000)); // Exceeds max_tokens
    let client = Client::bare(cfg, options::apply(&[]));

    assert!(
        client.build_additional_model_request_fields().is_none(),
        "expected None when ThinkingBudget.tokens >= MaxTokens"
    );
}

// Go TestBuildAdditionalModelRequestFields_NoMaxTokensSet — when MaxTokens is
// None, we shouldn't validate against it.
#[test]
fn build_additional_model_request_fields_no_max_tokens_set() {
    let mut cfg = ModelConfig::new("amazon-bedrock", "global.anthropic.claude-sonnet-4-6");
    cfg.thinking_budget = Some(ThinkingBudget::tokens(16384));
    let client = Client::bare(cfg, options::apply(&[]));

    assert!(
        client.build_additional_model_request_fields().is_some(),
        "expected document when MaxTokens is None"
    );
}

// Go TestBuildAdditionalModelRequestFields_Adaptive.
#[test]
fn build_additional_model_request_fields_adaptive() {
    let cases = [
        (
            "explicit adaptive defaults to high",
            "global.anthropic.claude-opus-4-8-20260601-v1:0",
            ThinkingBudget::effort("adaptive"),
            "high",
        ),
        (
            "adaptive with explicit effort",
            "global.anthropic.claude-opus-4-8-20260601-v1:0",
            ThinkingBudget::effort("adaptive/low"),
            "low",
        ),
        (
            "token budget coerced on adaptive-only model",
            "global.anthropic.claude-opus-4-8-20260601-v1:0",
            ThinkingBudget::tokens(32768),
            "high",
        ),
        (
            "effort level coerced on adaptive-only model",
            "anthropic.claude-opus-4-6-v1:0",
            ThinkingBudget::effort("medium"),
            "medium",
        ),
        (
            "minimal maps to low on adaptive-only model",
            "global.anthropic.claude-opus-4-8",
            ThinkingBudget::effort("minimal"),
            "low",
        ),
        // Explicit adaptive is forwarded as-is even on models that still use
        // token-based thinking; Bedrock rejects it with a clear API error
        // instead of silently dropping it.
        (
            "explicit adaptive forwarded on token-thinking model",
            "global.anthropic.claude-sonnet-4-6",
            ThinkingBudget::effort("adaptive"),
            "high",
        ),
    ];

    for (name, model, budget, want_effort) in cases {
        let client = thinking_client(model, Some(budget));

        let result = client
            .build_additional_model_request_fields()
            .unwrap_or_else(|| panic!("{name}"));

        assert_eq!(result["thinking"], json!({"type": "adaptive"}), "{name}");
        assert_eq!(
            result["output_config"],
            json!({"effort": want_effort}),
            "{name}"
        );
        assert!(
            result.get("anthropic_beta").is_none(),
            "{name}: adaptive thinking needs no interleaved beta"
        );
        assert!(
            client.is_thinking_enabled(),
            "{name}: adaptive thinking must suppress temperature/top_p"
        );
    }
}

// Go TestBuildAdditionalModelRequestFields_EffortMapsToTokens — on models that
// still support token-based thinking, effort levels map to token budgets
// instead of adaptive thinking.
#[test]
fn build_additional_model_request_fields_effort_maps_to_tokens() {
    let client = thinking_client(
        "global.anthropic.claude-sonnet-4-6",
        Some(ThinkingBudget::effort("high")),
    );

    let result = client
        .build_additional_model_request_fields()
        .expect("fields");

    assert_eq!(
        result["thinking"],
        json!({"type": "enabled", "budget_tokens": 16384})
    );
    assert!(result.get("output_config").is_none());
}

// Go TestBuildAdditionalModelRequestFields_DisabledOnAdaptiveOnlyModel —
// disabled budgets must stay disabled, never coerced to adaptive.
#[test]
fn build_additional_model_request_fields_disabled_on_adaptive_only_model() {
    for (name, budget) in [
        ("zero tokens", ThinkingBudget::tokens(0)),
        ("none", ThinkingBudget::effort("none")),
    ] {
        let client = thinking_client("global.anthropic.claude-opus-4-8", Some(budget));

        assert!(
            client.build_additional_model_request_fields().is_none(),
            "{name}"
        );
        assert!(!client.is_thinking_enabled(), "{name}");
    }
}

// Go TestBuildAdditionalModelRequestFields_AdaptiveWithInterleavedThinking —
// interleaved_thinking is auto-enabled for Claude thinking budgets, but the
// token-thinking beta header must not leak into adaptive requests.
#[test]
fn build_additional_model_request_fields_adaptive_with_interleaved_thinking() {
    let mut client = thinking_client(
        "global.anthropic.claude-opus-4-8",
        Some(ThinkingBudget::effort("adaptive")),
    );
    client.cfg.model_config.provider_opts =
        serde_json::from_value(json!({"interleaved_thinking": true})).unwrap();

    let result = client
        .build_additional_model_request_fields()
        .expect("fields");

    assert_eq!(result["thinking"], json!({"type": "adaptive"}));
    assert!(result.get("anthropic_beta").is_none());
}

// Go TestBuildAdditionalModelRequestFields_TopKOnlyWithThinkingOff.
#[test]
fn build_additional_model_request_fields_top_k_only_with_thinking_off() {
    for (name, budget) in [
        ("thinking off", None),
        ("thinking on", Some(ThinkingBudget::tokens(16384))),
    ] {
        let thinking_on = budget.is_some();
        let mut client = thinking_client("global.anthropic.claude-sonnet-4-6", budget);
        client.cfg.model_config.provider_opts =
            serde_json::from_value(json!({"top_k": 5})).unwrap();

        let fields = client
            .build_additional_model_request_fields()
            .unwrap_or(Value::Null);
        if !thinking_on {
            assert_eq!(fields["top_k"], json!(5), "{name}");
        } else {
            assert!(fields.get("thinking").is_some(), "{name}");
            assert!(fields.get("top_k").is_none(), "{name}");
        }
    }
}

// Go TestBuildAdditionalModelRequestFields_WithInterleavedThinking.
#[test]
fn build_additional_model_request_fields_with_interleaved_thinking() {
    let mut cfg = ModelConfig::new("amazon-bedrock", "anthropic.claude-sonnet-4-20250514-v1:0");
    cfg.max_tokens = Some(64000);
    cfg.thinking_budget = Some(ThinkingBudget::tokens(16384));
    cfg.provider_opts = serde_json::from_value(json!({"interleaved_thinking": true})).unwrap();
    let client = Client::bare(cfg, options::apply(&[]));

    let result = client
        .build_additional_model_request_fields()
        .expect("document for valid thinking_budget with interleaved thinking");
    // Go could not inspect the lazy document; the Rust fields are inspectable,
    // so the beta presence is asserted (a strict strengthening).
    assert_eq!(
        result["anthropic_beta"],
        json!(["interleaved-thinking-2025-05-14"])
    );
}

// Go TestBuildAdditionalModelRequestFields_WithoutInterleavedThinking —
// backward compatibility: basic thinking still works. (Go only asserts the
// document exists; the unset option defaults to true, keeping the beta.)
#[test]
fn build_additional_model_request_fields_without_interleaved_thinking() {
    let client = thinking_client(
        "anthropic.claude-sonnet-4-20250514-v1:0",
        Some(ThinkingBudget::tokens(16384)),
    );

    assert!(
        client.build_additional_model_request_fields().is_some(),
        "expected document for valid thinking_budget"
    );
}

// ---------------------------------------------------------------------------
// Go TestBuildInferenceConfig_*
// ---------------------------------------------------------------------------

// Go TestBuildInferenceConfig_DisablesTempTopPWhenThinkingEnabled.
#[test]
fn build_inference_config_disables_temp_top_p_when_thinking_enabled() {
    let mut cfg = ModelConfig::new("amazon-bedrock", "global.anthropic.claude-sonnet-4-6");
    cfg.max_tokens = Some(64000);
    cfg.temperature = Some(0.7);
    cfg.top_p = Some(0.9);
    cfg.thinking_budget = Some(ThinkingBudget::tokens(16384)); // Valid thinking budget
    let client = Client::bare(cfg, options::apply(&[]));

    let inference = client.build_inference_config(true);
    assert!(
        inference.get("temperature").is_none(),
        "temperature should be absent when thinking is enabled"
    );
    assert!(
        inference.get("topP").is_none(),
        "topP should be absent when thinking is enabled"
    );
    assert_eq!(inference["maxTokens"], json!(64000));
}

// Go TestBuildInferenceConfig_SetsTempTopPWhenThinkingNotConfigured.
#[test]
fn build_inference_config_sets_temp_top_p_when_thinking_not_configured() {
    let mut cfg = ModelConfig::new("amazon-bedrock", "global.anthropic.claude-sonnet-4-6");
    cfg.max_tokens = Some(64000);
    cfg.temperature = Some(0.7);
    cfg.top_p = Some(0.9);
    // No ThinkingBudget set
    let client = Client::bare(cfg, options::apply(&[]));

    let inference = client.build_inference_config(false);
    assert_eq!(inference["temperature"], json!(0.7));
    assert_eq!(inference["topP"], json!(0.9));
}

// Go TestBuildInferenceConfig_SetsTempTopPWhenThinkingBudgetInvalid.
#[test]
fn build_inference_config_sets_temp_top_p_when_thinking_budget_invalid() {
    let mut cfg = ModelConfig::new("amazon-bedrock", "global.anthropic.claude-sonnet-4-6");
    cfg.max_tokens = Some(64000);
    cfg.temperature = Some(0.7);
    cfg.top_p = Some(0.9);
    cfg.thinking_budget = Some(ThinkingBudget::tokens(500)); // Below minimum - thinking won't be enabled
    let client = Client::bare(cfg, options::apply(&[]));

    // thinking not enabled (budget below minimum)
    let inference = client.build_inference_config(false);
    assert_eq!(inference["temperature"], json!(0.7));
    assert_eq!(inference["topP"], json!(0.9));
}

// ---------------------------------------------------------------------------
// Go TestInterleavedThinkingEnabled_*
// ---------------------------------------------------------------------------

// Go TestInterleavedThinkingEnabled_True.
#[test]
fn interleaved_thinking_enabled_true() {
    let mut cfg = ModelConfig::new("amazon-bedrock", "anthropic.claude-sonnet-4-20250514-v1:0");
    cfg.provider_opts = serde_json::from_value(json!({"interleaved_thinking": true})).unwrap();
    let client = Client::bare(cfg, options::apply(&[]));

    assert!(client.interleaved_thinking_enabled());
}

// Go TestInterleavedThinkingEnabled_False.
#[test]
fn interleaved_thinking_enabled_false() {
    let mut cfg = ModelConfig::new("amazon-bedrock", "anthropic.claude-sonnet-4-20250514-v1:0");
    cfg.provider_opts = serde_json::from_value(json!({"interleaved_thinking": false})).unwrap();
    let client = Client::bare(cfg, options::apply(&[]));

    assert!(!client.interleaved_thinking_enabled());
}

// Go TestInterleavedThinkingEnabled_NotSet, also covering the Go
// NilProviderOpts case: a BTreeMap is never nil.
#[test]
fn interleaved_thinking_enabled_not_set() {
    let client = thinking_client("anthropic.claude-sonnet-4-20250514-v1:0", None);

    assert!(client.interleaved_thinking_enabled());
}

// ---------------------------------------------------------------------------
// Go TestConvertAssistantContent_*
// ---------------------------------------------------------------------------

// Go TestConvertAssistantContent_WithThinkingBlocks.
#[test]
fn convert_assistant_content_with_thinking_blocks() {
    let mut msg = Message::assistant("Here's my answer");
    msg.reasoning_content = "Let me think about this...".into();
    msg.thinking_signature = "sig_abc123".into();

    let blocks = convert_assistant_content(&msg, false);

    // Should have thinking block first, then text block
    assert_eq!(blocks.len(), 2);
    assert_eq!(
        blocks[0],
        ContentBlock::ReasoningText {
            text: "Let me think about this...".into(),
            signature: "sig_abc123".into(),
        },
        "first block should be reasoning content"
    );
    assert_eq!(
        blocks[1],
        ContentBlock::Text("Here's my answer".into()),
        "second block should be text content"
    );
}

// Go TestConvertAssistantContent_WithoutThinkingBlocks.
#[test]
fn convert_assistant_content_without_thinking_blocks() {
    let msg = Message::assistant("Here's my answer");
    // No ReasoningContent or ThinkingSignature

    let blocks = convert_assistant_content(&msg, false);

    // Should only have text block
    assert_eq!(blocks, vec![ContentBlock::Text("Here's my answer".into())]);
}

// Go TestConvertAssistantContent_MissingSignature — when only reasoning
// content is present but no signature, the thinking block should NOT be
// included (signature required for multi-turn).
#[test]
fn convert_assistant_content_missing_signature() {
    let mut msg = Message::assistant("Here's my answer");
    msg.reasoning_content = "Let me think...".into();
    // ThinkingSignature missing

    let blocks = convert_assistant_content(&msg, false);

    // Should only have text block (no thinking block without signature)
    assert_eq!(blocks, vec![ContentBlock::Text("Here's my answer".into())]);
}

// Go TestConvertAssistantContent_SignedEmptyIsNotRedacted — without native
// blocks, a signature with no text is signed thinking whose display was
// omitted (the Claude 5 default), not redacted content.
#[test]
fn convert_assistant_content_signed_empty_is_not_redacted() {
    let mut msg = Message::assistant("Here's my answer");
    msg.thinking_signature = "sig_abc123".into();

    let blocks = convert_assistant_content(&msg, false);

    assert_eq!(blocks.len(), 2);
    assert_eq!(
        blocks[0],
        ContentBlock::ReasoningText {
            text: String::new(),
            signature: "sig_abc123".into(),
        },
        "signed-empty thinking replays as reasoning text"
    );
    assert_eq!(blocks[1], ContentBlock::Text("Here's my answer".into()));
}

// ---------------------------------------------------------------------------
// Go TestPromptCachingEnabled_*
// ---------------------------------------------------------------------------

fn caching_client(model: &str, supported: bool, disable: Option<Value>) -> Client {
    let mut cfg = ModelConfig::new("amazon-bedrock", model);
    if let Some(v) = disable {
        cfg.provider_opts.insert("disable_prompt_caching".into(), v);
    }
    let mut client = Client::bare(cfg, options::apply(&[]));
    // Go sets cachingSupported at init (models.dev cost probe); the Rust
    // Store has no Cost field, so tests set it directly.
    client.caching_supported = supported;
    client
}

// Go TestPromptCachingEnabled_SupportedModel.
#[test]
fn prompt_caching_enabled_supported_model() {
    let client = caching_client("anthropic.claude-3-5-sonnet-20241022-v2:0", true, None);

    assert!(client.prompt_caching_enabled());
}

// Go TestPromptCachingEnabled_UnsupportedModel.
#[test]
fn prompt_caching_enabled_unsupported_model() {
    let client = caching_client("meta.llama3-8b-instruct-v1:0", false, None);

    assert!(!client.prompt_caching_enabled());
}

// Go TestPromptCachingEnabled_Disabled — model supports it, user disabled.
#[test]
fn prompt_caching_enabled_disabled() {
    let client = caching_client(
        "anthropic.claude-3-5-sonnet-20241022-v2:0",
        true,
        Some(json!(true)),
    );

    assert!(!client.prompt_caching_enabled());
}

// Go TestPromptCachingEnabled_CachingNotSupported.
#[test]
fn prompt_caching_enabled_caching_not_supported() {
    let client = caching_client("anthropic.claude-3-5-sonnet-20241022-v2:0", false, None);

    assert!(!client.prompt_caching_enabled());
}

// Go TestPromptCachingEnabled_TypeMismatch — type mismatch returns zero value
// (false), so caching stays enabled.
#[test]
fn prompt_caching_enabled_type_mismatch() {
    let client = caching_client(
        "anthropic.claude-3-5-sonnet-20241022-v2:0",
        true,
        Some(json!("true")),
    );

    assert!(client.prompt_caching_enabled());
}

// ---------------------------------------------------------------------------
// Go TestConvertMessages_* (caching)
// ---------------------------------------------------------------------------

// Go TestConvertMessages_WithCaching.
#[test]
fn convert_messages_with_caching() {
    let msgs = vec![
        Message::system("You are helpful"),
        Message::user("Hello"),
        Message::assistant("Hi there"),
        Message::user("How are you?"),
    ];

    let (bedrock_msgs, system) = convert(&msgs, true);

    // System should have text block + cache point
    assert_eq!(system.len(), 2);
    assert_eq!(system[0], SystemBlock::Text("You are helpful".into()));
    assert_eq!(system[1], SystemBlock::CachePoint);

    // Last 2 messages should have cache points appended
    assert_eq!(bedrock_msgs.len(), 3);

    // Last message (user) should have cache point
    assert_eq!(bedrock_msgs[2].content.len(), 2); // text + cache point
    assert_eq!(bedrock_msgs[2].content[1], ContentBlock::CachePoint);

    // Second to last message (assistant) should have cache point
    assert_eq!(bedrock_msgs[1].content.len(), 2); // text + cache point
    assert_eq!(bedrock_msgs[1].content[1], ContentBlock::CachePoint);
}

// Go TestConvertMessages_WithoutCaching.
#[test]
fn convert_messages_without_caching() {
    let msgs = vec![Message::system("You are helpful"), Message::user("Hello")];

    let (bedrock_msgs, system) = convert(&msgs, false);

    // System should only have text block, no cache point
    assert_eq!(system.len(), 1);
    assert_eq!(system[0], SystemBlock::Text("You are helpful".into()));

    // Message should not have cache point
    assert_eq!(bedrock_msgs.len(), 1);
    assert_eq!(bedrock_msgs[0].content.len(), 1); // just text, no cache point
}

// Go TestConvertMessages_EmptyWithCaching.
#[test]
fn convert_messages_empty_with_caching() {
    let (bedrock_msgs, system) = convert(&[], true);

    assert!(bedrock_msgs.is_empty());
    assert!(system.is_empty());
}

// Go TestConvertMessages_SingleMessageWithCaching.
#[test]
fn convert_messages_single_message_with_caching() {
    let msgs = vec![Message::user("Hello")];

    let (bedrock_msgs, _) = convert(&msgs, true);

    assert_eq!(bedrock_msgs.len(), 1);
    // Single message should get a cache point appended
    assert_eq!(bedrock_msgs[0].content.len(), 2); // text + cache point
    assert_eq!(bedrock_msgs[0].content[1], ContentBlock::CachePoint);
}

// Go TestConvertMessages_MultiContentWithCaching.
#[test]
fn convert_messages_multi_content_with_caching() {
    let mut msg = Message::user("");
    msg.multi_content = vec![text_part("First part"), text_part("Second part")];

    let (bedrock_msgs, _) = convert(&[msg], true);

    assert_eq!(bedrock_msgs.len(), 1);
    // 2 text blocks + cache point = 3 content blocks
    assert_eq!(bedrock_msgs[0].content.len(), 3);
    assert_eq!(bedrock_msgs[0].content[2], ContentBlock::CachePoint);
}

// Go TestConvertMessages_ToolResultWithCaching.
#[test]
fn convert_messages_tool_result_with_caching() {
    let mut assistant = Message::assistant("");
    assistant
        .tool_calls
        .push(ToolCall::function("tool-1", "test", "{}"));
    let msgs = vec![
        Message::user("Call a tool"),
        assistant,
        Message::tool_result("tool-1", "Result", false),
    ];

    let (bedrock_msgs, _) = convert(&msgs, true);

    // Expect: user, assistant, user (tool result)
    assert_eq!(bedrock_msgs.len(), 3);

    // Last message (tool result as user) should have cache point
    let last = bedrock_msgs.last().unwrap();
    assert_eq!(
        last.content.last(),
        Some(&ContentBlock::CachePoint),
        "tool result message should have cache point"
    );

    // Second to last (assistant with tool call) should also have cache point
    let second_last = &bedrock_msgs[bedrock_msgs.len() - 2];
    assert_eq!(
        second_last.content.last(),
        Some(&ContentBlock::CachePoint),
        "assistant tool call message should have cache point"
    );
}

// ---------------------------------------------------------------------------
// Go TestBuildRequest_Claude5 + Claude 5 stream guards
// ---------------------------------------------------------------------------

// Go TestBuildRequest_Claude5.
#[test]
fn build_request_claude5() {
    let adaptive = json!({"type": "adaptive"});
    let bound =
        json!({"type": "adaptive", "block_binding": {"prefix_mismatch_behavior": "drop_block"}});
    let binding_beta = json!(["thinking-binding-controls-2026-08-01"]);
    let cases = [
        (
            "no budget uses binding",
            "us.anthropic.claude-sonnet-5-5-v1:0",
            None,
            Some(bound.clone()),
            None,
            true,
        ),
        (
            "effort is adaptive",
            "anthropic.claude-haiku-5-5",
            Some(ThinkingBudget::effort("high")),
            Some(bound.clone()),
            Some(json!({"effort": "high"})),
            true,
        ),
        (
            "token budget uses model default effort",
            "anthropic.claude-sonnet-5",
            Some(ThinkingBudget::tokens(16000)),
            Some(adaptive.clone()),
            None,
            false,
        ),
        (
            "none is disabled when supported",
            "anthropic.claude-sonnet-5",
            Some(ThinkingBudget::effort("none")),
            Some(json!({"type": "disabled"})),
            None,
            false,
        ),
        (
            "none falls back to adaptive low",
            "anthropic.claude-fable-5",
            Some(ThinkingBudget::effort("none")),
            Some(adaptive.clone()),
            Some(json!({"effort": "low"})),
            false,
        ),
        (
            "explicit adaptive keeps high",
            "anthropic.claude-mythos-5-1",
            Some(ThinkingBudget::effort("adaptive")),
            Some(adaptive.clone()),
            Some(json!({"effort": "high"})),
            false,
        ),
    ];
    for (name, model, budget, want_thinking, want_output, want_binding_beta) in cases {
        let mut client = thinking_client(model, budget);
        client.cfg.model_config.temperature = Some(0.2);
        client.cfg.model_config.top_p = Some(0.9);
        client.cfg.model_config.provider_opts =
            serde_json::from_value(json!({"top_k": 5})).unwrap();

        let fields = client
            .build_additional_model_request_fields()
            .unwrap_or(Value::Null);
        assert_eq!(fields.get("thinking"), want_thinking.as_ref(), "{name}");
        assert_eq!(fields.get("output_config"), want_output.as_ref(), "{name}");
        assert!(fields.get("top_k").is_none(), "{name}");
        if want_binding_beta {
            assert_eq!(fields["anthropic_beta"], binding_beta, "{name}");
        } else {
            assert!(fields.get("anthropic_beta").is_none(), "{name}");
        }

        let inference = client.build_inference_config(client.is_thinking_enabled());
        assert!(inference.get("temperature").is_none(), "{name}");
        assert!(inference.get("topP").is_none(), "{name}");
    }
}

// Go TestCreateChatCompletionStream_Claude5RejectsFinalAssistantPrefill.
#[tokio::test]
async fn converse_stream_claude5_rejects_final_assistant_prefill() {
    let client = thinking_client("us.anthropic.claude-opus-5-5", None);
    let err = stream_error(
        &client,
        &[Message::user("hello"), Message::assistant("Sure:")],
    )
    .await;
    assert!(
        err.to_string()
            .contains("does not accept a final assistant message"),
        "{err}"
    );
}

// Go TestBuildAdditionalModelRequestFields_Claude5NoThinkingOption — through
// the factory a configured none arrives as a nil budget plus WithNoThinking.
#[test]
fn build_additional_model_request_fields_claude5_no_thinking_option() {
    let mut sonnet_cfg = ModelConfig::new("amazon-bedrock", "anthropic.claude-sonnet-5");
    sonnet_cfg.max_tokens = Some(64000);
    let sonnet = Client::bare(sonnet_cfg, options::apply(&[options::with_no_thinking()]));
    let fields = sonnet
        .build_additional_model_request_fields()
        .expect("fields");
    assert_eq!(fields["thinking"], json!({"type": "disabled"}));

    let mut fable_cfg = ModelConfig::new("amazon-bedrock", "anthropic.claude-fable-5");
    fable_cfg.max_tokens = Some(64000);
    let fable = Client::bare(fable_cfg, options::apply(&[options::with_no_thinking()]));
    let fields = fable
        .build_additional_model_request_fields()
        .expect("fields");
    assert_eq!(fields["thinking"], json!({"type": "adaptive"}));
    assert_eq!(fields["output_config"], json!({"effort": "low"}));
}

// ---------------------------------------------------------------------------
// Go TestConverseStream_ThinkingBinding (wire)
// ---------------------------------------------------------------------------

// Go TestConverseStream_ThinkingBinding.
#[tokio::test]
async fn converse_stream_thinking_binding() {
    struct Case {
        name: &'static str,
        model: &'static str,
        budget: Option<ThinkingBudget>,
        option: &'static str,
        no_think: bool,
        thinking: Option<Value>,
        output: Option<Value>,
        beta: Option<Value>,
    }
    let binding_beta = json!(["thinking-binding-controls-2026-08-01"]);
    let cases = [
        Case {
            name: "fable default",
            model: "global.anthropic.claude-fable-5-2",
            budget: None,
            option: "",
            no_think: false,
            thinking: Some(
                json!({"type": "adaptive", "block_binding": {"prefix_mismatch_behavior": "drop_block"}}),
            ),
            output: None,
            beta: Some(binding_beta.clone()),
        },
        Case {
            name: "mythos explicit error",
            model: "us.anthropic.claude-mythos-5-2",
            budget: Some(ThinkingBudget::effort("high")),
            option: "error",
            no_think: false,
            thinking: Some(
                json!({"type": "adaptive", "block_binding": {"prefix_mismatch_behavior": "error"}}),
            ),
            output: Some(json!({"effort": "high"})),
            beta: Some(binding_beta.clone()),
        },
        Case {
            name: "older checking model explicit drop",
            model: "anthropic.claude-opus-5-5",
            budget: None,
            option: "drop_block",
            no_think: false,
            thinking: Some(
                json!({"type": "adaptive", "block_binding": {"prefix_mismatch_behavior": "drop_block"}}),
            ),
            output: None,
            beta: Some(binding_beta.clone()),
        },
        Case {
            name: "disabled budget",
            model: "anthropic.claude-haiku-5-5",
            budget: Some(ThinkingBudget::effort("none")),
            option: "",
            no_think: false,
            thinking: Some(json!({"type": "disabled"})),
            output: None,
            beta: None,
        },
        Case {
            name: "disabled option",
            model: "anthropic.claude-haiku-5-5",
            budget: None,
            option: "",
            no_think: true,
            thinking: Some(json!({"type": "disabled"})),
            output: None,
            beta: None,
        },
        Case {
            name: "required thinking cannot be disabled",
            model: "anthropic.claude-mythos-5-2",
            budget: None,
            option: "",
            no_think: true,
            thinking: Some(
                json!({"type": "adaptive", "block_binding": {"prefix_mismatch_behavior": "drop_block"}}),
            ),
            output: Some(json!({"effort": "low"})),
            beta: Some(binding_beta.clone()),
        },
        Case {
            name: "nonchecking registry model",
            model: "anthropic.claude-mythos-5-1",
            budget: None,
            option: "error",
            no_think: false,
            thinking: None,
            output: None,
            beta: None,
        },
        Case {
            name: "unlisted future model",
            model: "anthropic.claude-fable-5-3",
            budget: None,
            option: "error",
            no_think: false,
            thinking: None,
            output: None,
            beta: None,
        },
        Case {
            name: "older claude keeps interleaved beta",
            model: "anthropic.claude-sonnet-4-6",
            budget: Some(ThinkingBudget::tokens(2048)),
            option: "error",
            no_think: false,
            thinking: Some(json!({"type": "enabled", "budget_tokens": 2048})),
            output: None,
            beta: Some(json!(["interleaved-thinking-2025-05-14"])),
        },
        Case {
            name: "non claude",
            model: "amazon.nova-pro-v1:0",
            budget: None,
            option: "error",
            no_think: false,
            thinking: None,
            output: None,
            beta: None,
        },
    ];
    for tc in cases {
        let capture = Arc::new(Capture::new(403, r#"{"message":"denied"}"#));
        let mut cfg = ModelConfig::new("amazon-bedrock", tc.model);
        cfg.thinking_budget = tc.budget;
        if !tc.option.is_empty() {
            cfg.provider_opts
                .insert("thinking_prefix_mismatch".into(), json!(tc.option));
        }
        let mut extra = vec![];
        if tc.no_think {
            extra.push(options::with_no_thinking());
        }
        let client = wire_client(
            cfg,
            &[
                ("AWS_BEARER_TOKEN_BEDROCK", "token"),
                ("AWS_REGION", "us-east-1"),
            ],
            capture.clone(),
            extra,
        )
        .await;

        stream_error(&client, &[Message::user("hello")]).await;
        let got = capture.take();
        assert!(!got.body.is_empty(), "{}", tc.name);
        let request: Value = serde_json::from_slice(&got.body).expect("request body JSON");
        let fields = request
            .get("additionalModelRequestFields")
            .cloned()
            .unwrap_or(Value::Null);
        assert_eq!(fields.get("thinking"), tc.thinking.as_ref(), "{}", tc.name);
        assert_eq!(
            fields.get("output_config"),
            tc.output.as_ref(),
            "{}",
            tc.name
        );
        assert_eq!(
            fields.get("anthropic_beta"),
            tc.beta.as_ref(),
            "{}",
            tc.name
        );
    }
}

// ---------------------------------------------------------------------------
// Go title_retry_test.go
// ---------------------------------------------------------------------------

// Go TestCreateChatCompletionStream_GeneratingTitleDisablesSDKRetries.
#[tokio::test]
async fn converse_stream_generating_title_disables_retries() {
    let capture = Arc::new(Capture::new(500, r#"{"message":"boom"}"#));
    let cfg = ModelConfig::new("amazon-bedrock", "anthropic.claude-sonnet-4-6-v1:0");
    let client = wire_client(
        cfg,
        &[
            ("AWS_BEARER_TOKEN_BEDROCK", "test"),
            ("AWS_REGION", "us-east-1"),
        ],
        capture.clone(),
        vec![options::with_generating_title()],
    )
    .await;

    let err = stream_error(&client, &[Message::user("hi")]).await;
    match err {
        Error::Status { status, .. } => assert_eq!(status, 500),
        other => panic!("expected a status error, got {other:?}"),
    }
    assert_eq!(
        capture.attempts(),
        1,
        "title generation is one-shot: no retries"
    );
}
