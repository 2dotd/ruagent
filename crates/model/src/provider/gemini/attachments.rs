//! Port of `gemini/attachments.go`.
//!
//! Document routing (Go `pkg/attachment`: `Decide` + `TXTEnvelope`) is
//! `ruagent_platform::attachment::{decide, txt_envelope}`, wired in directly;
//! `convert_document` branches on the routed [`Strategy`] exactly like Go's
//! `convertDocument`.

use base64::Engine as _;
use ruagent_core::chat::{Document, MessageImageUrl};
use ruagent_platform::attachment::{decide, txt_envelope, Strategy};
use ruagent_platform::modelinfo::ModelCapabilities;
use serde_json::{json, Value};

/// Go `convertDocument`: converts a [`Document`] to Interactions content
/// according to the model's capabilities; `None` for dropped documents.
pub fn convert_document(doc: &Document, caps: &ModelCapabilities) -> Option<Value> {
    let (strategy, reason) = decide(doc, caps);
    match strategy {
        Strategy::Drop => {
            tracing::warn!(reason, doc = %doc.name, "attachment dropped");
            None
        }
        Strategy::B64 => Some(media_content(
            &doc.mime_type,
            &base64::engine::general_purpose::STANDARD.encode(&doc.source.inline_data),
        )),
        Strategy::Txt => Some(text_content(&txt_envelope(
            &doc.name,
            &doc.mime_type,
            &doc.source.inline_text,
        ))),
    }
}

/// Go `textContent`.
pub fn text_content(text: &str) -> Value {
    json!({"type": "text", "text": text})
}

/// Go `mediaContent`: wraps base64 data in the content type matching its
/// MIME type.
pub fn media_content(mime_type: &str, data: &str) -> Value {
    let kind = if mime_type.starts_with("image/") {
        "image"
    } else if mime_type.starts_with("audio/") {
        "audio"
    } else if mime_type.starts_with("video/") {
        "video"
    } else {
        "document"
    };
    json!({"type": kind, "data": data, "mime_type": mime_type})
}

/// Go `imageURLContent`: converts a base64 data URL to image content.
/// Remote URLs are not supported.
pub fn image_url_content(image_url: Option<&MessageImageUrl>) -> Option<Value> {
    let image_url = image_url?;
    let (header, data) = image_url.url.split_once(',')?;
    if data.is_empty() {
        return None;
    }
    let media_type = header.strip_prefix("data:")?;
    let mime_type = media_type.strip_suffix(";base64")?;
    let mime_type = if mime_type.is_empty() {
        "image/jpeg"
    } else {
        mime_type
    };
    Some(media_content(mime_type, data))
}

#[cfg(test)]
mod tests {
    use super::*;
    use base64::engine::general_purpose::STANDARD;
    use ruagent_core::chat::DocumentSource;
    use ruagent_platform::modelinfo::caps_with;

    /// Go `minJPEG`: a minimal JPEG magic-byte header for use in tests.
    const MIN_JPEG: [u8; 4] = [0xFF, 0xD8, 0xFF, 0xE0];

    fn b64(data: &[u8]) -> String {
        STANDARD.encode(data)
    }

    fn doc(name: &str, mime_type: &str, source: DocumentSource) -> Document {
        Document {
            name: name.to_owned(),
            mime_type: mime_type.to_owned(),
            source,
            ..Default::default()
        }
    }

    /// Go `TestConvertDocumentGemini_StrategyB64_Image`: an image document
    /// with InlineData and a vision-capable model produces an image part
    /// (not a text part).
    #[test]
    fn convert_document_strategy_b64_image() {
        let doc = doc(
            "photo.jpg",
            "image/jpeg",
            DocumentSource {
                inline_data: MIN_JPEG.to_vec(),
                ..Default::default()
            },
        );
        let vision = caps_with(true, true, false, false);
        let part = convert_document(&doc, &vision).expect("non-nil part for B64 image");
        assert_eq!(part["type"], json!("image"), "expected image content, not text");
        assert_eq!(part["data"], json!(b64(&MIN_JPEG)));
        assert_eq!(part["mime_type"], json!("image/jpeg"));
    }

    /// Go `TestConvertDocumentGemini_StrategyB64_ImageDropped`: an image is
    /// dropped when the model does not support vision.
    #[test]
    fn convert_document_strategy_b64_image_dropped() {
        let doc = doc(
            "photo.jpg",
            "image/jpeg",
            DocumentSource {
                inline_data: MIN_JPEG.to_vec(),
                ..Default::default()
            },
        );
        let text_only = caps_with(false, false, false, false);
        assert!(
            convert_document(&doc, &text_only).is_none(),
            "image should be dropped for text-only model"
        );
    }

    /// Go `TestConvertDocumentGemini_StrategyTXT`: a text document becomes a
    /// text part whose envelope carries the name- and MIME-derived slug.
    #[test]
    fn convert_document_strategy_txt() {
        let doc = doc(
            "readme.md",
            "text/markdown",
            DocumentSource {
                inline_text: "# Read Me".to_owned(),
                ..Default::default()
            },
        );
        let part =
            convert_document(&doc, &ModelCapabilities::default()).expect("non-nil part");
        assert_eq!(part["type"], json!("text"));
        let text = part["text"].as_str().expect("text");
        assert!(text.contains("readme-md"), "{text}");
        assert!(text.contains("text-markdown"), "{text}");
        assert!(text.contains("# Read Me"), "{text}");
    }

    /// Go `TestConvertDocumentGemini_StrategyTXT_Envelope`: text is wrapped in
    /// a `<document…>` envelope.
    #[test]
    fn convert_document_strategy_txt_envelope() {
        let doc = doc(
            "data.csv",
            "text/csv",
            DocumentSource {
                inline_text: "col1,col2".to_owned(),
                ..Default::default()
            },
        );
        let part =
            convert_document(&doc, &ModelCapabilities::default()).expect("non-nil part");
        assert_eq!(part["type"], json!("text"));
        let text = part["text"].as_str().expect("text");
        assert!(
            text.starts_with("<document"),
            "should be wrapped in envelope: {text}"
        );
    }

    /// Go `TestConvertDocumentGemini_Drop_NoContent`: a document with no
    /// inline content is dropped.
    #[test]
    fn convert_document_drop_no_content() {
        let doc = doc("empty.txt", "text/plain", DocumentSource::default());
        assert!(
            convert_document(&doc, &ModelCapabilities::default()).is_none(),
            "should be nil when no inline content"
        );
    }

    /// Go `TestConvertDocument_JSONText`: an application/json document with
    /// inline text is sent as text.
    #[test]
    fn convert_document_json_text() {
        let body = r#"{"enabled":true}"#;
        let doc = doc(
            "settings.json",
            "application/json",
            DocumentSource {
                inline_text: body.to_owned(),
                ..Default::default()
            },
        );
        let part =
            convert_document(&doc, &ModelCapabilities::default()).expect("non-nil part");
        assert_eq!(part["type"], json!("text"));
        let text = part["text"].as_str().expect("text");
        assert!(text.contains(body), "{text}");
    }

    /// Go `TestConvertDocumentGeminiAudio`: audio becomes an audio part with
    /// audio support and is dropped without it, across audio MIME variants.
    #[test]
    fn convert_document_audio() {
        for mime in ["audio/wav", "audio/mpeg", "audio/ogg", "audio/pcm; rate=24000"] {
            let data = [0u8, 1, 255];
            let doc = doc(
                "audio",
                mime,
                DocumentSource {
                    inline_data: data.to_vec(),
                    ..Default::default()
                },
            );
            let part =
                convert_document(&doc, &caps_with(false, false, true, false))
                    .expect("non-nil part");
            assert_eq!(part["type"], json!("audio"), "{mime}");
            assert_eq!(part["mime_type"], json!(mime), "{mime}");
            assert_eq!(part["data"], json!(b64(&data)), "{mime}");
            assert!(
                convert_document(&doc, &caps_with(false, false, false, false)).is_none(),
                "{mime}"
            );
        }
    }

    /// Go `TestConvertDocument_MediaContentByMIMEType`: the content kind is
    /// chosen by MIME family (image→image, audio→audio, pdf→document).
    #[test]
    fn convert_document_media_content_by_mime_type() {
        let caps = caps_with(true, true, true, true);
        for (mime, kind) in [
            ("image/png", "image"),
            ("audio/wav", "audio"),
            ("application/pdf", "document"),
        ] {
            let doc = doc(
                "file",
                mime,
                DocumentSource {
                    inline_data: vec![1, 2, 3],
                    ..Default::default()
                },
            );
            let part = convert_document(&doc, &caps).expect("non-nil part");
            assert_eq!(part["type"], json!(kind), "{mime}");
        }
    }

    /// Go `TestImageURLContent`: a base64 data URL becomes image content;
    /// remote URLs and malformed data URLs are rejected.
    #[test]
    fn image_url_content_data_url() {
        let url = MessageImageUrl {
            url: "data:image/webp;base64,AQID".to_owned(),
            ..Default::default()
        };
        let content = image_url_content(Some(&url)).expect("ok");
        assert_eq!(content["type"], json!("image"));
        assert_eq!(content["data"], json!("AQID"));
        assert_eq!(content["mime_type"], json!("image/webp"));

        for bad in [
            "https://example.com/cat.png",
            "data:image/png,raw",
            "data:image/png;base64,",
            "",
        ] {
            let url = MessageImageUrl {
                url: bad.to_owned(),
                ..Default::default()
            };
            assert!(image_url_content(Some(&url)).is_none(), "{bad}");
        }
    }
}