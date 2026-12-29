//! OpenAI Responses document attachment conversion.

use base64::Engine;
use ruagent_core::chat::Document;
use ruagent_platform::attachment::{decide, txt_envelope, Strategy};
use serde_json::{json, Value};

use crate::modelinfo::ModelCapabilities;

/// Converts one document to Responses API input content blocks.
pub(crate) fn convert_document(doc: &Document, caps: &ModelCapabilities) -> Vec<Value> {
    match decide(doc, caps).0 {
        Strategy::Drop => Vec::new(),
        Strategy::Txt => vec![json!({
            "type": "input_text",
            "text": txt_envelope(&doc.name, &doc.mime_type, &doc.source.inline_text),
        })],
        Strategy::B64 => binary_parts(doc),
    }
}

fn binary_parts(doc: &Document) -> Vec<Value> {
    let mime = doc.mime_type.to_ascii_lowercase();
    let data = base64::engine::general_purpose::STANDARD.encode(&doc.source.inline_data);
    let uri = format!("data:{};base64,{data}", doc.mime_type);
    if mime.starts_with("image/") {
        vec![json!({"type": "input_image", "image_url": uri, "detail": "auto"})]
    } else if mime == "application/pdf" {
        vec![json!({"type": "input_file", "file_data": uri, "filename": doc.name})]
    } else {
        Vec::new()
    }
}
