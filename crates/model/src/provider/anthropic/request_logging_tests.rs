//! Port of `anthropic/request_logging_test.go` (binary rows): the debug log
//! of a request keeps attachment payloads out; the model still gets them.
//! The log body is checked directly: a thread-local tracing subscriber races
//! with callsite interest caching when other tests hit the same callsite.

use base64::Engine as _;
use ruagent_core::chat::{
    Document, DocumentSource, Message, MessagePart, MessagePartType, MessageRole,
};
use ruagent_core::Context;

use super::client::request_log;
use super::Client;
use crate::config::{CapabilitiesConfig, ModelConfig, ModelConfigExt};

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

#[test]
fn test_request_debug_log_redacts_attachments() {
    let image = b"placeholder-secret-image";
    let pdf = b"placeholder-secret-pdf";
    let mut cfg = ModelConfig::new("anthropic", "claude-sonnet-4-6");
    cfg.capabilities = Some(CapabilitiesConfig {
        image: true,
        pdf: true,
        ..Default::default()
    });
    let client = Client::bare(cfg, Default::default());
    let messages = [Message {
        role: MessageRole::User,
        multi_content: vec![
            part(MessagePartType::Text, "describe these", None),
            binary("a", "image/png", image),
            binary("a", "application/pdf", pdf),
        ],
        ..Default::default()
    }];
    let req = client.build_request(&messages, &[]).unwrap();
    assert!(!req.beta, "Go logs the standard path");
    let sent = serde_json::to_string(&req.body).unwrap();
    let log = request_log(&Context::background(), &req, &messages);
    for secret in [&image[..], &pdf[..]] {
        let encoded = base64::engine::general_purpose::STANDARD.encode(secret);
        assert!(sent.contains(&encoded), "the model gets the attachment");
        assert!(!log.contains(&encoded), "the log does not");
    }
    assert!(log.contains("describe these"));
    assert!(log.contains("[redacted]"));
}
