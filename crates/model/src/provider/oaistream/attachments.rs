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
        let (strategy, reason) = decide(doc, caps);
        match strategy {
            Strategy::Drop => {
                tracing::warn!(%reason, doc = %doc.name, "attachment dropped");
                Vec::new()
            }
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
    if !mime.starts_with("audio/") {
        tracing::warn!(mime = %doc.mime_type, doc = %doc.name, "oaistream: unsupported binary attachment for Chat Completions endpoint — dropping");
        return Vec::new();
    }
    let Some(format) = input_audio_format(&mime) else {
        tracing::warn!(mime = %doc.mime_type, doc = %doc.name, "oaistream: unsupported audio format for Chat Completions endpoint — dropping");
        return Vec::new();
    };
    vec![ContentPart::InputAudio {
        input_audio: InputAudio {
            data: encoded,
            format: format.to_owned(),
        },
        prompt_cache_breakpoint: None,
    }]
}

/// Go `inputAudioFormat`: the media type without parameters
/// (`mime.ParseMediaType`) picks the Chat Completions audio format.
fn input_audio_format(mime: &str) -> Option<&'static str> {
    match mime.split(';').next().unwrap_or("").trim() {
        "audio/wav" | "audio/x-wav" | "audio/wave" | "audio/vnd.wave" => Some("wav"),
        "audio/mp3" | "audio/mpeg" => Some("mp3"),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::input_audio_format;

    #[test]
    fn input_audio_format_ignores_parameters() {
        assert_eq!(input_audio_format("audio/wav; codecs=1"), Some("wav"));
        assert_eq!(input_audio_format("audio/mpeg"), Some("mp3"));
        assert_eq!(input_audio_format("audio/ogg"), None);
    }
}
