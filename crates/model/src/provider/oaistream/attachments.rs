//! OpenAI Chat Completions document attachment conversion.

use base64::Engine;
use ruagent_core::chat::Document;
use ruagent_platform::attachment::{decide, txt_envelope, Strategy};

use super::messages::DocumentConverter;
use super::types::{ContentPart, FileParam, InputAudio};
use crate::modelinfo::ModelCapabilities;

pub struct OpenAIDocuments;

impl DocumentConverter for OpenAIDocuments {
    fn convert(&self, doc: &Document, caps: &ModelCapabilities) -> Vec<ContentPart> {
        match decide(doc, caps).0 {
            Strategy::Drop => Vec::new(),
            Strategy::Txt => vec![ContentPart::text(txt_envelope(
                &doc.name,
                &doc.mime_type,
                &doc.source.inline_text,
            ))],
            Strategy::B64 => binary_parts(doc),
        }
    }
}

fn binary_parts(doc: &Document) -> Vec<ContentPart> {
    let mime = doc.mime_type.to_ascii_lowercase();
    let encoded = base64::engine::general_purpose::STANDARD.encode(&doc.source.inline_data);
    if mime.starts_with("image/") {
        return vec![ContentPart::image(
            format!("data:{};base64,{encoded}", doc.mime_type),
            "",
        )];
    }
    if mime == "application/pdf" {
        return vec![ContentPart::File {
            file: FileParam {
                file_data: Some(format!("data:{};base64,{encoded}", doc.mime_type)),
                filename: Some(doc.name.clone()),
            },
            prompt_cache_breakpoint: None,
        }];
    }
    let format = match mime.as_str() {
        "audio/wav" | "audio/x-wav" | "audio/wave" | "audio/vnd.wave" => Some("wav"),
        "audio/mp3" | "audio/mpeg" => Some("mp3"),
        _ => None,
    };
    format
        .map(|format| {
            vec![ContentPart::InputAudio {
                input_audio: InputAudio {
                    data: encoded,
                    format: format.to_owned(),
                },
                prompt_cache_breakpoint: None,
            }]
        })
        .unwrap_or_default()
}
