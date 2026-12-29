//! Port of `generated_media_test.go`.

use std::collections::HashMap;

use ruagent_core::chat::{Message as ChatMessage, MessageRole};
use ruagent_runtime::session::{Item, Message as SessionMessage, Session};

use crate::ansi;
use crate::core::layout::{Model as LayoutModel, Sizeable};
use crate::image as tuiimage;
use crate::messages::ImageRenderingChangedMsg;
use crate::tea;
use crate::types::{AssistantMedia, MessageType};

use super::super::common::lock_msg;
use super::super::Model;
use super::{image_lock, new_model};

fn new_media_test_model() -> Model {
    let mut m = new_model(80, 24);
    m.set_size(80, 24);
    m
}

fn assistant_session_item(agent: &str, content: &str) -> Item {
    Item::message(SessionMessage::agent(
        agent,
        ChatMessage::new(MessageRole::Assistant, content),
    ))
}

fn generated_media_test_image(name: &str) -> tuiimage::Inline {
    let mut img = ::image::RgbaImage::new(2, 1);
    img.put_pixel(0, 0, ::image::Rgba([255, 0, 0, 255]));
    let mut png_bytes = Vec::new();
    img.write_to(
        &mut std::io::Cursor::new(&mut png_bytes),
        ::image::ImageOutputFormat::Png,
    )
    .expect("encode png");
    tuiimage::from_bytes(name, "image/png", &png_bytes).expect("valid png")
}

#[test]
fn append_assistant_media_preserves_streamed_text_rendering() {
    let _lock = image_lock();
    let mut m = new_media_test_model();
    m.append_to_last_message("root", "Here is your cat:");
    let _ = m.view();

    let inline = generated_media_test_image("cat.png");
    let unavailable = "Generated image \"cat.png\" is unavailable.";
    let fallback = "Generated image \"cat.png\" saved to: /tmp/artifacts/sess/cat.png";
    m.append_assistant_media(
        "root",
        vec![AssistantMedia {
            id: 9,
            fallback: unavailable.to_string(),
            ..Default::default()
        }],
    );

    tuiimage::set_rendering_enabled(true);
    let view = m.view();
    let plain = ansi::strip(&view);
    assert!(plain.contains("Here is your cat:"));
    assert!(plain.contains(unavailable));
    assert!(!view.contains("cagent-image"));

    m.update_assistant_media(&[AssistantMedia {
        id: 9,
        image: Some(inline),
        fallback: fallback.to_string(),
        ..Default::default()
    }]);
    let view = m.view();
    let plain = ansi::strip(&view);
    assert!(plain.contains("Here is your cat:"));
    assert!(plain.contains("cat.png"));
    assert!(view.contains("cagent-image"));
    assert!(!plain.contains("unavailable"));
    assert!(!plain.contains("saved to:"));
    let text_index = view.find("Here is your cat:").expect("text index");
    let img_index = view.find("cagent-image").expect("img index");
    assert!(text_index < img_index);

    tuiimage::set_rendering_enabled(false);
    m.views[0] = m.create_message_view(&m.messages[0]);
    m.invalidate_all_items();
    let view = m.view();
    let plain = ansi::strip(&view);
    assert!(plain.contains("Here is your cat:"));
    assert!(plain.replace('\n', "").contains(fallback));
    assert!(!view.contains("cagent-image"));
    tuiimage::set_rendering_enabled(true);
}

#[test]
fn load_from_session_attaches_generated_media_at_position() {
    let mut m = new_media_test_model();
    let mut sess = Session::new();
    sess.id = "sess-restore".to_string();
    sess.messages = vec![
        Item::message(SessionMessage::user("draw")),
        assistant_session_item("root", "Here is your cat:"),
        assistant_session_item("root", "Anything else?"),
    ];
    let mut media = HashMap::new();
    media.insert(
        1,
        vec![AssistantMedia {
            id: 7,
            fallback: "Generated image \"cat.png\" is unavailable.".to_string(),
            ..Default::default()
        }],
    );

    m.load_from_session(&sess, Some(&media));

    assert_eq!(m.messages.len(), 3);
    assert_eq!(lock_msg(&m.messages[1]).assistant_media.len(), 1);
    assert_eq!(lock_msg(&m.messages[1]).assistant_media[0].id, 7);
    assert!(lock_msg(&m.messages[2]).assistant_media.is_empty());
}

#[test]
fn load_from_session_media_only_assistant_message() {
    let mut m = new_media_test_model();
    let mut sess = Session::new();
    sess.id = "sess-media-only".to_string();
    sess.messages = vec![assistant_session_item("root", "")];

    let mut media = HashMap::new();
    media.insert(
        0,
        vec![AssistantMedia {
            id: 3,
            fallback: "Generated image \"cat.png\" is unavailable.".to_string(),
            ..Default::default()
        }],
    );

    m.load_from_session(&sess, Some(&media));

    assert_eq!(m.messages.len(), 1);
    assert_eq!(lock_msg(&m.messages[0]).kind, MessageType::Assistant);
    assert!(lock_msg(&m.messages[0]).content.is_empty());
    assert_eq!(lock_msg(&m.messages[0]).assistant_media.len(), 1);

    m.load_from_session(&sess, None);
    assert!(m.messages.is_empty());
}

#[test]
fn update_assistant_media_replaces_by_id() {
    let mut m = new_media_test_model();
    m.append_assistant_media(
        "root",
        vec![
            AssistantMedia {
                id: 1,
                fallback: "placeholder one".to_string(),
                ..Default::default()
            },
            AssistantMedia {
                fallback: "legacy, final".to_string(),
                ..Default::default()
            },
        ],
    );
    m.add_user_message("and another");
    m.append_assistant_media(
        "root",
        vec![AssistantMedia {
            id: 2,
            fallback: "placeholder two".to_string(),
            ..Default::default()
        }],
    );

    m.update_assistant_media(&[
        AssistantMedia {
            id: 1,
            fallback: "resolved one".to_string(),
            ..Default::default()
        },
        AssistantMedia {
            id: 99,
            fallback: "unknown id, dropped".to_string(),
            ..Default::default()
        },
    ]);

    assert_eq!(m.messages.len(), 3);
    let first = lock_msg(&m.messages[0]).assistant_media.clone();
    assert_eq!(first.len(), 2);
    assert_eq!(first[0].fallback, "resolved one");
    assert_eq!(first[1].fallback, "legacy, final");
    assert_eq!(
        lock_msg(&m.messages[2]).assistant_media[0].fallback,
        "placeholder two"
    );
}

#[test]
fn update_assistant_media_stale_result_is_no_op() {
    let mut m = new_media_test_model();
    m.append_assistant_media(
        "root",
        vec![AssistantMedia {
            id: 5,
            fallback: "placeholder".to_string(),
            ..Default::default()
        }],
    );

    let cmd = m.update_assistant_media(&[AssistantMedia {
        id: 42,
        fallback: "stale".to_string(),
        ..Default::default()
    }]);
    assert!(cmd.is_none());
    assert_eq!(
        lock_msg(&m.messages[0]).assistant_media[0].fallback,
        "placeholder"
    );
}

#[test]
fn image_rendering_change_invalidates_transcript_cache() {
    let _lock = image_lock();
    tuiimage::set_rendering_enabled(false);
    let mut m = new_media_test_model();
    let inline = generated_media_test_image("cat.png");
    m.append_to_last_message("root", "Here is your cat:");
    m.append_assistant_media(
        "root",
        vec![AssistantMedia {
            image: Some(inline),
            fallback: "saved to: /tmp/cat.png".to_string(),
            ..Default::default()
        }],
    );
    assert!(!m.view().contains("cagent-image"));
    for enabled in [true, false, true] {
        let before = m.visual_generation();
        tuiimage::set_rendering_enabled(enabled);
        let cmd = m.update(tea::msg(ImageRenderingChangedMsg));
        assert!(cmd.is_none());
        assert!(m.visual_generation() > before);
        let view = m.view();
        if enabled {
            assert!(view.contains("cagent-image"));
        } else {
            assert!(!view.contains("cagent-image"));
            assert!(ansi::strip(&view).contains("saved to:"));
        }
    }
    tuiimage::set_rendering_enabled(true);
}
