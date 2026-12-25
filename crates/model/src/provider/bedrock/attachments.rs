//! Port of `pkg/model/provider/bedrock/attachments.go`.
//!
//! Routing (`attachment.Decide`) and the TXT envelope (slugify +
//! defuseDelimiters) live in `ruagent_platform::attachment` (qw-d3's port of
//! Go `pkg/attachment`) and are used directly here; this module keeps only
//! the Bedrock-specific parts: MIME → native block format mapping,
//! `sanitize_document_name`, and block construction.

use ruagent_core::chat::Document;
use ruagent_core::Result;
use ruagent_platform::attachment::{decide, txt_envelope, Strategy};
use ruagent_platform::modelinfo::{resolve_caps, CapsOverride, ModelCapabilities};
use ruagent_platform::modelsdev::{Id, Store};

use super::types::{ContentBlock, DocumentFormat, ImageFormat};

/// Go `convertDocument`: converts a [`Document`] to zero or more Bedrock
/// content blocks, using the provided modelsdev store for capability lookup.
///
/// Routing:
/// - `image/*` with inline data → native image block
/// - `application/pdf` with inline data → native document block (PDF)
/// - explicit inline text → text block with the TXT envelope
/// - unsupported / no content → dropped (logged as warning)
pub fn convert_document(
    doc: &Document,
    id: &Id,
    store: Option<&Store>,
    override_caps: Option<&CapsOverride>,
) -> Result<Vec<ContentBlock>> {
    let mc = resolve_caps(store, id, override_caps);
    convert_document_with_caps(doc, &mc)
}

/// Go `convertDocumentWithCaps`: the caps-injectable variant used by tests.
pub(crate) fn convert_document_with_caps(
    doc: &Document,
    mc: &ModelCapabilities,
) -> Result<Vec<ContentBlock>> {
    let (strategy, reason) = decide(doc, mc);
    match strategy {
        Strategy::Drop => {
            tracing::warn!(reason = %reason, doc = %doc.name, "attachment dropped");
            Ok(Vec::new())
        }
        Strategy::B64 => {
            let mime = doc.mime_type.to_ascii_lowercase();

            // Native image block.
            if let Some(format) = image_format_from_mime(&mime) {
                return Ok(vec![ContentBlock::Image {
                    format,
                    bytes: doc.source.inline_data.clone(),
                }]);
            }

            // Native PDF/document block.
            if mime == "application/pdf" {
                return Ok(vec![ContentBlock::Document {
                    name: sanitize_document_name(&doc.name),
                    format: DocumentFormat::Pdf,
                    bytes: doc.source.inline_data.clone(),
                }]);
            }

            // Unexpected binary MIME — modelinfo should have filtered this
            // out via StrategyDrop, but guard defensively.
            tracing::warn!(
                mime = %doc.mime_type,
                doc = %doc.name,
                "bedrock: unexpected binary MIME in StrategyB64, dropping"
            );
            Ok(Vec::new())
        }
        Strategy::Txt => Ok(vec![ContentBlock::Text(txt_envelope(
            &doc.name,
            &doc.mime_type,
            &doc.source.inline_text,
        ))]),
    }
}

/// Go `imageFormatFromMIME`: maps a MIME type to a Bedrock image format;
/// `None` when the MIME type is not a supported image. Callers lowercase
/// first (Go lowercases in both places).
fn image_format_from_mime(mime: &str) -> Option<ImageFormat> {
    match mime {
        "image/jpeg" => Some(ImageFormat::Jpeg),
        "image/png" => Some(ImageFormat::Png),
        "image/gif" => Some(ImageFormat::Gif),
        "image/webp" => Some(ImageFormat::Webp),
        _ => None,
    }
}

/// Go `sanitizeDocumentName`: produces a Bedrock-safe document name.
///
/// Bedrock allows alphanumeric characters, whitespace, hyphens, parentheses
/// and square brackets in `DocumentBlock.name` — but NOT dots. The file
/// extension is stripped first so "report.pdf" becomes "report" rather than
/// the ugly "report-pdf", then any remaining disallowed characters are
/// replaced with hyphens.
fn sanitize_document_name(name: &str) -> String {
    // Go path.Ext: the suffix beginning at the final dot in the final
    // element of the path (empty when the final element has no dot).
    let element = name.rsplit('/').next().unwrap_or(name);
    let ext = match element.rfind('.') {
        Some(i) => &element[i..],
        None => "",
    };
    let mut base = name.strip_suffix(ext).unwrap_or(name);
    if base.is_empty() {
        // Edge case: name was just an extension (e.g. ".pdf").
        base = name;
    }

    let mut sb = String::with_capacity(base.len());
    for c in base.chars() {
        if c.is_ascii_alphanumeric() || matches!(c, '-' | ' ' | '(' | ')' | '[' | ']') {
            sb.push(c);
        } else {
            sb.push('-');
        }
    }
    let result = sb.trim_matches('-');
    if result.is_empty() {
        "document".to_owned()
    } else {
        result.to_owned()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ruagent_core::chat::{DocumentSource, Message, MessagePart, MessagePartType};
    use ruagent_platform::modelinfo::caps_with;

    /// Go `modelinfo.CapsWith(true, true, false, false)`.
    fn vision_caps() -> ModelCapabilities {
        caps_with(true, true, false, false)
    }

    /// Go `textOnlyCaps`.
    fn text_only_caps() -> ModelCapabilities {
        caps_with(false, false, false, false)
    }

    fn doc(name: &str, mime: &str, data: Vec<u8>, text: &str) -> Document {
        Document {
            name: name.to_owned(),
            mime_type: mime.to_owned(),
            source: DocumentSource {
                inline_text: text.to_owned(),
                inline_data: data,
                ..Default::default()
            },
            ..Default::default()
        }
    }

    /// Go `minJPEG`: minimal JPEG magic-byte header.
    fn min_jpeg() -> Vec<u8> {
        vec![0xff, 0xd8, 0xff, 0xe0]
    }

    /// Go `minPDF`: `%PDF-` magic bytes.
    fn min_pdf() -> Vec<u8> {
        b"%PDF-".to_vec()
    }

    // Go pkg/attachment TestDecide (8-case table) and
    // TestDecideExplicitTextIgnoresBinaryMIMECapabilities are ported in
    // ruagent_platform::attachment::tests (the canonical home of Go
    // decide_test.go); bedrock consumes that routing, so no local copy here.

    // --- Go TestConvertDocumentBedrock_* ---

    // Go TestConvertDocumentBedrock_StrategyB64_Image.
    #[test]
    fn convert_document_image_b64() {
        let d = doc("photo.jpg", "image/jpeg", min_jpeg(), "");
        let blocks = convert_document_with_caps(&d, &vision_caps()).unwrap();
        assert_eq!(blocks.len(), 1, "expected exactly one block");
        match &blocks[0] {
            ContentBlock::Image { format, bytes } => {
                assert_eq!(*format, ImageFormat::Jpeg);
                assert_eq!(bytes, &min_jpeg());
            }
            other => panic!("expected image block, got {other:?}"),
        }
    }

    // Go TestConvertDocumentBedrock_StrategyB64_PDF.
    #[test]
    fn convert_document_pdf_b64() {
        let d = doc("spec.pdf", "application/pdf", min_pdf(), "");
        let blocks = convert_document_with_caps(&d, &vision_caps()).unwrap();
        assert_eq!(blocks.len(), 1, "expected exactly one block");
        match &blocks[0] {
            ContentBlock::Document {
                name,
                format,
                bytes,
            } => {
                assert_eq!(name, "spec");
                assert_eq!(*format, DocumentFormat::Pdf);
                assert_eq!(bytes, &min_pdf());
            }
            other => panic!("expected document block, got {other:?}"),
        }
    }

    // Go TestConvertDocumentBedrock_StrategyB64_ImageDropped.
    #[test]
    fn convert_document_image_dropped_without_vision() {
        let d = doc("photo.jpg", "image/jpeg", min_jpeg(), "");
        let blocks = convert_document_with_caps(&d, &text_only_caps()).unwrap();
        assert!(
            blocks.is_empty(),
            "image should be dropped for text-only model"
        );
    }

    // Go TestConvertDocumentBedrock_Drop_NoContent.
    #[test]
    fn convert_document_drop_no_content() {
        let d = doc("empty.txt", "text/plain", vec![], "");
        let blocks = convert_document_with_caps(&d, &text_only_caps()).unwrap();
        assert!(blocks.is_empty(), "should be empty when no inline content");
    }

    // Go TestConvertDocumentBedrock_StrategyTXT. The envelope itself
    // (slugify/defuseDelimiters) is tested in ruagent_platform::attachment::
    // tests; this one asserts the Bedrock wiring. Go passes the zero-value
    // ModelCapabilities, mirrored by default().
    #[test]
    fn convert_document_strategy_txt() {
        let d = doc("notes.md", "text/markdown", vec![], "## Notes");
        let blocks = convert_document_with_caps(&d, &ModelCapabilities::default()).unwrap();
        assert_eq!(blocks.len(), 1, "expected exactly one block");
        let text = match &blocks[0] {
            ContentBlock::Text(t) => t,
            other => panic!("expected text block for TXT strategy, got {other:?}"),
        };
        assert!(text.contains("notes-md"), "got {text:?}");
        assert!(text.contains("text-markdown"), "got {text:?}");
        assert!(text.contains("## Notes"), "got {text:?}");
    }

    // Go TestConvertDocumentBedrock_StrategyTXT_Envelope.
    #[test]
    fn convert_document_strategy_txt_envelope() {
        let d = doc("data.csv", "text/csv", vec![], "a,b");
        let blocks = convert_document_with_caps(&d, &ModelCapabilities::default()).unwrap();
        assert_eq!(blocks.len(), 1, "expected exactly one block");
        let text = match &blocks[0] {
            ContentBlock::Text(t) => t,
            other => panic!("expected text block, got {other:?}"),
        };
        assert!(
            text.starts_with("<document"),
            "should be wrapped in envelope, got {text:?}"
        );
    }

    // Rust-side glue: B64 with a MIME that supports() accepts but Bedrock
    // cannot render natively (text/* is always "supported" by caps) — the
    // defensive guard keeps it dropped.
    #[test]
    fn convert_document_defensive_binary_drop() {
        let d = doc("notes.txt", "text/plain", vec![1], "");
        let (s, _) = decide(&d, &ModelCapabilities::default());
        assert_eq!(s, Strategy::B64, "text/* is always supported by caps");
        let blocks = convert_document_with_caps(&d, &ModelCapabilities::default()).unwrap();
        assert!(blocks.is_empty(), "defensive guard drops the binary block");
    }

    // --- Go TestSanitizeDocumentName (exact table) ---

    #[test]
    fn sanitize_document_name_table() {
        let cases: Vec<(&str, &str)> = vec![
            ("report.pdf", "report"),
            ("my-document.docx", "my-document"),
            ("hello world.txt", "hello world"),
            ("file.with.dots.pdf", "file-with-dots"),
            (".pdf", "pdf"), // edge case: name is only extension
            ("", "document"),
            ("123.xlsx", "123"),
            ("report (draft).pdf", "report (draft)"),
        ];
        for (input, want) in cases {
            assert_eq!(sanitize_document_name(input), want, "input {input:?}");
        }
    }

    // Additional edge cases beyond the Go table, traced against the Go
    // implementation (path.Ext on the final element, per-rune replacement,
    // hyphen trim).
    #[test]
    fn sanitize_document_name_edge_cases() {
        let cases: Vec<(&str, &str)> = vec![
            ("weird..name.pdf", "weird--name"),
            ("dot.file.pdf", "dot-file"),
            ("[draft] v2.txt", "[draft] v2"),
            ("my file (1).pdf", "my file (1)"),
            ("...", "document"),
            ("../etc/passwd", "etc-passwd"),
            ("unicode_ünïcode.pdf", "unicode--n-code"),
            ("plain", "plain"),
        ];
        for (input, want) in cases {
            assert_eq!(sanitize_document_name(input), want, "input {input:?}");
        }
    }

    // --- Go convertUserContent document part (routing wiring) ---

    #[test]
    fn convert_user_content_routes_document_parts() {
        // A user message with a document part routes through convert_document;
        // with caps overridden to support images a PNG becomes a native image.
        let mut msg = Message::user("look at this");
        msg.multi_content = vec![
            MessagePart {
                kind: Some(MessagePartType::Text),
                text: "cap".into(),
                image_url: None,
                file: None,
                document: None,
            },
            MessagePart {
                kind: Some(MessagePartType::Document),
                text: String::new(),
                image_url: None,
                file: None,
                document: Some(doc("pic.png", "image/png", vec![9], "")),
            },
        ];
        let over = CapsOverride {
            image: true,
            ..Default::default()
        };
        let (msgs, _sys) = super::super::convert::convert_messages(
            std::slice::from_ref(&msg),
            &Id::default(),
            None,
            Some(&over),
            false,
            false,
        );
        assert_eq!(msgs.len(), 1);
        assert_eq!(msgs[0].content.len(), 2);
        assert!(matches!(&msgs[0].content[0], ContentBlock::Text(t) if t == "cap"));
        assert!(matches!(
            &msgs[0].content[1],
            ContentBlock::Image { format, .. } if *format == ImageFormat::Png
        ));
    }
}
