//! Port of `anthropic/request_logging_test.go` (binary rows): the debug log
//! of a request keeps attachment payloads out; the model still gets them.

use base64::Engine as _;
use futures::StreamExt;
use ruagent_core::chat::{
    Document, DocumentSource, Message, MessagePart, MessagePartType, MessageRole,
};
use ruagent_core::provider::Provider;
use ruagent_core::Context;

use super::anthropictest::{text_reply, Server};
use super::Client;
use crate::config::{CapabilitiesConfig, ModelConfig, ModelConfigExt};
use crate::provider::openai::request_logging_tests::{log_text, reset_log, DebugCapture};

fn part(kind: MessagePartType, text: &str, document: Option<Document>) -> MessagePart {
    MessagePart {
        kind: Some(kind),
        text: text.into(),
        image_url: None,
        file: None,
        document,
    }
}

fn binary(name: &str, mime: &str, data: &[u8]) -> MessagePart {
    let doc = Document {
        name: name.into(),
        mime_type: mime.into(),
        source: DocumentSource {
            inline_data: data.to_vec(),
            ..Default::default()
        },
        ..Default::default()
    };
    part(MessagePartType::Document, "", Some(doc))
}

#[tokio::test(flavor = "current_thread")]
async fn test_request_debug_log_redacts_attachments() {
    let _guard = tracing::subscriber::set_default(DebugCapture);
    reset_log();
    let image = b"placeholder-secret-image";
    let pdf = b"placeholder-secret-pdf";
    let srv = Server::new([text_reply("msg_1", "ok", 10)]).await;
    let mut cfg = ModelConfig::new("anthropic", "claude-sonnet-4-6");
    cfg.capabilities = Some(CapabilitiesConfig {
        image: true,
        pdf: true,
        ..Default::default()
    });
    let client = Client::scripted(cfg, vec![], srv.url());
    let msg = Message {
        role: MessageRole::User,
        multi_content: vec![
            part(MessagePartType::Text, "describe these", None),
            binary("a", "image/png", image),
            binary("a", "application/pdf", pdf),
        ],
        ..Default::default()
    };
    let mut stream = client
        .create_chat_completion_stream(&Context::background(), &[msg], &[])
        .await
        .unwrap();
    while stream.next().await.is_some() {}

    let sent = &srv.requests()[0].raw;
    let log = log_text();
    for secret in [&image[..], &pdf[..]] {
        let encoded = base64::engine::general_purpose::STANDARD.encode(secret);
        assert!(sent.contains(&encoded), "the model gets the attachment");
        assert!(!log.contains(&encoded), "the log does not");
    }
    assert!(log.contains("describe these"));
    assert!(log.contains("[redacted]"));
}
