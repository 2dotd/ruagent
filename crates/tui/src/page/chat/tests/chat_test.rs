use std::sync::Arc;

use ruagent_core::chat::{
    Document, DocumentSource, Message as ChatMessage, MessagePart, MessagePartType, MessageRole,
};
use ruagent_core::context::Context;
use ruagent_runtime::session::{Item, Message as SessionMessage};

use crate::animation::Runtime as AnimationRuntime;

use super::super::app::ChatApp;
use super::super::chat::ChatPage;
use super::MockChatApp;

#[test]
fn extract_attachments_from_session() {
    let mock = MockChatApp::default();
    let sess = mock.session().unwrap();
    {
        let mut guard = sess.write().unwrap();
        let msg = SessionMessage {
            message: ChatMessage {
                role: MessageRole::User,
                multi_content: vec![
                    MessagePart {
                        kind: Some(MessagePartType::Text),
                        text: "main user prompt".to_string(),
                        image_url: None,
                        file: None,
                        document: None,
                    },
                    MessagePart {
                        kind: Some(MessagePartType::Document),
                        text: String::new(),
                        image_url: None,
                        file: None,
                        document: Some(Document {
                            name: "text_doc.txt".to_string(),
                            source: DocumentSource {
                                inline_text: "text content".to_string(),
                                ..Default::default()
                            },
                            ..Default::default()
                        }),
                    },
                    MessagePart {
                        kind: Some(MessagePartType::Document),
                        text: String::new(),
                        image_url: None,
                        file: None,
                        document: Some(Document {
                            name: "binary_doc.png".to_string(),
                            mime_type: "image/png".to_string(),
                            source: DocumentSource {
                                inline_data: b"binary data".to_vec(),
                                ..Default::default()
                            },
                            ..Default::default()
                        }),
                    },
                    MessagePart {
                        kind: Some(MessagePartType::Text),
                        text: "Contents of legacy_doc.txt: legacy content".to_string(),
                        image_url: None,
                        file: None,
                        document: None,
                    },
                    MessagePart {
                        kind: Some(MessagePartType::Document),
                        text: String::new(),
                        image_url: None,
                        file: None,
                        document: Some(Document {
                            name: "empty_doc.txt".to_string(),
                            ..Default::default()
                        }),
                    },
                ],
                ..Default::default()
            },
            ..Default::default()
        };
        guard.messages.push(Item::message(msg));
    }

    let app: Arc<dyn ChatApp> = Arc::new(mock);
    let p = ChatPage::new(
        AnimationRuntime::new(),
        &Context::background(),
        Some(app),
        super::new_session_state(&sess),
        vec![],
    );

    let attachments = p.extract_attachments_from_session(0);
    assert_eq!(attachments.len(), 3);

    assert_eq!(attachments[0].name, "text_doc.txt");
    assert_eq!(attachments[0].content, "text content");
    assert!(attachments[0].data.is_empty());

    assert_eq!(attachments[1].name, "binary_doc.png");
    assert_eq!(attachments[1].mime_type, "image/png");
    assert_eq!(attachments[1].data, b"binary data");
    assert!(attachments[1].content.is_empty());

    assert_eq!(attachments[2].name, "legacy_doc.txt");
    assert_eq!(attachments[2].content, "legacy content");
    assert!(attachments[2].data.is_empty());
    assert!(attachments[2].mime_type.is_empty());
}
