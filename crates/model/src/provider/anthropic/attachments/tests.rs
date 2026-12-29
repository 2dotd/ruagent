//! Ports of `attachments_test.go`, the document rows of
//! `tool_result_attachments_test.go` and `generated_media_placeholder_test.go`.

use std::sync::Arc;

use super::*;
use crate::config::{ModelConfig, ModelConfigExt};
use crate::modelsdev::{new_id, Modalities, Model, Store};
use crate::provider::options::{apply, with_models_dev_store};
use pretty_assertions::assert_eq;
use ruagent_core::chat::{
    DocumentSource, Message, MessageImageUrl, MessagePart, MessagePartType, MessageRole,
};
use ruagent_core::tools::ToolCall;

const MIN_JPEG: &[u8] = &[0xFF, 0xD8, 0xFF, 0xE0];
const MIN_PDF: &[u8] = &[0x25, 0x50, 0x44, 0x46, 0x2D];

fn binary_doc(name: &str, mime: &str, data: &[u8]) -> Document {
    Document {
        name: name.into(),
        mime_type: mime.into(),
        source: DocumentSource {
            inline_data: data.to_vec(),
            ..Default::default()
        },
        ..Default::default()
    }
}

fn text_doc(name: &str, mime: &str, text: &str) -> Document {
    Document {
        name: name.into(),
        mime_type: mime.into(),
        source: DocumentSource {
            inline_text: text.into(),
            ..Default::default()
        },
        ..Default::default()
    }
}

fn part(kind: MessagePartType) -> MessagePart {
    MessagePart {
        kind: Some(kind),
        text: String::new(),
        image_url: None,
        file: None,
        document: None,
    }
}

fn text_part(t: &str) -> MessagePart {
    MessagePart {
        text: t.into(),
        ..part(MessagePartType::Text)
    }
}

fn doc_part(doc: Document) -> MessagePart {
    MessagePart {
        document: Some(doc),
        ..part(MessagePartType::Document)
    }
}

/// Go `BuildToolResultMultiContent` image part.
fn image_data_part(mime: &str, data: &str) -> MessagePart {
    MessagePart {
        image_url: Some(MessageImageUrl {
            url: format!("data:{mime};base64,{data}"),
            detail: None,
        }),
        ..part(MessagePartType::ImageUrl)
    }
}

fn store_client(provider: &str, model: &str, store: Option<Store>) -> Client {
    let opts = match store {
        Some(s) => apply(&[with_models_dev_store(Arc::new(s))]),
        None => Default::default(),
    };
    Client::bare(ModelConfig::new(provider, model), opts)
}

fn vision_pdf_store(model: &str) -> Store {
    Store::new().with_model(
        new_id("anthropic", model),
        Model {
            modalities: Modalities {
                input: vec!["text".into(), "image".into(), "pdf".into()],
                ..Default::default()
            },
            ..Default::default()
        },
    )
}

/// Go `testAttachmentClient`.
fn attachment_client() -> Client {
    store_client(
        "anthropic",
        "claude-test",
        Some(vision_pdf_store("claude-test")),
    )
}

fn convert(c: &Client, msgs: &[Message], beta: bool) -> Vec<Value> {
    c.convert_messages(msgs, &[], beta).unwrap()
}

fn tool_msg(id: &str, content: &str, parts: Vec<MessagePart>) -> Message {
    Message {
        multi_content: parts,
        ..Message::tool_result(id, content, false)
    }
}

/// Converts a lone tool result the way the Go tests call
/// `convertToolResultBlock` directly.
fn tool_result_block(c: &Client, msg: Message) -> Value {
    c.tool_result_block(&msg)
}

#[test]
fn test_convert_document_anthropic_strategy_b64_image() {
    let doc = binary_doc("photo.jpg", "image/jpeg", MIN_JPEG);
    let blocks = convert_document_with_caps(&doc, &caps_with(true, true, false, false));
    assert_eq!(blocks.len(), 1, "expected exactly one block");
    assert_eq!(blocks[0]["type"], "image");
}

#[test]
fn test_convert_document_anthropic_strategy_b64_pdf() {
    let doc = binary_doc("spec.pdf", "application/pdf", MIN_PDF);
    let blocks = convert_document_with_caps(&doc, &caps_with(true, true, false, false));
    assert_eq!(blocks.len(), 1, "expected exactly one block");
    assert_eq!(blocks[0]["type"], "document");
}

/// The caps lookup must use the provider-qualified ID; a bare model name
/// misses the catalogue and drops every image/PDF.
#[test]
fn test_convert_document_anthropic_qualified_id_required() {
    let c = store_client(
        "anthropic",
        "claude-sonnet-4-6",
        Some(vision_pdf_store("claude-sonnet-4-6")),
    );
    let parts = [doc_part(binary_doc("photo.jpg", "image/jpeg", MIN_JPEG))];
    let blocks = c.user_multi_content(&parts, false);
    assert_eq!(
        blocks.len(),
        1,
        "image must not be dropped when provider+model ID is used for caps lookup"
    );
    assert_eq!(blocks[0]["type"], "image");
}

#[test]
fn test_convert_document_anthropic_strategy_txt() {
    let doc = text_doc("spec.md", "text/markdown", "## Specification");
    let blocks = convert_document_with_caps(&doc, &ModelCapabilities::default());
    assert_eq!(blocks.len(), 1);
    assert_eq!(blocks[0]["type"], "text");
    let text = blocks[0]["text"].as_str().unwrap();
    assert!(text.contains("spec-md"));
    assert!(text.contains("text-markdown"));
    assert!(text.contains("## Specification"));
}

#[test]
fn test_convert_document_anthropic_strategy_txt_envelope() {
    let doc = text_doc("notes.txt", "text/plain", "some notes");
    let blocks = convert_document_with_caps(&doc, &ModelCapabilities::default());
    assert_eq!(blocks.len(), 1);
    let text = blocks[0]["text"].as_str().unwrap();
    assert!(
        text.starts_with("<document"),
        "should be wrapped in envelope"
    );
}

#[test]
fn test_convert_document_anthropic_drop_no_content() {
    let doc = text_doc("empty.txt", "text/plain", "");
    let blocks = convert_document_with_caps(&doc, &ModelCapabilities::default());
    assert!(
        blocks.is_empty(),
        "should be dropped when no inline content"
    );
}

#[test]
fn test_convert_document_anthropic_drop_unsupported_mime() {
    let doc = binary_doc("photo.jpg", "image/jpeg", MIN_JPEG);
    let blocks = convert_document_with_caps(&doc, &caps_with(false, false, false, false));
    assert!(
        blocks.is_empty(),
        "image should be dropped for text-only model"
    );
}

#[test]
fn test_convert_document_json_text() {
    let doc = text_doc("settings.json", "application/json", r#"{"enabled":true}"#);
    let blocks = convert_document_with_caps(&doc, &ModelCapabilities::default());
    assert_eq!(blocks.len(), 1);
    assert_eq!(blocks[0]["type"], "text");
    assert!(blocks[0]["text"]
        .as_str()
        .unwrap()
        .contains(r#"{"enabled":true}"#));
}

#[test]
fn test_convert_document_does_not_encode_audio_as_document() {
    let doc = binary_doc("audio", "audio/wav", &[1, 2, 3]);
    let blocks = convert_document_with_caps(&doc, &caps_with(false, false, true, false));
    assert!(blocks.is_empty());
}

/// Edge case Go doesn't cover: a declared `capabilities` override is
/// authoritative, so the Claude image/PDF fallback must not kick in.
#[test]
fn caps_override_disables_claude_fallback() {
    let mut cfg = ModelConfig::new("anthropic", "claude-test");
    cfg.capabilities = Some(Default::default());
    let c = Client::bare(cfg, Default::default());
    assert!(c
        .convert_doc(&binary_doc("r.pdf", "application/pdf", MIN_PDF))
        .is_empty());
}

#[test]
fn test_parallel_tool_attachments_stay_in_native_results() {
    for beta in [false, true] {
        let mut a = tool_msg(
            "A",
            "",
            vec![
                text_part("error A"),
                doc_part(binary_doc("report.pdf", "application/pdf", b"%PDF")),
            ],
        );
        a.is_error = true;
        let msgs = [
            Message {
                tool_calls: vec![
                    ToolCall::function("A", "read_file", "{}"),
                    ToolCall::function("B", "read_file", "{}"),
                ],
                ..Message::assistant("")
            },
            tool_msg(
                "B",
                "",
                vec![text_part("image B"), image_data_part("image/png", "AQID")],
            ),
            a,
            Message::user("continue"),
        ];
        let wire = convert(&attachment_client(), &msgs, beta);
        assert_eq!(wire.len(), 3, "beta={beta}");
        assert_eq!(wire[1]["role"], "user");
        let results = wire[1]["content"].as_array().unwrap();
        assert_eq!(results.len(), 2);
        for (i, id) in ["B", "A"].into_iter().enumerate() {
            let r = &results[i];
            assert_eq!(r["type"], "tool_result");
            assert_eq!(r["tool_use_id"], id);
            assert_eq!(r["is_error"], id == "A");
            let content = r["content"].as_array().unwrap();
            assert_eq!(content.len(), 2);
            let (kind, data) = if id == "B" {
                ("image", "AQID")
            } else {
                ("document", "JVBERg==")
            };
            assert_eq!(content[1]["type"], kind);
            assert_eq!(content[1]["source"]["data"], data);
        }
    }
}

#[test]
fn test_beta_document_parts_in_messages_and_tool_results() {
    let c = attachment_client();
    let parts = vec![
        doc_part(text_doc("note", "text/plain", "hi")),
        doc_part(binary_doc("", "image/png", &[1])),
        doc_part(binary_doc("", "application/pdf", &[2])),
    ];
    let want = json!([
        {"type":"text","text":"<document-note-text-plain>\nhi\n</document-note-text-plain>"},
        {"type":"image","source":{"type":"base64","media_type":"image/png","data":"AQ=="}},
        {"type":"document","source":{"type":"base64","media_type":"application/pdf","data":"Ag=="}}
    ]);
    assert_eq!(Value::Array(c.user_multi_content(&parts, true)), want);
    let result = tool_result_block(&c, tool_msg("", "", parts));
    assert_eq!(result["content"], want);
}

fn report_tool_result() -> Message {
    tool_msg(
        "toolu_1",
        "created report",
        vec![
            text_part("created report"),
            doc_part(binary_doc("report.pdf", "application/pdf", b"%PDF")),
        ],
    )
}

#[test]
fn test_convert_tool_result_block_uses_claude_capability_fallback() {
    let c = store_client("anthropic", "claude-test", None);
    let block = tool_result_block(&c, report_tool_result());
    let content = block["content"].as_array().unwrap();
    assert_eq!(content.len(), 2);
    assert_eq!(content[1]["type"], "document");
}

#[test]
fn test_convert_tool_result_block_includes_document_attachments() {
    let block = tool_result_block(&attachment_client(), report_tool_result());
    assert_eq!(block["type"], "tool_result");
    let content = block["content"].as_array().unwrap();
    assert_eq!(content.len(), 2);
    assert_eq!(content[0]["type"], "text");
    assert_eq!(content[1]["type"], "document");
    assert_eq!(content[1]["source"]["type"], "base64");
    assert_eq!(content[1]["source"]["data"], "JVBERg==");
}

#[test]
fn test_convert_tool_result_block_never_sends_empty_content() {
    let block = tool_result_block(&attachment_client(), tool_msg("toolu_1", "   ", vec![]));
    assert_eq!(
        block["content"],
        json!([{"type": "text", "text": "(no output)"}])
    );
}

#[test]
fn test_convert_tool_result_block_includes_image_document_attachments() {
    let msg = tool_msg(
        "toolu_1",
        "screenshot",
        vec![
            text_part("screenshot"),
            doc_part(binary_doc("screenshot.png", "image/png", b"PNG")),
        ],
    );
    let block = tool_result_block(&attachment_client(), msg);
    let content = block["content"].as_array().unwrap();
    assert_eq!(content.len(), 2);
    assert_eq!(
        content[1],
        json!({"type": "image", "source": {"type": "base64", "media_type": "image/png", "data": "UE5H"}})
    );
}

// generated_media_placeholder_test.go: the runtime mirrors each stripped
// artifact's placeholder into Content, which is all the converter reads for
// assistant text.

const PLACEHOLDER: &str = "[Generated media omitted from history 1/1: cat.png (image/png)]";
const PLACEHOLDER_1: &str = "[Generated media omitted from history 1/2: cat.png (image/png)]";
const PLACEHOLDER_2: &str = "[Generated media omitted from history 2/2: dog.jpg (image/jpeg)]";

fn assistant_with_parts(content: String, texts: &[&str]) -> Message {
    Message {
        role: MessageRole::Assistant,
        multi_content: texts.iter().map(|t| text_part(t)).collect(),
        ..Message::assistant(&content)
    }
}

fn media_only() -> Message {
    assistant_with_parts(PLACEHOLDER.into(), &[PLACEHOLDER])
}

fn mixed() -> Message {
    assistant_with_parts(
        format!("here you go\n{PLACEHOLDER}"),
        &["here you go", PLACEHOLDER],
    )
}

fn media_only_multi() -> Message {
    assistant_with_parts(
        format!("{PLACEHOLDER_1}\n{PLACEHOLDER_2}"),
        &[PLACEHOLDER_1, PLACEHOLDER_2],
    )
}

fn mixed_multi() -> Message {
    assistant_with_parts(
        format!("here you go\n{PLACEHOLDER_1}\n{PLACEHOLDER_2}"),
        &["here you go", PLACEHOLDER_1, PLACEHOLDER_2],
    )
}

/// The single text block of the only converted message.
fn only_text(msg: Message, beta: bool) -> String {
    let out = convert(
        &store_client("anthropic", "claude-sonnet-4-5", None),
        &[msg],
        beta,
    );
    assert_eq!(out.len(), 1, "the placeholder turn must not be dropped");
    assert_eq!(out[0]["role"], "assistant");
    let content = out[0]["content"].as_array().unwrap();
    assert_eq!(content.len(), 1, "one text block from Content");
    assert_eq!(content[0]["type"], "text");
    content[0]["text"].as_str().unwrap().to_owned()
}

#[test]
fn test_convert_messages_generated_media_placeholder_media_only() {
    assert_eq!(only_text(media_only(), false), PLACEHOLDER);
}

#[test]
fn test_convert_messages_generated_media_placeholder_mixed() {
    let text = only_text(mixed(), false);
    assert!(text.contains("here you go"));
    assert!(text.contains(PLACEHOLDER));
}

#[test]
fn test_convert_beta_messages_generated_media_placeholder_media_only() {
    assert_eq!(only_text(media_only(), true), PLACEHOLDER);
}

#[test]
fn test_convert_beta_messages_generated_media_placeholder_mixed() {
    let text = only_text(mixed(), true);
    assert!(text.contains("here you go"));
    assert!(text.contains(PLACEHOLDER));
}

#[test]
fn test_convert_messages_generated_media_placeholder_multiple_artifacts_media_only() {
    let text = only_text(media_only_multi(), false);
    assert!(text.contains(PLACEHOLDER_1));
    assert!(text.contains(PLACEHOLDER_2));
}

#[test]
fn test_convert_messages_generated_media_placeholder_multiple_artifacts_mixed() {
    let text = only_text(mixed_multi(), false);
    assert!(text.contains("here you go"));
    assert!(text.contains(PLACEHOLDER_1));
    assert!(text.contains(PLACEHOLDER_2));
}
