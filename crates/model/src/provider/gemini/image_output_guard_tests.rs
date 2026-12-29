//! Client-bound ports of `image_output_guard_test.go`.

use std::sync::Arc;

use ruagent_core::chat::{Message, MessageRole};
use ruagent_core::provider::Provider;
use ruagent_core::tools::Tool;
use ruagent_platform::modelinfo::ToolCallSupport;
use serde_json::json;
use wiremock::matchers::method;
use wiremock::{Mock, MockServer, ResponseTemplate};

use super::client::Client;
use super::image_output_guard::{ImageOutputIncompatibility, ImageOutputRequestIncompatibleError};
use crate::config::environment::{self, MapEnvProvider};
use crate::config::{ModelConfig, ModelConfigExt, OutputCapabilitiesConfig, StructuredOutput};
use crate::modelsdev::{self, Model, Store};
use crate::provider::options::{self, Opt};

fn env() -> Arc<dyn environment::Provider> {
    Arc::new(MapEnvProvider::new([("GOOGLE_API_KEY", "test-key")]))
}

fn user_message() -> Message {
    Message {
        role: MessageRole::User,
        content: "hello".to_owned(),
        ..Default::default()
    }
}

fn request_tool() -> Tool {
    Tool {
        name: "read_file".to_owned(),
        description: "reads a file".to_owned(),
        parameters: json!({"type": "object"}),
        ..Default::default()
    }
}

fn sse_ok() -> ResponseTemplate {
    ResponseTemplate::new(200).set_body_raw("data: [DONE]\n\n", "text/event-stream")
}

async fn direct_client(
    server: &MockServer,
    model: &str,
    image: Option<bool>,
    opts: Vec<Opt>,
) -> Client {
    let mut cfg = ModelConfig::new("google", model);
    cfg.base_url = server.uri();
    cfg.output_capabilities = image.map(|image| OutputCapabilitiesConfig { image: Some(image) });
    Client::new(&ruagent_core::Context::background(), cfg, env(), opts)
        .await
        .unwrap()
}

fn incompatible(err: &ruagent_core::Error) -> &ImageOutputRequestIncompatibleError {
    let ruagent_core::Error::Other(cause) = err else {
        panic!("expected Error::Other, got {err:?}");
    };
    cause
        .downcast_ref::<ImageOutputRequestIncompatibleError>()
        .unwrap_or_else(|| panic!("expected ImageOutputRequestIncompatibleError, got {err:?}"))
}

/// Go `TestCheckImageOutputRequestCompatibility_ToolCallSupport` (3 rows).
#[tokio::test]
async fn check_image_output_request_compatibility_tool_call_support() {
    let store = Arc::new(
        Store::new()
            .with_model(
                modelsdev::new_id("google", "tool-model"),
                Model {
                    tool_call: true,
                    ..Default::default()
                },
            )
            .with_model(
                modelsdev::new_id("google", "no-tool-model"),
                Model {
                    tool_call: false,
                    ..Default::default()
                },
            ),
    );

    for (name, model, want) in [
        (
            "catalogue reports no tool calls",
            "no-tool-model",
            ToolCallSupport::Unsupported,
        ),
        (
            "catalogue reports tool calls",
            "tool-model",
            ToolCallSupport::Supported,
        ),
        (
            "missing catalogue model stays unknown",
            "missing",
            ToolCallSupport::Unknown,
        ),
    ] {
        let server = MockServer::start().await;
        let client = direct_client(
            &server,
            model,
            Some(true),
            vec![options::with_models_dev_store(Arc::clone(&store))],
        )
        .await;
        let err = client
            .build_request(&[user_message()], &[request_tool()])
            .err()
            .unwrap_or_else(|| panic!("{name}: expected rejection"));
        assert_eq!(incompatible(&err).tool_call_support, want, "{name}");
    }
}

/// Go `TestCreateChatCompletionStream_ImageOutputGuard_RejectsBeforeDispatch`
/// (custom-tools and structured-output subtests).
#[tokio::test]
async fn create_chat_completion_stream_image_output_guard_rejects_before_dispatch() {
    for (name, tools, opts, want) in [
        (
            "custom function tools rejected with zero provider calls",
            vec![request_tool()],
            Vec::new(),
            ImageOutputIncompatibility::Tools,
        ),
        (
            "structured output rejected with zero provider calls",
            Vec::new(),
            vec![options::with_structured_output(Some(StructuredOutput {
                schema: [("type".to_owned(), json!("object"))].into(),
                ..Default::default()
            }))],
            ImageOutputIncompatibility::StructuredOutput,
        ),
    ] {
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .respond_with(sse_ok())
            .mount(&server)
            .await;
        let client = direct_client(&server, "gemini-3.1-flash-image", Some(true), opts).await;

        let err = match client
            .create_chat_completion_stream(
                &ruagent_core::Context::background(),
                &[user_message()],
                &tools,
            )
            .await
        {
            Err(err) => err,
            Ok(stream) => {
                drop(stream);
                panic!("{name}: expected rejection");
            }
        };
        assert_eq!(incompatible(&err).incompatibilities, vec![want], "{name}");
        assert!(
            server.received_requests().await.unwrap().is_empty(),
            "{name}: guard must reject before provider dispatch"
        );
    }
}

/// Go `TestCreateChatCompletionStream_ImageOutputGuard_PreservesNormalBehavior`
/// (4 rows). The Rust Gemini gateway is not implemented, so the three Go
/// gateway rows use the direct Developer API; the guard behavior is
/// surface-independent and the direct-surface rejection row is unchanged.
#[tokio::test]
async fn create_chat_completion_stream_image_output_guard_preserves_normal_behavior() {
    for (name, image, with_tools, want_dispatch) in [
        (
            "declared true, no tools or structured output reaches provider",
            Some(true),
            false,
            true,
        ),
        (
            "tools with declaration false reach provider",
            Some(false),
            true,
            true,
        ),
        (
            "tools with declaration missing reach provider",
            None,
            true,
            true,
        ),
        (
            "direct Gemini call with tools and image output rejects before dispatch",
            Some(true),
            true,
            false,
        ),
    ] {
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .respond_with(sse_ok())
            .mount(&server)
            .await;
        let client = direct_client(&server, "gemini-3.1-flash-image", image, vec![]).await;
        let tools = if with_tools {
            vec![request_tool()]
        } else {
            Vec::new()
        };

        let result = client
            .create_chat_completion_stream(
                &ruagent_core::Context::background(),
                &[user_message()],
                &tools,
            )
            .await;
        if want_dispatch {
            let stream = result.unwrap_or_else(|e| panic!("{name}: {e}"));
            drop(stream);
            assert_eq!(server.received_requests().await.unwrap().len(), 1, "{name}");
        } else {
            let err = match result {
                Err(err) => err,
                Ok(stream) => {
                    drop(stream);
                    panic!("{name}: expected rejection");
                }
            };
            assert_eq!(
                incompatible(&err).incompatibilities,
                vec![ImageOutputIncompatibility::Tools],
                "{name}"
            );
            assert!(
                server.received_requests().await.unwrap().is_empty(),
                "{name}"
            );
        }
    }
}
