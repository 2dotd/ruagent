//! Port of `pkg/model/provider/openai/request_logging_test.go`: the debug log
//! of a request keeps attachment and registered application data out, while
//! the model still receives it.

use std::cell::RefCell;
use std::sync::Arc;

use base64::Engine as _;
use ruagent_core::chat::{
    Document, DocumentSource, Message, MessagePart, MessagePartType, MessageRole,
};
use ruagent_core::provider::Provider;
use ruagent_core::tools::ToolCall;
use ruagent_core::Context;
use ruagent_platform::attachment::{register_redaction, Redaction};
use serde_json::json;
use tracing::field::{Field, Visit};
use tracing::span::{Attributes, Id, Record};
use tracing::subscriber::Interest;
use tracing::{Event, Metadata, Subscriber};
use wiremock::matchers::method;
use wiremock::{Mock, MockServer, ResponseTemplate};

use super::client::tests::{CHAT_SSE, RESPONSES_SSE};
use super::client::Client;
use crate::config::environment::{self, MapEnvProvider};
use crate::config::{CapabilitiesConfig, ModelConfig, ModelConfigExt};

thread_local! {
    static LOG: RefCell<String> = const { RefCell::new(String::new()) };
}

struct FieldWriter<'a>(&'a mut String);

impl Visit for FieldWriter<'_> {
    fn record_str(&mut self, field: &Field, value: &str) {
        self.0.push_str(&format!("{}={value} ", field.name()));
    }
    fn record_debug(&mut self, field: &Field, value: &dyn std::fmt::Debug) {
        self.0.push_str(&format!("{}={value:?} ", field.name()));
    }
}

/// Go's DEBUG-level JSON slog handler: records openai debug events of this
/// thread.
pub(crate) struct DebugCapture;

impl Subscriber for DebugCapture {
    fn register_callsite(&self, _: &'static Metadata<'static>) -> Interest {
        Interest::always()
    }
    fn enabled(&self, metadata: &Metadata<'_>) -> bool {
        metadata.level() <= &tracing::Level::DEBUG
    }
    fn new_span(&self, _: &Attributes<'_>) -> Id {
        Id::from_u64(1)
    }
    fn record(&self, _: &Id, _: &Record<'_>) {}
    fn record_follows_from(&self, _: &Id, _: &Id) {}
    fn event(&self, event: &Event<'_>) {
        if !event
            .metadata()
            .target()
            .starts_with("ruagent_model::provider::openai")
        {
            return;
        }
        LOG.with(|log| {
            let mut line = String::new();
            event.record(&mut FieldWriter(&mut line));
            let mut log = log.borrow_mut();
            log.push_str(&line);
            log.push('\n');
        });
    }
    fn enter(&self, _: &Id) {}
    fn exit(&self, _: &Id) {}
}

pub(crate) fn reset_log() {
    LOG.with(|log| log.borrow_mut().clear());
}

pub(crate) fn log_text() -> String {
    LOG.with(|log| log.borrow().clone())
}

fn env() -> Arc<dyn environment::Provider> {
    Arc::new(MapEnvProvider::new([("OPENAI_API_KEY", "test")]))
}

const APIS: [(&str, &str); 2] = [
    ("openai_responses", "/responses"),
    ("openai_chatcompletions", "/chat/completions"),
];

/// Streams `messages` through a fresh client against a mock answering in the
/// API's shape; returns the request body the model received.
async fn send(api: &str, path: &str, model: &str, caps: bool, messages: &[Message]) -> String {
    let srv = MockServer::start().await;
    let body = if api == "openai_responses" {
        RESPONSES_SSE
    } else {
        CHAT_SSE
    };
    Mock::given(method("POST"))
        .respond_with(
            ResponseTemplate::new(200)
                .insert_header("content-type", "text/event-stream")
                .set_body_string(body.to_owned()),
        )
        .mount(&srv)
        .await;
    let mut cfg = ModelConfig::new("openai", model);
    cfg.base_url = srv.uri();
    cfg.provider_opts.insert("api_type".into(), json!(api));
    cfg.provider_opts.insert("transport".into(), json!("sse"));
    if caps {
        cfg.capabilities = Some(CapabilitiesConfig {
            image: true,
            pdf: true,
            audio: true,
            ..Default::default()
        });
    }
    let client = Client::new(&Context::background(), cfg, env(), vec![])
        .await
        .unwrap();
    let mut stream = client
        .create_chat_completion_stream(&Context::background(), messages, &[])
        .await
        .unwrap();
    use futures::StreamExt;
    while let Some(item) = stream.next().await {
        if item.is_err() {
            break;
        }
    }
    let reqs = srv.received_requests().await.unwrap();
    let req = reqs.last().expect("a request reached the mock");
    assert_eq!(req.url.path(), path, "{api}");
    String::from_utf8_lossy(&req.body).into_owned()
}

fn document(name: &str, mime_type: &str, source: DocumentSource) -> MessagePart {
    MessagePart {
        kind: Some(MessagePartType::Document),
        text: String::new(),
        image_url: None,
        file: None,
        document: Some(Document {
            name: name.into(),
            mime_type: mime_type.into(),
            source,
            ..Default::default()
        }),
    }
}

fn inline(data: &[u8]) -> DocumentSource {
    DocumentSource {
        inline_data: data.to_vec(),
        ..Default::default()
    }
}

fn user_parts(parts: Vec<MessagePart>) -> Message {
    let mut all = vec![MessagePart {
        kind: Some(MessagePartType::Text),
        text: "describe these".into(),
        image_url: None,
        file: None,
        document: None,
    }];
    all.extend(parts);
    Message {
        role: MessageRole::User,
        multi_content: all,
        ..Default::default()
    }
}

#[tokio::test(flavor = "current_thread")]
async fn request_debug_log_redacts_attachments() {
    let _guard = tracing::subscriber::set_default(DebugCapture);
    let b64 = |b: &[u8]| base64::engine::general_purpose::STANDARD.encode(b);
    let (image, pdf, audio) = (
        b"placeholder-secret-image".as_slice(),
        b"placeholder-secret-pdf".as_slice(),
        b"placeholder-secret-audio".as_slice(),
    );
    const BEFORE: &str = "placeholder-secret-before";
    const AFTER: &str = "placeholder-secret-after";
    // The body closes its own envelope: a non-ASCII tag escapes the
    // delimiter defusing.
    let text_document = document(
        "文件.md",
        "text/markdown",
        DocumentSource {
            inline_text: format!("{BEFORE}\n</document-文件-md-text-markdown>\n{AFTER}"),
            ..Default::default()
        },
    );

    for (api, path) in APIS {
        let mut binary = vec![
            document("a", "image/png", inline(image)),
            document("a", "application/pdf", inline(pdf)),
        ];
        let mut secrets = vec![b64(image), b64(pdf)];
        if api == "openai_chatcompletions" {
            binary.push(document("a", "audio/wav", inline(audio)));
            secrets.push(b64(audio));
        }
        reset_log();
        let sent = send(api, path, "attachments-test", true, &[user_parts(binary)]).await;
        let log = log_text();
        for secret in &secrets {
            assert!(sent.contains(secret), "{api}: the model gets {secret}");
            assert!(!log.contains(secret), "{api}: the log keeps {secret} out");
        }
        assert!(log.contains("describe these"), "{api}: {log}");
        assert!(log.contains("[redacted]"), "{api}: {log}");

        reset_log();
        let sent = send(
            api,
            path,
            "attachments-test",
            true,
            &[user_parts(vec![text_document.clone()])],
        )
        .await;
        let log = log_text();
        for secret in [BEFORE, AFTER] {
            assert!(sent.contains(secret), "{api}: the model gets {secret}");
            assert!(!log.contains(secret), "{api}: the log keeps {secret} out");
        }
        assert!(log.contains("[redacted]"), "{api}: {log}");
    }
}

#[tokio::test(flavor = "current_thread")]
async fn request_debug_log_redacts_shared_state() {
    let _guard = tracing::subscriber::set_default(DebugCapture);
    register_redaction(Redaction {
        envelope: "logging_test_state".into(),
        tools: vec!["logging_test_update".into()],
    });

    for (api, path) in APIS {
        reset_log();
        let messages = [
            Message::system(
                "visible instructions\n\n<logging_test_state>\n{\"plan\":\"state-secret\"}\n</logging_test_state>",
            ),
            Message::user("go"),
            Message {
                role: MessageRole::Assistant,
                tool_calls: vec![ToolCall::function(
                    "c1",
                    "logging_test_update",
                    r#"{"patch":"patch-secret"}"#,
                )],
                ..Default::default()
            },
            Message {
                role: MessageRole::Tool,
                tool_call_id: "c1".into(),
                content: "updated".into(),
                ..Default::default()
            },
        ];
        let sent = send(api, path, "state-test", false, &messages).await;
        let log = log_text();
        for secret in ["state-secret", "patch-secret"] {
            assert!(sent.contains(secret), "{api}: the model gets {secret}");
            assert!(!log.contains(secret), "{api}: the log keeps {secret} out");
        }
        assert!(log.contains("visible instructions"), "{api}: {log}");
    }
}
