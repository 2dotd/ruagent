//! Port of docker-agent `pkg/agui/content.go`: the validated content parts
//! of a user or tool message — a string or a list of AG-UI 1.0 content parts,
//! with the media parts decoded, bounded and materialized as documents.
//!
//! The materialization goes through `ruagent_platform::promptattach` (Go
//! `pkg/promptattach`), the workspace port of the attachment pipeline.
//!
//! No `docker-agent` `*_test.go` covers `content.go` directly; the Go tests
//! are the server-level ones in `attachments_test.go` (mapped in
//! `docs/port/serve-agui.md`). The Rust tests below derive from the Go
//! semantics, as with the SDK wire types in `events.rs`.

use ruagent_core::chat::{Document, DocumentSource, MessagePart, MessagePartType};
use ruagent_platform::promptattach::{self, mediatype, PromptAttachError};
use serde_json::Value;

/// AG-UI 1.0 part source types. The SDK has no constant for file.
pub const SOURCE_DATA: &str = "data";
pub const SOURCE_URL: &str = "url";
pub const SOURCE_FILE: &str = "file";

/// SDK `types.InputContentType*`.
pub const CONTENT_TYPE_TEXT: &str = "text";
pub const CONTENT_TYPE_BINARY: &str = "binary";
pub const CONTENT_TYPE_IMAGE: &str = "image";
pub const CONTENT_TYPE_AUDIO: &str = "audio";
pub const CONTENT_TYPE_VIDEO: &str = "video";
pub const CONTENT_TYPE_DOCUMENT: &str = "document";

/// `unknownKind` names a part of a type this version does not know, whose
/// content is never read.
pub const UNKNOWN_KIND: &str = "unknown";

/// Go `mediaKinds`.
pub const MEDIA_KINDS: [&str; 4] = [
    CONTENT_TYPE_IMAGE,
    CONTENT_TYPE_AUDIO,
    CONTENT_TYPE_VIDEO,
    CONTENT_TYPE_DOCUMENT,
];

/// `maxMediaParts` bounds the media parts a request adds to its thread: each
/// one is materialized, an image resized, on the request path, then stored.
/// The body limit bounds their bytes.
pub const MAX_MEDIA_PARTS: usize = 32;

/// Go `countMedia`: the parts of `parts` that materialization processes; URL
/// and file sources are skipped as they are.
pub fn count_media(parts: &[ContentPart]) -> usize {
    parts
        .iter()
        .filter(|p| p.is_media() && p.skip.is_empty())
        .count()
}

/// Go `contentPart`: a validated content part. A media part holds its decoded
/// bytes, or the reason it cannot be used.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ContentPart {
    pub kind: String,
    pub text: String,
    /// `mime_type` is declared by the source, or by its data URI.
    pub mime_type: String,
    pub data: Vec<u8>,
    /// `skip` says why a media part is not used; its source is never kept.
    pub skip: String,
}

impl ContentPart {
    /// Go `contentPart.isMedia`.
    pub fn is_media(&self) -> bool {
        self.kind != CONTENT_TYPE_TEXT
    }
}

/// Go `decodeContent`: validates the content of a user or tool message: a
/// string or a list of AG-UI 1.0 content parts. Parts' id, metadata and
/// unknown fields are ignored. Errors never quote a source value.
pub fn decode_content(content: &Value) -> Result<Vec<ContentPart>, String> {
    match content {
        Value::Null => Ok(Vec::new()),
        Value::String(text) => Ok(vec![ContentPart {
            kind: CONTENT_TYPE_TEXT.into(),
            text: text.clone(),
            ..Default::default()
        }]),
        Value::Array(items) => {
            let mut parts = Vec::with_capacity(items.len());
            for (i, item) in items.iter().enumerate() {
                parts.push(decode_part(item).map_err(|e| format!("content[{i}]: {e}"))?);
            }
            Ok(parts)
        }
        _ => Err("content must be a string or a list of content parts".into()),
    }
}

fn decode_part(item: &Value) -> Result<ContentPart, String> {
    let fields = item.as_object().ok_or("must be an object")?;
    let kind = match fields.get("type").and_then(Value::as_str) {
        Some(kind) => kind,
        None => return Err("type must be a string".into()),
    };
    if kind == CONTENT_TYPE_TEXT {
        let text = fields
            .get("text")
            .and_then(Value::as_str)
            .ok_or("text must be a string")?;
        return Ok(ContentPart {
            kind: kind.into(),
            text: text.into(),
            ..Default::default()
        });
    }
    if kind == CONTENT_TYPE_BINARY {
        return Ok(ContentPart {
            kind: UNKNOWN_KIND.into(),
            skip: "the \"binary\" part is retired in AG-UI 1.0".into(),
            ..Default::default()
        });
    }
    if !MEDIA_KINDS.contains(&kind) {
        // Skipped, as AG-UI has a reader strip a union member it does not
        // recognise. The type is the client's: bounded, quoted. Go's `%.64q`
        // truncates to 64 characters; Rust's Debug quoting matches %q.
        let truncated: String = kind.chars().take(64).collect();
        return Ok(ContentPart {
            kind: UNKNOWN_KIND.into(),
            skip: format!("type {truncated:?} is unknown"),
            ..Default::default()
        });
    }

    let source = fields
        .get("source")
        .and_then(Value::as_object)
        .ok_or("source must be an object")?;
    let source_type = source.get("type").and_then(Value::as_str).unwrap_or("");
    let value = source
        .get("value")
        .and_then(Value::as_str)
        .ok_or("source.value must be a string")?;
    let mut part = ContentPart {
        kind: kind.into(),
        ..Default::default()
    };
    // null is how some clients write an absent optional field.
    if let Some(raw) = source.get("mimeType") {
        if !raw.is_null() {
            let mime_type = raw.as_str().ok_or("source.mimeType must be a string")?;
            mediatype::parse_media_type(mime_type)
                .map_err(|_| "source.mimeType is not a valid MIME type".to_string())?;
            part.mime_type = mime_type.into();
        }
    }

    match source_type {
        SOURCE_DATA => {
            if part.mime_type.is_empty() {
                return Err("source.mimeType is required for a data source".into());
            }
            match promptattach::decode_base64(value) {
                Ok(data) => part.data = data,
                Err(err) => part.skip = skip_reason(&err),
            }
        }
        SOURCE_URL => {
            if !has_prefix_fold(value, "data:") {
                part.skip = "URL sources are not fetched".into();
                return Ok(part);
            }
            match promptattach::decode_data_uri(value) {
                Ok((mime_type, data)) => {
                    if part.mime_type.is_empty() {
                        part.mime_type = mime_type;
                    }
                    part.data = data;
                }
                Err(err) => part.skip = skip_reason(&err),
            }
        }
        SOURCE_FILE => {
            // A handle is opaque: never fetched, parsed or echoed.
            part.skip = "file sources are not resolved".into();
        }
        _ => return Err("source.type must be one of data, url, file".into()),
    }
    Ok(part)
}

/// Go `hasContent`: reports whether parts give the model something to answer.
pub fn has_content(parts: &[ContentPart]) -> bool {
    parts
        .iter()
        .any(|p| p.is_media() || !p.text.trim().is_empty())
}

/// Go `attachments`: the content of messages, as stored: their text, and the
/// parts the model gets when a media part is used. The runtime gives the
/// hooks the text of both, text documents included.
#[derive(Debug, Default)]
pub struct Attachments {
    /// `texts` is the text of each message: text parts, placeholders and
    /// notes.
    pub texts: Vec<String>,
    pub parts: Vec<MessagePart>,
    pub used: bool,
    /// `warnings` name the skipped parts, never their content.
    pub warnings: Vec<String>,
    /// `offset` numbers the parts of merged messages as one prompt.
    pub offset: usize,
}

impl Attachments {
    /// Go `attachments.add`: materializes the parts of the message at index
    /// `msg_index` of the input. It returns the text of the message: text
    /// parts, placeholders and notes.
    pub fn add(&mut self, msg_index: usize, parts: &[ContentPart]) -> String {
        let mut texts: Vec<String> = Vec::new();
        let append_text = |texts: &mut Vec<String>, parts: &mut Vec<MessagePart>, text: &str| {
            if text.is_empty() {
                return;
            }
            texts.push(text.to_string());
            parts.push(MessagePart {
                kind: Some(MessagePartType::Text),
                text: text.to_string(),
                image_url: None,
                file: None,
                document: None,
            });
        };
        let mut markers: Vec<String> = Vec::new();
        for (i, p) in parts.iter().enumerate() {
            if !p.is_media() {
                append_text(&mut texts, &mut self.parts, &p.text);
                continue;
            }
            let n = self.offset + i;
            match materialize(p) {
                Err(reason) => {
                    append_text(
                        &mut texts,
                        &mut self.parts,
                        &format!("[Attachment: {} {n} (content unavailable)]", p.kind),
                    );
                    self.warnings.push(format!(
                        "messages[{msg_index}].content[{i}]: {} part skipped: {reason}",
                        p.kind
                    ));
                    continue;
                }
                Ok((doc, note)) => {
                    self.used = true;
                    self.parts.push(MessagePart {
                        kind: Some(MessagePartType::Document),
                        document: Some(doc),
                        text: String::new(),
                        image_url: None,
                        file: None,
                    });
                    append_text(&mut texts, &mut self.parts, &note);
                    markers.push(format!("[Attachment: {} {n}]", p.kind));
                }
            }
        }
        self.offset += parts.len();
        // A media-only message keeps some text: once the model's modalities
        // strip its parts, an empty message is refused, and replayed on every
        // turn.
        if texts.concat().trim().is_empty() {
            for marker in &markers {
                append_text(&mut texts, &mut self.parts, marker);
            }
        }
        let text = texts.join("\n");
        self.texts.push(text.clone());
        text
    }

    /// Go `attachments.multiContent`: the parts to store, or `None` when the
    /// messages are text only: the stored message then looks as it did before
    /// attachments.
    pub fn multi_content(&self) -> Option<Vec<MessagePart>> {
        if !self.used {
            return None;
        }
        Some(self.parts.clone())
    }
}

/// Go `materialize`: turns a media part into a document, or returns why it
/// cannot.
fn materialize(p: &ContentPart) -> Result<(Document, String), String> {
    if !p.skip.is_empty() {
        return Err(p.skip.clone());
    }
    let media_type = mediatype::parse_media_type(&p.mime_type)
        .map(|(t, _)| t)
        .unwrap_or_default();
    let mut kind = p.kind.clone();
    if kind == CONTENT_TYPE_DOCUMENT && media_type.starts_with("audio/") {
        kind = CONTENT_TYPE_AUDIO.into();
    }
    match kind.as_str() {
        CONTENT_TYPE_IMAGE | CONTENT_TYPE_VIDEO => {
            if !media_type.starts_with(&format!("{kind}/")) {
                return Err("the MIME type does not match the part type".into());
            }
            // An SVG image is XML: it would reach the model as text.
            if promptattach::is_text(&media_type) {
                return Err(format!("the {kind} format is not supported"));
            }
        }
        CONTENT_TYPE_AUDIO => {
            let (canonical, ok) = promptattach::audio_mime(&p.mime_type);
            if !ok {
                return Err("the audio MIME type is not supported".into());
            }
            if p.data.is_empty() {
                return Err("the audio is empty".into());
            }
            let doc = Document {
                name: kind.clone(),
                mime_type: canonical,
                size: p.data.len() as i64,
                source: DocumentSource {
                    inline_data: p.data.clone(),
                    ..Default::default()
                },
            };
            return Ok((doc, promptattach::AUDIO_NOTE.into()));
        }
        _ => {}
    }
    promptattach::document(
        &kind,
        &p.mime_type,
        DocumentSource {
            inline_data: p.data.clone(),
            ..Default::default()
        },
    )
    .map_err(|err| skip_reason(&err))
}

/// Go `skipReason`: the warning text of a materialization failure; never the
/// part's content.
pub fn skip_reason(err: &PromptAttachError) -> String {
    match err {
        PromptAttachError::Undecodable(_) => "the image cannot be decoded".into(),
        PromptAttachError::TooManyPixels => "the image has too many pixels".into(),
        PromptAttachError::InvalidText => "the text is not valid UTF-8 or is too large".into(),
        PromptAttachError::TooLarge => "the content is too large".into(),
        PromptAttachError::InvalidMimeType(_) => "the MIME type is invalid".into(),
        PromptAttachError::InvalidEncoding(_) => {
            "the data is not valid base64 or a valid data URI".into()
        }
    }
}

/// Go `hasPrefixFold`: an ASCII case-insensitive prefix check.
fn has_prefix_fold(s: &str, prefix: &str) -> bool {
    s.len() >= prefix.len() && s[..prefix.len()].eq_ignore_ascii_case(prefix)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    // A valid 1x1 transparent PNG, the Go tests' `pngImage` stand-in.
    const PNG_B64: &str = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mP8z8BQDwAEhQGAhKmMIQAAAABJRU5ErkJggg==";

    fn data_part(kind: &str, mime: &str, value: &str) -> Value {
        json!({"type": kind, "source": {"type": "data", "value": value, "mimeType": mime}})
    }

    // Go decodeContent: a string is one text part.
    #[test]
    fn decode_content_string() {
        let parts = decode_content(&json!("hello")).unwrap();
        assert_eq!(parts.len(), 1);
        assert_eq!(parts[0].kind, CONTENT_TYPE_TEXT);
        assert_eq!(parts[0].text, "hello");
        assert!(!parts[0].is_media());
    }

    // Go decodeContent: nil content is empty.
    #[test]
    fn decode_content_null() {
        assert!(decode_content(&Value::Null).unwrap().is_empty());
    }

    // Go decodeContent: a list validates each part, errors numbered.
    #[test]
    fn decode_content_list_and_error_numbering() {
        let parts = decode_content(&json!([
            {"type": "text", "text": "one"},
            {"type": "text", "text": "two"},
        ]))
        .unwrap();
        assert_eq!(parts.len(), 2);
        let err = decode_content(&json!([{"type": "text", "text": "one"}, 3])).unwrap_err();
        assert_eq!(err, "content[1]: must be an object");
    }

    // Go decodeContent: anything else is refused.
    #[test]
    fn decode_content_refuses_other_shapes() {
        let err = decode_content(&json!(42)).unwrap_err();
        assert_eq!(err, "content must be a string or a list of content parts");
    }

    // Go decodePart: a text part needs its string.
    #[test]
    fn decode_part_text_needs_string() {
        let err = decode_part(&json!({"type": "text"})).unwrap_err();
        assert_eq!(err, "text must be a string");
    }

    // Go decodePart: the retired binary part is skipped, not read.
    #[test]
    fn decode_part_binary_is_retired() {
        let part =
            decode_part(&json!({"type": "binary", "source": {"type": "data", "value": "!!"}}))
                .unwrap();
        assert_eq!(part.kind, UNKNOWN_KIND);
        assert_eq!(part.skip, "the \"binary\" part is retired in AG-UI 1.0");
    }

    // Go decodePart: an unknown type is skipped, bounded and quoted. Go's
    // `%.64q` truncates to 64 characters, then quotes; the whole message
    // stays bounded.
    #[test]
    fn decode_part_unknown_type_is_quoted_and_bounded() {
        let long = "x".repeat(100);
        let part =
            decode_part(&json!({"type": long, "source": {"type": "data", "value": "!!"}})).unwrap();
        assert_eq!(part.kind, UNKNOWN_KIND);
        let truncated = "x".repeat(64);
        assert_eq!(
            part.skip,
            format!("type {truncated:?} is unknown"),
            "{}",
            part.skip
        );
    }

    // Go decodePart: the source shapes and their refusals.
    #[test]
    fn decode_part_source_refusals() {
        let err = decode_part(&json!({"type": "image"})).unwrap_err();
        assert_eq!(err, "source must be an object");
        let err = decode_part(&json!({"type": "image", "source": {"type": "data"}})).unwrap_err();
        assert_eq!(err, "source.value must be a string");
        let err = decode_part(&json!({
            "type": "image",
            "source": {"type": "data", "value": "!!", "mimeType": 3}
        }))
        .unwrap_err();
        assert_eq!(err, "source.mimeType must be a string");
        let err = decode_part(&json!({
            "type": "image",
            "source": {"type": "data", "value": "!!", "mimeType": "not a mime"}
        }))
        .unwrap_err();
        assert_eq!(err, "source.mimeType is not a valid MIME type");
        let err = decode_part(&json!({
            "type": "image",
            "source": {"type": "s3", "value": "bucket/a.png"}
        }))
        .unwrap_err();
        assert_eq!(err, "source.type must be one of data, url, file");
    }

    // Go decodePart: a data source needs its MIME type; null is absent.
    #[test]
    fn decode_part_data_source() {
        let err = decode_part(&json!({
            "type": "image",
            "source": {"type": "data", "value": PNG_B64}
        }))
        .unwrap_err();
        assert_eq!(err, "source.mimeType is required for a data source");

        let part = decode_part(&data_part("image", "image/png", PNG_B64)).unwrap();
        assert!(!part.data.is_empty());
        assert!(part.skip.is_empty());

        // Bad base64 is a skip, not an error: the part is never used.
        let part = decode_part(&data_part("image", "image/png", "not base64!!")).unwrap();
        assert_eq!(
            part.skip,
            "the data is not valid base64 or a valid data URI"
        );
    }

    // Go decodePart: URL sources are not fetched; data URIs are decoded.
    #[test]
    fn decode_part_url_source() {
        let part = decode_part(&json!({
            "type": "image",
            "source": {"type": "url", "value": "https://example.com/a.png"}
        }))
        .unwrap();
        assert_eq!(part.skip, "URL sources are not fetched");

        let part = decode_part(&json!({
            "type": "image",
            "source": {"type": "url", "value": format!("data:image/png;base64,{PNG_B64}")}
        }))
        .unwrap();
        assert!(part.skip.is_empty());
        assert_eq!(part.mime_type, "image/png");
        assert!(!part.data.is_empty());

        // The prefix check is case-insensitive (Go EqualFold).
        let part = decode_part(&json!({
            "type": "image",
            "source": {"type": "url", "value": format!("DATA:image/png;base64,{PNG_B64}")}
        }))
        .unwrap();
        assert!(part.skip.is_empty(), "{}", part.skip);
    }

    // Go decodePart: a file handle is opaque.
    #[test]
    fn decode_part_file_source_is_opaque() {
        let part = decode_part(&json!({
            "type": "image",
            "source": {"type": "file", "value": "handle-1"}
        }))
        .unwrap();
        assert_eq!(part.skip, "file sources are not resolved");
        assert!(part.data.is_empty());
    }

    // Go countMedia/hasContent.
    #[test]
    fn count_media_and_has_content() {
        let parts = vec![
            ContentPart {
                kind: CONTENT_TYPE_TEXT.into(),
                text: "hi".into(),
                ..Default::default()
            },
            ContentPart {
                kind: CONTENT_TYPE_IMAGE.into(),
                ..Default::default()
            },
            ContentPart {
                kind: CONTENT_TYPE_IMAGE.into(),
                skip: "skipped".into(),
                ..Default::default()
            },
        ];
        assert_eq!(count_media(&parts), 1);
        assert!(has_content(&parts));
        // A blank text part is no content.
        assert!(!has_content(&[ContentPart {
            kind: CONTENT_TYPE_TEXT.into(),
            text: "   ".into(),
            ..Default::default()
        }]));
    }

    // Go attachments.add: text-only messages stay text.
    #[test]
    fn attachments_text_only() {
        let mut a = Attachments::default();
        let text = a.add(
            0,
            &[ContentPart {
                kind: CONTENT_TYPE_TEXT.into(),
                text: "hello".into(),
                ..Default::default()
            }],
        );
        assert_eq!(text, "hello");
        assert!(!a.used);
        assert!(a.multi_content().is_none());
        assert_eq!(a.texts, vec!["hello".to_string()]);
    }

    // Go attachments.add: an image part becomes a document, with its marker.
    #[test]
    fn attachments_image_part_materializes() {
        let part = decode_part(&data_part("image", "image/png", PNG_B64)).unwrap();
        let mut a = Attachments::default();
        let text = a.add(0, &[part]);
        assert!(a.used);
        assert_eq!(a.parts.len(), 2);
        assert_eq!(a.parts[0].kind, Some(MessagePartType::Document));
        assert_eq!(a.parts[1].text, "[Attachment: image 0]");
        assert_eq!(text, "[Attachment: image 0]");
        let stored = a.multi_content().unwrap();
        assert_eq!(stored.len(), 2);
    }

    // Go attachments.add: a skipped part leaves a placeholder and a warning,
    // never its content.
    #[test]
    fn attachments_skipped_part() {
        let part = ContentPart {
            kind: CONTENT_TYPE_IMAGE.into(),
            skip: "URL sources are not fetched".into(),
            ..Default::default()
        };
        let mut a = Attachments::default();
        let text = a.add(0, &[part]);
        assert!(!a.used);
        assert_eq!(text, "[Attachment: image 0 (content unavailable)]");
        assert_eq!(
            a.warnings,
            vec!["messages[0].content[0]: image part skipped: URL sources are not fetched"]
        );
    }

    // Go attachments.add: merged messages number their parts as one prompt.
    #[test]
    fn attachments_batch_numbers_parts() {
        let skipped = || ContentPart {
            kind: CONTENT_TYPE_IMAGE.into(),
            skip: "no".into(),
            ..Default::default()
        };
        let mut a = Attachments::default();
        a.add(0, &[skipped(), skipped()]);
        let text = a.add(1, &[skipped()]);
        assert_eq!(text, "[Attachment: image 2 (content unavailable)]");
    }

    // Go materialize: the MIME type must match the part type.
    #[test]
    fn materialize_checks_mime_against_kind() {
        let err = materialize(&ContentPart {
            kind: CONTENT_TYPE_IMAGE.into(),
            mime_type: "application/pdf".into(),
            ..Default::default()
        })
        .unwrap_err();
        assert_eq!(err, "the MIME type does not match the part type");
    }

    // Go materialize: an SVG image is XML, refused as text.
    #[test]
    fn materialize_refuses_svg_images() {
        let err = materialize(&ContentPart {
            kind: CONTENT_TYPE_IMAGE.into(),
            mime_type: "image/svg+xml".into(),
            ..Default::default()
        })
        .unwrap_err();
        assert_eq!(err, "the image format is not supported");
    }

    // Go materialize: a document part carrying audio MIME is audio.
    #[test]
    fn materialize_document_with_audio_mime_is_audio() {
        let (doc, note) = materialize(&ContentPart {
            kind: CONTENT_TYPE_DOCUMENT.into(),
            mime_type: "audio/mpeg".into(),
            data: vec![1, 2, 3],
            ..Default::default()
        })
        .unwrap();
        assert_eq!(doc.name, CONTENT_TYPE_AUDIO);
        assert!(note.contains("Audio attachment supplied"));
    }

    // Go materialize: audio needs a supported MIME and non-empty data. Any
    // `audio/*` MIME is supported (Go `AudioMIME` canonicalizes it); a
    // non-audio MIME is not.
    #[test]
    fn materialize_audio_refusals() {
        let err = materialize(&ContentPart {
            kind: CONTENT_TYPE_AUDIO.into(),
            mime_type: "text/plain".into(),
            data: vec![1],
            ..Default::default()
        })
        .unwrap_err();
        assert_eq!(err, "the audio MIME type is not supported");
        let err = materialize(&ContentPart {
            kind: CONTENT_TYPE_AUDIO.into(),
            mime_type: "audio/mpeg".into(),
            ..Default::default()
        })
        .unwrap_err();
        assert_eq!(err, "the audio is empty");
    }

    // Go skipReason maps the promptattach errors to warning text.
    #[test]
    fn skip_reason_maps_errors() {
        assert_eq!(
            skip_reason(&PromptAttachError::TooLarge),
            "the content is too large"
        );
        assert_eq!(
            skip_reason(&PromptAttachError::TooManyPixels),
            "the image has too many pixels"
        );
        assert_eq!(
            skip_reason(&PromptAttachError::InvalidEncoding("")),
            "the data is not valid base64 or a valid data URI"
        );
        assert_eq!(
            skip_reason(&PromptAttachError::Undecodable("boom".into())),
            "the image cannot be decoded"
        );
    }

    // Go hasPrefixFold.
    #[test]
    fn has_prefix_fold_is_case_insensitive() {
        assert!(has_prefix_fold("DATA:image/png", "data:"));
        assert!(!has_prefix_fold("data", "data:"));
        assert!(!has_prefix_fold("x-data:", "data:"));
    }
}
