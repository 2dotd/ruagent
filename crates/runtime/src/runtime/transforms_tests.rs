//! Important-path tests for the before_llm_call transform chain (Go
//! strip_modalities_test.go, strip_generated_media_test.go, transforms_test.go
//! cover the same behaviour in more cases).

use std::sync::{Arc, Mutex};

use ruagent_core::chat::{
    Document, DocumentSource, Message, MessageImageUrl, MessagePart, MessagePartType, MessageRole,
};
use ruagent_core::provider::ModelId;
use ruagent_core::{Context, Error};
use ruagent_platform::modelsdev;

use super::*;

fn text_part(t: &str) -> MessagePart {
    MessagePart {
        kind: Some(MessagePartType::Text),
        text: t.into(),
        image_url: None,
        file: None,
        document: None,
    }
}

fn image_part() -> MessagePart {
    MessagePart {
        kind: Some(MessagePartType::ImageUrl),
        text: String::new(),
        image_url: Some(MessageImageUrl {
            url: "data:image/png;base64,AA==".into(),
            detail: None,
        }),
        file: None,
        document: None,
    }
}

fn generated_part(name: &str) -> MessagePart {
    MessagePart {
        kind: Some(MessagePartType::Document),
        text: String::new(),
        image_url: None,
        file: None,
        document: Some(Document {
            name: name.into(),
            mime_type: "image/png".into(),
            source: DocumentSource {
                artifact_path: "artifacts/cat.png".into(),
                ..Default::default()
            },
            ..Default::default()
        }),
    }
}

fn history() -> Vec<Message> {
    vec![
        Message {
            role: MessageRole::User,
            content: "look".into(),
            multi_content: vec![text_part("look"), image_part()],
            ..Default::default()
        },
        Message {
            role: MessageRole::Assistant,
            content: "here it is".into(),
            multi_content: vec![text_part("here it is"), generated_part("cat.png")],
            ..Default::default()
        },
    ]
}

fn store_with(id: &str, inputs: &[&str]) -> Arc<modelsdev::Store> {
    let id = ModelId::parse(id).unwrap();
    Arc::new(modelsdev::Store::new().with_model(
        id,
        modelsdev::Model {
            modalities: modelsdev::Modalities {
                input: inputs.iter().map(|s| s.to_string()).collect(),
                output: vec!["text".into()],
            },
            ..Default::default()
        },
    ))
}

fn prepare(p: &MessagePreparer, model: &str) -> Vec<Message> {
    p.prepare_for_model(
        &Context::background(),
        "s1",
        "root",
        &ModelId::parse(model).unwrap(),
        &history(),
    )
}

/// A text-only model gets neither the user's image nor the generated
/// artifact; the artifact becomes a placeholder in the assistant text.
#[test]
fn text_only_model_drops_media_and_placeholders_generated_artifacts() {
    let p = MessagePreparer::new(
        vec![],
        Some(store_with("acme/text", &["text"])),
        String::new(),
    );
    let out = prepare(&p, "acme/text");

    assert_eq!(out[0].multi_content, vec![text_part("look")]);
    let assistant = &out[1];
    assert_eq!(assistant.multi_content.len(), 2);
    assert_eq!(assistant.multi_content[0], text_part("here it is"));
    let placeholder = "[Generated media omitted from history 1/1: cat.png (image/png)]";
    assert_eq!(assistant.multi_content[1].text, placeholder);
    assert_eq!(assistant.content, format!("here it is\n{placeholder}"));
}

/// A vision model keeps the user's image; generated artifacts are still
/// replaced (they are never re-sent). Unknown Claude models fall back to
/// image + PDF support.
#[test]
fn vision_model_keeps_user_images() {
    let p = MessagePreparer::new(
        vec![],
        Some(store_with("acme/vision", &["text", "image"])),
        String::new(),
    );
    let out = prepare(&p, "acme/vision");
    assert_eq!(out[0].multi_content, vec![text_part("look"), image_part()]);
    assert!(!out[1].multi_content.iter().any(|p| p.document.is_some()));

    let out = prepare(&p, "anthropic/claude-unreleased-9");
    assert_eq!(
        out[0].multi_content.len(),
        2,
        "claude fallback keeps images"
    );
}

/// Embedder transforms run after the builtins, in order; a failing one is
/// skipped and the chain continues with the previous messages.
#[test]
fn embedder_transforms_run_in_order_and_failures_fall_through() {
    let seen = Arc::new(Mutex::new(Vec::new()));
    let (a, b) = (seen.clone(), seen.clone());
    let p = MessagePreparer::new(
        vec![
            RegisteredTransform {
                name: "broken".into(),
                transform: Arc::new(move |_, input, _| {
                    a.lock().unwrap().push(format!("broken:{}", input.model_id));
                    Err(Error::Other(anyhow::anyhow!("boom")))
                }),
            },
            RegisteredTransform {
                name: "tag".into(),
                transform: Arc::new(move |_, input, mut msgs| {
                    b.lock().unwrap().push(format!(
                        "tag:{}:{}",
                        input.agent_name,
                        input.model_capabilities.is_some_and(|c| c.supports_image())
                    ));
                    msgs[0].content.push_str(" [tagged]");
                    Ok(msgs)
                }),
            },
        ],
        Some(store_with("acme/vision", &["text", "image"])),
        String::new(),
    );
    let out = prepare(&p, "acme/vision");
    assert_eq!(out[0].content, "look [tagged]");
    assert_eq!(
        *seen.lock().unwrap(),
        ["broken:acme/vision", "tag:root:true"]
    );
}
