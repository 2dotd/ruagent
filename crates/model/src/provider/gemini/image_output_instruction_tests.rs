//! Client-bound ports of `image_output_instruction_test.go`.

use std::sync::Arc;

use ruagent_core::chat::{Message, MessageRole};
use ruagent_core::provider::Provider;
use ruagent_core::Context;
use serde_json::Value;
use wiremock::matchers::method;
use wiremock::{Mock, MockServer, ResponseTemplate};

use super::client::Client;
use super::image_output_instruction::IMAGE_OUTPUT_MEDIA_FILE_INSTRUCTION;
use crate::config::environment::{self, MapEnvProvider};
use crate::config::{ModelConfig, ModelConfigExt, OutputCapabilitiesConfig};
use crate::provider::options::{self, Opt, TokenSource};

fn env(pairs: &[(&str, &str)]) -> Arc<dyn environment::Provider> {
    Arc::new(MapEnvProvider::new(pairs.iter().copied()))
}

fn user_message(text: &str) -> Message {
    Message {
        role: MessageRole::User,
        content: text.to_owned(),
        ..Default::default()
    }
}

fn token_source() -> TokenSource {
    Arc::new(|_: &Context| Box::pin(async { Ok("test-token".to_owned()) }))
}

fn sse_ok() -> ResponseTemplate {
    ResponseTemplate::new(200).set_body_raw("data: [DONE]\n\n", "text/event-stream")
}

fn body(request: &wiremock::Request) -> Value {
    serde_json::from_slice(&request.body).expect("interaction request is JSON")
}

/// Go `TestCreateChatCompletionStream_MediaFileInstruction_PositiveRoutes`
/// (2 rows). Gemini gateway construction is not implemented in Rust, so its
/// row is represented by Vertex AI, the other supported Rust surface; the
/// direct Gemini API row is unchanged.
#[tokio::test]
async fn create_chat_completion_stream_media_file_instruction_positive_routes() {
    for (name, vertex) in [("direct Gemini API", false), ("Vertex AI", true)] {
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .respond_with(sse_ok())
            .mount(&server)
            .await;

        let mut cfg = ModelConfig::new("google", "gemini-3.1-flash-image");
        cfg.base_url = server.uri();
        cfg.output_capabilities = Some(OutputCapabilitiesConfig { image: Some(true) });
        let (request_env, opts) = if vertex {
            (
                env(&[("GOOGLE_GENAI_USE_VERTEXAI", "1")]),
                vec![options::with_token_source(token_source())],
            )
        } else {
            (env(&[("GOOGLE_API_KEY", "test-key")]), Vec::new())
        };
        let client = Client::new(&Context::background(), cfg, request_env, opts)
            .await
            .unwrap();

        let stream = client
            .create_chat_completion_stream(
                &Context::background(),
                &[user_message("generate an image of a red panda")],
                &[],
            )
            .await
            .unwrap();
        drop(stream);

        let requests = server.received_requests().await.unwrap();
        assert_eq!(requests.len(), 1, "{name}");
        let request_body = body(&requests[0]);
        let instruction = request_body["system_instruction"]
            .as_str()
            .unwrap_or_default();
        assert_eq!(instruction, IMAGE_OUTPUT_MEDIA_FILE_INSTRUCTION, "{name}");
        assert_eq!(
            instruction.matches("[media-file: ").count(),
            1,
            "{name}: the instruction must show the marker format exactly once"
        );
    }
}

/// Go `TestCreateChatCompletionStream_MediaFileInstruction_AbsentOnOtherRoutes`
/// (4 rows). The Go rows use the gateway; the Rust gateway is not implemented,
/// so the same request-option matrix runs on the direct Developer API.
#[tokio::test]
async fn create_chat_completion_stream_media_file_instruction_absent_on_other_routes() {
    for (name, image, opts) in [
        ("declared false: absent", Some(false), Vec::<Opt>::new()),
        ("declaration missing: absent", None, Vec::new()),
        (
            "declared true, generating title: absent",
            Some(true),
            vec![options::with_generating_title()],
        ),
        (
            "declared true, compacting: absent",
            Some(true),
            vec![options::with_compacting()],
        ),
    ] {
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .respond_with(sse_ok())
            .mount(&server)
            .await;

        let mut cfg = ModelConfig::new("google", "gemini-3.1-flash-image");
        cfg.base_url = server.uri();
        cfg.output_capabilities =
            image.map(|image| OutputCapabilitiesConfig { image: Some(image) });
        let client = Client::new(
            &Context::background(),
            cfg,
            env(&[("GOOGLE_API_KEY", "test-key")]),
            opts,
        )
        .await
        .unwrap();

        let stream = client
            .create_chat_completion_stream(&Context::background(), &[user_message("hello")], &[])
            .await
            .unwrap();
        drop(stream);

        let requests = server.received_requests().await.unwrap();
        assert_eq!(requests.len(), 1, "{name}");
        assert!(
            body(&requests[0])
                .get("system_instruction")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .is_empty(),
            "{name}: the marker instruction must be absent"
        );
    }
}
