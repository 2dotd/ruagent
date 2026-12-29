use std::sync::Arc;

use ruagent_core::chat::{
    ArtifactRootKind, Document, DocumentSource, Message as ChatMessage, MessagePart,
    MessagePartType, MessageRole,
};
use ruagent_core::context::Context;
use ruagent_runtime::session::{Item, Message as SessionMessage};

use crate::animation::Runtime as AnimationRuntime;
use crate::core::layout::Model as _;
use crate::tea;
use crate::types::MessageType;

use super::super::app::{ChatApp, ResolvedGeneratedFile};
use super::super::chat::ChatPage;
use super::super::generated_media::{display_safe_path, GeneratedMediaResolvedMsg};
use super::{new_session_state, MockChatApp};

fn minimal_png_bytes() -> Vec<u8> {
    // Valid 1x1 RGBA PNG
    vec![
        0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a, 0x00, 0x00, 0x00, 0x0d, 0x49, 0x48, 0x44,
        0x52, 0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x01, 0x08, 0x06, 0x00, 0x00, 0x00, 0x1f,
        0x15, 0xc4, 0x89, 0x00, 0x00, 0x00, 0x0a, 0x49, 0x44, 0x41, 0x54, 0x78, 0x9c, 0x63, 0x00,
        0x01, 0x00, 0x00, 0x05, 0x00, 0x01, 0x0d, 0x0a, 0x2d, 0xb4, 0x00, 0x00, 0x00, 0x00, 0x49,
        0x45, 0x4e, 0x44, 0xae, 0x42, 0x60, 0x82,
    ]
}

fn workspace_image_part(name: &str, rel_path: &str, owner: &str) -> MessagePart {
    MessagePart {
        kind: Some(MessagePartType::Document),
        text: String::new(),
        image_url: None,
        file: None,
        document: Some(Document {
            name: name.to_string(),
            mime_type: "image/png".to_string(),
            source: DocumentSource {
                artifact_path: rel_path.to_string(),
                artifact_root: Some(ArtifactRootKind::Workspace),
                artifact_owner_session_id: owner.to_string(),
                ..Default::default()
            },
            ..Default::default()
        }),
    }
}

#[tokio::test]
async fn message_added_text_and_workspace_image_join_same_turn() {
    let mock = MockChatApp {
        can_resolve_generated_files: true,
        ..Default::default()
    };
    mock.resolved_files.lock().unwrap().insert(
        "out/cat.png".to_string(),
        Ok(ResolvedGeneratedFile {
            path: "/work/app/out/cat.png".to_string(),
            data: minimal_png_bytes(),
        }),
    );
    let app: Arc<dyn ChatApp> = Arc::new(mock);
    let sess = app.session().unwrap();
    let sess_id = sess.read().unwrap().id.clone();
    let mut p = ChatPage::new(
        AnimationRuntime::new(),
        &Context::background(),
        Some(app),
        new_session_state(&sess),
        vec![],
    );

    let msg = SessionMessage::agent(
        "root",
        ChatMessage {
            role: MessageRole::Assistant,
            message_id: "m1".to_string(),
            content: "Here is your image.".to_string(),
            multi_content: vec![workspace_image_part("cat.png", "out/cat.png", &sess_id)],
            ..Default::default()
        },
    );
    let cmd = p.handle_message_added(&sess_id, "root", Some(&msg));
    assert!(!cmd.is_none());
    assert!(p.has_received_assistant_content);
    assert_eq!(p.messages.message_type_count(MessageType::Assistant), 1);

    let (_media, reqs) = p.generated_image_media(&sess_id, "m1", &msg.message.multi_content);
    assert!(reqs.is_empty(), "duplicate key must not re-request");
}

#[test]
fn generated_image_media_skips_non_image_and_ownerless_parts() {
    let mock = MockChatApp::default();
    let app: Arc<dyn ChatApp> = Arc::new(mock);
    let sess = app.session().unwrap();
    let mut p = ChatPage::new(
        AnimationRuntime::new(),
        &Context::background(),
        Some(app),
        new_session_state(&sess),
        vec![],
    );

    let parts = vec![
        workspace_image_part("missing_owner.png", "a.png", ""),
        MessagePart {
            kind: Some(MessagePartType::Document),
            text: String::new(),
            image_url: None,
            file: None,
            document: Some(Document {
                name: "notes.txt".to_string(),
                mime_type: "text/plain".to_string(),
                source: DocumentSource {
                    artifact_path: "notes.txt".to_string(),
                    artifact_root: Some(ArtifactRootKind::Workspace),
                    artifact_owner_session_id: "s1".to_string(),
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
                name: "unknown_root.png".to_string(),
                mime_type: "image/png".to_string(),
                source: DocumentSource {
                    artifact_path: "u.png".to_string(),
                    artifact_root: None,
                    artifact_owner_session_id: "s1".to_string(),
                    ..Default::default()
                },
                ..Default::default()
            }),
        },
    ];

    let (media, reqs) = p.generated_image_media("s1", "m1", &parts);
    assert_eq!(media.len(), 1);
    assert_eq!(media[0].id, 0);
    assert!(reqs.is_empty());
}

#[test]
fn display_safe_path_rejects_control_characters() {
    assert!(display_safe_path("/work/app/image.png"));
    assert!(!display_safe_path("/work/app/bad\x1bpath.png"));
    assert!(!display_safe_path("/work/app/bad\npath.png"));
    assert!(!display_safe_path("/work/app/bad\x7fpath.png"));
}

#[test]
fn collect_restored_generated_media_on_init() {
    let mock = MockChatApp {
        can_resolve_generated_files: true,
        ..Default::default()
    };
    let sess = mock.session().unwrap();
    let sess_id = sess.read().unwrap().id.clone();
    {
        let mut guard = sess.write().unwrap();
        guard.messages.push(Item::message(SessionMessage::agent(
            "root",
            ChatMessage {
                role: MessageRole::Assistant,
                message_id: "restored-1".to_string(),
                multi_content: vec![workspace_image_part("pic.png", "pic.png", &sess_id)],
                ..Default::default()
            },
        )));
    }
    let app: Arc<dyn ChatApp> = Arc::new(mock);
    let mut p = ChatPage::new(
        AnimationRuntime::new(),
        &Context::background(),
        Some(app),
        new_session_state(&sess),
        vec![],
    );
    let cmd = p.init();
    assert!(!cmd.is_none());
    let _ = tea::msg(GeneratedMediaResolvedMsg { media: vec![] });
}
