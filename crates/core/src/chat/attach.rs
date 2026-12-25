//! Port of docker-agent `pkg/chat/attach.go` — the attach-time processing
//! pipeline.
//!
//! The attach-time pipeline runs once when a user adds a file or image to a
//! message. It produces a fully-resolved [`Document`] whose
//! Source.InlineData or Source.InlineText is populated. Provider-level
//! convert-document functions then consume the Document at inference time —
//! they never perform I/O or resizing.
//!
//! ```text
//! producer (app.go / runner.go)
//!   └─ ProcessAttachmentWithMetadata(part) → Document, resize metadata
//!        └─ session.UserMessage(…, MessagePart{Type: Document, Document: &doc})
//!             └─ per-provider convertDocument(ctx, doc, modelID) → wire format
//! ```

use std::path::Path;

use thiserror::Error;

use super::data_uri::{parse_data_uri, DataUriError};
use super::image::{resize_image, ResizeImageError};
use super::image_metadata::{detect_mime_type_by_content, ImageResizeResult};
use super::mime::{
    detect_mime_type, is_image_mime_type, is_supported_mime_type, is_text_file,
    read_file_for_inline,
};
use super::{
    Document, DocumentSource, MessagePart, MessagePartType, MAX_INLINE_BINARY_SIZE,
    MAX_INLINE_FILE_SIZE,
};

/// Go `chat.ProcessAttachmentWithMetadata` errors. Wording mirrors the Go
/// `fmt.Errorf` strings the tests assert on (`%q` → `{:?}`).
#[derive(Debug, Error)]
pub enum AttachError {
    #[error("ProcessAttachment: file part has nil File field")]
    NilFileField,
    #[error("ProcessAttachment: image-url part has nil ImageURL field")]
    NilImageURLField,
    #[error("ProcessAttachment: document part has nil Document field")]
    NilDocumentField,
    #[error("ProcessAttachment: unsupported part type {0:?}")]
    UnsupportedPartType(String),
    #[error("ProcessAttachment: cannot stat {path:?}: {source}")]
    CannotStat {
        path: String,
        #[source]
        source: std::io::Error,
    },
    #[error("ProcessAttachment: {0:?} is not a regular file")]
    NotARegularFile(String),
    #[error(
        "ProcessAttachment: image file {path:?} too large to inline ({size} bytes, max {max})"
    )]
    ImageTooLarge { path: String, size: i64, max: usize },
    #[error("ProcessAttachment: read image {path:?}: {source}")]
    ReadImage {
        path: String,
        #[source]
        source: std::io::Error,
    },
    #[error(
        "ProcessAttachment: binary file {path:?} too large to inline ({size} bytes, max {max})"
    )]
    BinaryTooLarge { path: String, size: i64, max: usize },
    #[error("ProcessAttachment: read binary file {path:?}: {source}")]
    ReadBinary {
        path: String,
        #[source]
        source: std::io::Error,
    },
    #[error("ProcessAttachment: text file {path:?} too large to inline ({size} bytes, max {max})")]
    TextTooLarge { path: String, size: i64, max: usize },
    #[error("ProcessAttachment: read text file {path:?}: {source}")]
    ReadText {
        path: String,
        #[source]
        source: std::io::Error,
    },
    #[error("ProcessAttachment: file {path:?} too large to inline ({size} bytes, max {max})")]
    FileTooLarge { path: String, size: i64, max: usize },
    #[error("ProcessAttachment: read file {path:?}: {source}")]
    ReadFile {
        path: String,
        #[source]
        source: std::io::Error,
    },
    #[error("ProcessAttachment: parse data URI: {0}")]
    ParseDataUri(#[source] DataUriError),
    #[error("attachment: remote URLs are not supported; download the file locally first")]
    RemoteURLsUnsupported,
    #[error("attachment: unsupported image URL scheme: {0:?}")]
    UnsupportedScheme(String),
    #[error("ProcessAttachment: document {0:?} has no inline content (InlineData and InlineText are both empty)")]
    DocumentNoContent(String),
    #[error("ProcessAttachment: transcode image {name:?}: {source}")]
    TranscodeImage {
        name: String,
        #[source]
        source: ResizeImageError,
    },
}

/// Go `chat.ProcessAttachmentWithMetadata`: converts a raw [`MessagePart`]
/// into a [`Document`] with fully resolved Source.InlineData or
/// Source.InlineText. It is called once when a message is assembled — never
/// at inference time.
///
/// Supported input types:
///
/// - [`MessagePartType::File`]: reads the file from the local filesystem,
///   detects its MIME type, and either inlines text content (text/* files) or
///   reads binary bytes (images are transcoded+resized via
///   [`resize_image`](super::image::resize_image); PDFs and other supported
///   types are read verbatim).
///
/// - [`MessagePartType::ImageUrl`]: handles data: URIs (decoded inline).
///   Remote http(s):// URLs are not supported; callers should download the
///   file locally first and pass it as a [`MessagePartType::File`] instead.
///
/// - [`MessagePartType::Document`]: if Source.InlineData or Source.InlineText
///   is already set, the document is returned as-is after applying image
///   transcoding to any image/* InlineData. A Document with no inline content
///   is an error.
///
/// It also returns the [`ImageResizeResult`] when an image went through
/// [`resize_image`](super::image::resize_image). The metadata is None for
/// non-image attachments. Call
/// [`format_dimension_note`](super::image_metadata::format_dimension_note) on
/// image metadata to describe coordinate mapping for the model.
pub fn process_attachment_with_metadata(
    part: &MessagePart,
) -> Result<(Document, Option<ImageResizeResult>), AttachError> {
    match part.kind {
        Some(MessagePartType::File) => process_file_part(part),
        Some(MessagePartType::ImageUrl) => process_image_url_part(part),
        Some(MessagePartType::Document) => process_document_part(part),
        _ => Err(AttachError::UnsupportedPartType(part_type_str(part.kind))),
    }
}

/// Go `MessagePartType` wire strings, for the unsupported-type error.
fn part_type_str(kind: Option<MessagePartType>) -> String {
    match kind {
        Some(MessagePartType::Text) => "text".to_string(),
        Some(MessagePartType::ImageUrl) => "image_url".to_string(),
        Some(MessagePartType::File) => "file".to_string(),
        Some(MessagePartType::Document) => "document".to_string(),
        None => String::new(),
    }
}

/// Go `filepath.Base`: the last element of the path. Rust's `file_name`
/// returns None for root-ish inputs ("/", ""), where Go's Base returns the
/// path itself, so fall back to the whole path.
fn file_base(path: &str) -> String {
    match Path::new(path).file_name() {
        Some(name) => name.to_string_lossy().into_owned(),
        None => path.to_string(),
    }
}

/// Go `processFilePart` (private): handles MessagePartTypeFile — reads from
/// disk, detects MIME, routes to text-inline or binary-inline as appropriate.
fn process_file_part(
    part: &MessagePart,
) -> Result<(Document, Option<ImageResizeResult>), AttachError> {
    let file = part.file.as_ref().ok_or(AttachError::NilFileField)?;
    let abs_path = file.path.as_str();
    let name = file_base(abs_path);

    let meta = std::fs::metadata(abs_path).map_err(|source| AttachError::CannotStat {
        path: abs_path.to_string(),
        source,
    })?;
    if !meta.is_file() {
        return Err(AttachError::NotARegularFile(abs_path.to_string()));
    }

    let mime_type = detect_mime_type(abs_path);

    // Route by MIME type. Note: MIME-type check must precede IsTextFile because
    // some binary formats (e.g. PDF) may pass the text heuristic when the file
    // content happens to be printable ASCII.
    if is_image_mime_type(&mime_type) {
        if meta.len() > MAX_INLINE_BINARY_SIZE as u64 {
            return Err(AttachError::ImageTooLarge {
                path: abs_path.to_string(),
                size: meta.len() as i64,
                max: MAX_INLINE_BINARY_SIZE,
            });
        }
        let data = std::fs::read(abs_path).map_err(|source| AttachError::ReadImage {
            path: abs_path.to_string(),
            source,
        })?;
        return transcode_image_with_meta(&name, &data, &mime_type);
    }

    if mime_type == "application/pdf"
        || (is_supported_mime_type(&mime_type) && !is_text_file(abs_path))
    {
        // PDF and other supported binary types — read verbatim. The
        // !is_text_file guard ensures that binary formats whose extension is
        // unknown but content is ASCII-printable are not incorrectly inlined.
        if meta.len() > MAX_INLINE_BINARY_SIZE as u64 {
            return Err(AttachError::BinaryTooLarge {
                path: abs_path.to_string(),
                size: meta.len() as i64,
                max: MAX_INLINE_BINARY_SIZE,
            });
        }
        let data = std::fs::read(abs_path).map_err(|source| AttachError::ReadBinary {
            path: abs_path.to_string(),
            source,
        })?;
        return Ok((
            Document {
                name,
                mime_type,
                size: data.len() as i64,
                source: DocumentSource {
                    inline_data: data,
                    ..Default::default()
                },
            },
            None,
        ));
    }

    if is_text_file(abs_path) {
        if meta.len() > MAX_INLINE_FILE_SIZE as u64 {
            return Err(AttachError::TextTooLarge {
                path: abs_path.to_string(),
                size: meta.len() as i64,
                max: MAX_INLINE_FILE_SIZE,
            });
        }
        let content = read_file_for_inline(abs_path).map_err(|e| AttachError::ReadText {
            path: abs_path.to_string(),
            source: e.source,
        })?;
        return Ok((
            Document {
                name,
                mime_type,
                size: meta.len() as i64,
                source: DocumentSource {
                    inline_text: content,
                    ..Default::default()
                },
            },
            None,
        ));
    }

    // Unknown binary — read verbatim and let modelinfo gate it at inference time.
    if meta.len() > MAX_INLINE_BINARY_SIZE as u64 {
        return Err(AttachError::FileTooLarge {
            path: abs_path.to_string(),
            size: meta.len() as i64,
            max: MAX_INLINE_BINARY_SIZE,
        });
    }
    let data = std::fs::read(abs_path).map_err(|source| AttachError::ReadFile {
        path: abs_path.to_string(),
        source,
    })?;
    Ok((
        Document {
            name,
            mime_type,
            size: data.len() as i64,
            source: DocumentSource {
                inline_data: data,
                ..Default::default()
            },
        },
        None,
    ))
}

/// Go `processImageURLPart` (private): handles MessagePartTypeImageURL. Only
/// data: URIs are supported; remote http(s):// URLs are rejected. Callers with
/// a remote URL should download the file locally first and pass it as a
/// MessagePartTypeFile instead.
fn process_image_url_part(
    part: &MessagePart,
) -> Result<(Document, Option<ImageResizeResult>), AttachError> {
    let image_url = part
        .image_url
        .as_ref()
        .ok_or(AttachError::NilImageURLField)?;
    let raw_url = image_url.url.as_str();

    if let Some(_rest) = raw_url.strip_prefix("data:") {
        let (mime_type, data) = parse_data_uri(raw_url).map_err(AttachError::ParseDataUri)?;
        // When content detection returns an image type, prefer it over the
        // declared MIME. (Only image types are trusted from the sniffer.)
        let detected = detect_mime_type_by_content(&data);
        let mime_type = if is_image_mime_type(&detected) {
            detected
        } else {
            mime_type
        };
        return transcode_image_with_meta("image", &data, &mime_type);
    }

    if raw_url.starts_with("http://") || raw_url.starts_with("https://") {
        return Err(AttachError::RemoteURLsUnsupported);
    }

    Err(AttachError::UnsupportedScheme(raw_url.to_string()))
}

/// Go `processDocumentPart` (private): handles MessagePartTypeDocument.
/// Images with InlineData are transcoded; other already-resolved documents
/// pass through.
fn process_document_part(
    part: &MessagePart,
) -> Result<(Document, Option<ImageResizeResult>), AttachError> {
    // Go copies the document by value.
    let doc = part
        .document
        .as_ref()
        .cloned()
        .ok_or(AttachError::NilDocumentField)?;

    if !doc.source.inline_data.is_empty() {
        if is_image_mime_type(&doc.mime_type) {
            return transcode_image_with_meta(&doc.name, &doc.source.inline_data, &doc.mime_type);
        }
        return Ok((doc, None));
    }

    if !doc.source.inline_text.is_empty() {
        return Ok((doc, None));
    }

    Err(AttachError::DocumentNoContent(doc.name))
}

/// Go `transcodeImageWithMeta` (private): runs bytes through
/// [`resize_image`] to normalise the image to JPEG or PNG within provider
/// limits, then wraps the result in a Document. Returns the
/// [`ImageResizeResult`] so callers can emit dimension notes.
fn transcode_image_with_meta(
    name: &str,
    data: &[u8],
    mime_type: &str,
) -> Result<(Document, Option<ImageResizeResult>), AttachError> {
    let result = resize_image(data, mime_type).map_err(|source| AttachError::TranscodeImage {
        name: name.to_string(),
        source,
    })?;
    Ok((
        Document {
            name: name.to_string(),
            mime_type: result.mime_type.clone(),
            size: result.data.len() as i64,
            source: DocumentSource {
                inline_data: result.data.clone(),
                ..Default::default()
            },
        },
        Some(result),
    ))
}

#[cfg(test)]
mod tests {
    // Go attach_test.go is an external (chat_test) package test; the Rust port
    // keeps the same 1:1 func mapping inside the crate.

    use super::*;
    use crate::chat::{format_dimension_note, MessageFile, MessageImageUrl, MAX_IMAGE_DIMENSION};
    use base64::Engine;
    use image::codecs::jpeg::JpegEncoder;
    use image::codecs::png::PngEncoder;
    use image::ImageEncoder;

    // ──────────────────────────────────────────────────────────────────────
    // Helpers (Go encodeJPEGBytes / encodePNGBytes / writeTempFile)
    // ──────────────────────────────────────────────────────────────────────

    fn encode_jpeg_bytes(w: i64, h: i64) -> Vec<u8> {
        // Solid RGBA(200,100,50,255), JPEG quality 80 (Go).
        let buf = image::ImageBuffer::from_fn(w as u32, h as u32, |_, _| {
            image::Rgba([200, 100, 50, 255])
        });
        let rgb = image::DynamicImage::ImageRgba8(buf).to_rgb8();
        let mut out = Vec::new();
        JpegEncoder::new_with_quality(&mut out, 80)
            .write_image(
                rgb.as_raw(),
                rgb.width(),
                rgb.height(),
                image::ColorType::Rgb8,
            )
            .unwrap();
        out
    }

    fn encode_png_bytes(w: i64, h: i64, alpha: bool) -> Vec<u8> {
        // Go: alpha → NRGBA(0,128,255,128); else RGBA(0,128,255,255). Both
        // encode to an alpha PNG; byte-level output differs from Go's encoder.
        let px = if alpha {
            image::Rgba([0, 128, 255, 128])
        } else {
            image::Rgba([0, 128, 255, 255])
        };
        let buf = image::ImageBuffer::from_fn(w as u32, h as u32, |_, _| px);
        let mut out = Vec::new();
        PngEncoder::new(&mut out)
            .write_image(buf.as_raw(), w as u32, h as u32, image::ColorType::Rgba8)
            .unwrap();
        out
    }

    /// Go writeTempFile: a fresh temp dir holding "attach-*<ext>". The TempDir
    /// is returned so the caller keeps it alive.
    fn write_temp_file(ext: &str, data: &[u8]) -> (tempfile::TempDir, std::path::PathBuf) {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(format!("attach-1{ext}"));
        std::fs::write(&path, data).unwrap();
        (dir, path)
    }

    fn file_part(path: &str, mime_type: &str) -> MessagePart {
        MessagePart {
            kind: Some(MessagePartType::File),
            text: String::new(),
            image_url: None,
            file: Some(MessageFile {
                path: path.to_string(),
                file_id: String::new(),
                mime_type: mime_type.to_string(),
            }),
            document: None,
        }
    }

    fn image_url_part(url: &str) -> MessagePart {
        MessagePart {
            kind: Some(MessagePartType::ImageUrl),
            text: String::new(),
            image_url: Some(MessageImageUrl {
                url: url.to_string(),
                detail: None,
            }),
            file: None,
            document: None,
        }
    }

    fn document_part(doc: Document) -> MessagePart {
        MessagePart {
            kind: Some(MessagePartType::Document),
            text: String::new(),
            image_url: None,
            file: None,
            document: Some(doc),
        }
    }

    // ──────────────────────────────────────────────────────────────────────
    // ProcessAttachmentWithMetadata — MessagePartTypeFile
    // ──────────────────────────────────────────────────────────────────────

    #[test]
    fn process_attachment_jpeg_passthrough() {
        // Go TestProcessAttachmentWithMetadata_JPEG_Passthrough.
        let data = encode_jpeg_bytes(100, 100);
        let (_dir, path) = write_temp_file(".jpg", &data);

        let (doc, _meta) =
            process_attachment_with_metadata(&file_part(&path.to_string_lossy(), "image/jpeg"))
                .unwrap();
        assert_eq!(doc.mime_type, "image/jpeg");
        assert!(!doc.source.inline_data.is_empty());
        assert!(doc.source.inline_text.is_empty());
        assert_eq!(doc.name, path.file_name().unwrap().to_string_lossy());
    }

    #[test]
    fn process_attachment_png_passthrough() {
        // Go TestProcessAttachmentWithMetadata_PNG_Passthrough.
        let data = encode_png_bytes(100, 100, false);
        let (_dir, path) = write_temp_file(".png", &data);

        let (doc, _meta) =
            process_attachment_with_metadata(&file_part(&path.to_string_lossy(), "image/png"))
                .unwrap();
        assert_eq!(doc.mime_type, "image/png");
        assert!(!doc.source.inline_data.is_empty());
    }

    #[test]
    fn process_attachment_png_with_alpha_stays_png() {
        // Go TestProcessAttachmentWithMetadata_PNG_WithAlpha_StaysPNG.
        let data = encode_png_bytes(100, 100, true);
        let (_dir, path) = write_temp_file(".png", &data);

        let (doc, _meta) =
            process_attachment_with_metadata(&file_part(&path.to_string_lossy(), "image/png"))
                .unwrap();
        assert!(
            doc.mime_type == "image/png" || doc.mime_type == "image/jpeg",
            "expected png or jpeg, got {:?}",
            doc.mime_type
        );
        assert!(!doc.source.inline_data.is_empty());
    }

    #[test]
    fn process_attachment_image_too_large_resized() {
        // Go TestProcessAttachmentWithMetadata_ImageTooLarge_Resized.
        let big_data = encode_jpeg_bytes(MAX_IMAGE_DIMENSION + 200, MAX_IMAGE_DIMENSION + 200);
        let (_dir, path) = write_temp_file(".jpg", &big_data);

        let (doc, _meta) =
            process_attachment_with_metadata(&file_part(&path.to_string_lossy(), "image/jpeg"))
                .unwrap();
        assert!(!doc.source.inline_data.is_empty());

        let img = image::io::Reader::new(std::io::Cursor::new(&doc.source.inline_data))
            .with_guessed_format()
            .unwrap()
            .decode()
            .unwrap();
        let (w, h) = (img.width(), img.height());
        assert!(w <= MAX_IMAGE_DIMENSION as u32);
        assert!(h <= MAX_IMAGE_DIMENSION as u32);
    }

    #[test]
    fn process_attachment_idempotent_resend() {
        // Go TestProcessAttachmentWithMetadata_IdempotentResend.
        // An image that is already within the dimension limits.
        let small_data = encode_jpeg_bytes(50, 50);

        let (doc, resize_meta) = process_attachment_with_metadata(&document_part(Document {
            name: "photo.jpg".to_string(),
            mime_type: "image/jpeg".to_string(),
            source: DocumentSource {
                inline_data: small_data,
                ..Default::default()
            },
            ..Default::default()
        }))
        .unwrap();
        assert!(!doc.source.inline_data.is_empty());

        // Since it fits within the limit, it shouldn't be resized.
        let meta = resize_meta.expect("resize metadata for image document");
        assert!(!meta.resized);

        // FormatDimensionNote should return empty string for un-resized images.
        let note = format_dimension_note(&meta);
        assert!(
            note.is_empty(),
            "expected no dimension note for an image that wasn't resized"
        );
    }

    #[test]
    fn process_attachment_pdf_passthrough() {
        // Go TestProcessAttachmentWithMetadata_PDF_Passthrough.
        let pdf_bytes = b"%PDF-1.4 fake pdf content for testing".to_vec();
        let (_dir, path) = write_temp_file(".pdf", &pdf_bytes);

        let (doc, _meta) = process_attachment_with_metadata(&file_part(
            &path.to_string_lossy(),
            "application/pdf",
        ))
        .unwrap();
        assert_eq!(doc.mime_type, "application/pdf");
        assert_eq!(doc.source.inline_data, pdf_bytes);
        assert!(doc.source.inline_text.is_empty());
    }

    #[test]
    fn process_attachment_binary_file_too_large_error() {
        // Go TestProcessAttachmentWithMetadata_BinaryFileTooLarge_Error.
        // Sparse file: Stat.Size > MAX_INLINE_BINARY_SIZE without allocating memory.
        let (_dir, path) = write_temp_file(".pdf", b"");
        let f = std::fs::OpenOptions::new().write(true).open(&path).unwrap();
        f.set_len(MAX_INLINE_BINARY_SIZE as u64 + 1).unwrap();
        drop(f);

        let err =
            process_attachment_with_metadata(&file_part(&path.to_string_lossy(), "")).unwrap_err();
        assert!(err.to_string().contains("too large"), "{err}");
    }

    #[test]
    fn process_attachment_text_file_inline_text() {
        // Go TestProcessAttachmentWithMetadata_TextFile_InlineText.
        let content = "Hello, this is a text file.\nLine 2.";
        let (_dir, path) = write_temp_file(".txt", content.as_bytes());

        let (doc, _meta) =
            process_attachment_with_metadata(&file_part(&path.to_string_lossy(), "text/plain"))
                .unwrap();
        assert!(doc.source.inline_data.is_empty());
        assert!(doc.source.inline_text.contains(content));
    }

    #[test]
    fn process_attachment_markdown_file_inline_text() {
        // Go TestProcessAttachmentWithMetadata_MarkdownFile_InlineText.
        let content = "# Title\n\nBody paragraph.";
        let (_dir, path) = write_temp_file(".md", content.as_bytes());

        let (doc, _meta) =
            process_attachment_with_metadata(&file_part(&path.to_string_lossy(), "")).unwrap();
        assert!(doc.source.inline_data.is_empty());
        assert!(doc.source.inline_text.contains(content));
    }

    #[test]
    fn process_attachment_missing_file_error() {
        // Go TestProcessAttachmentWithMetadata_MissingFile_Error.
        let err = process_attachment_with_metadata(&file_part("/nonexistent/path/file.jpg", ""))
            .unwrap_err();
        assert!(err.to_string().contains("cannot stat"), "{err}");
    }

    #[test]
    fn process_attachment_nil_file_error() {
        // Go TestProcessAttachmentWithMetadata_NilFile_Error.
        let part = MessagePart {
            kind: Some(MessagePartType::File),
            text: String::new(),
            image_url: None,
            file: None,
            document: None,
        };
        assert!(process_attachment_with_metadata(&part).is_err());
    }

    // ──────────────────────────────────────────────────────────────────────
    // ProcessAttachmentWithMetadata — MessagePartTypeImageURL
    // ──────────────────────────────────────────────────────────────────────

    #[test]
    fn process_attachment_data_uri_jpeg() {
        // Go TestProcessAttachmentWithMetadata_DataURI_JPEG.
        let jpeg_data = encode_jpeg_bytes(50, 50);
        let data_uri = format!(
            "data:image/jpeg;base64,{}",
            base64::engine::general_purpose::STANDARD.encode(&jpeg_data)
        );

        let (doc, _meta) = process_attachment_with_metadata(&image_url_part(&data_uri)).unwrap();
        assert!(!doc.source.inline_data.is_empty());
        assert!(doc.mime_type == "image/jpeg" || doc.mime_type == "image/png");
    }

    #[test]
    fn process_attachment_data_uri_png() {
        // Go TestProcessAttachmentWithMetadata_DataURI_PNG.
        let png_data = encode_png_bytes(50, 50, false);
        let data_uri = format!(
            "data:image/png;base64,{}",
            base64::engine::general_purpose::STANDARD.encode(&png_data)
        );

        let (doc, _meta) = process_attachment_with_metadata(&image_url_part(&data_uri)).unwrap();
        assert!(!doc.source.inline_data.is_empty());
    }

    #[test]
    fn process_attachment_data_uri_non_base64_error() {
        // Go TestProcessAttachmentWithMetadata_DataURI_NonBase64_Error.
        let err =
            process_attachment_with_metadata(&image_url_part("data:text/plain,hello")).unwrap_err();
        assert!(err.to_string().contains("not base64"), "{err}");
    }

    #[test]
    fn process_attachment_remote_url_error() {
        // Go TestProcessAttachmentWithMetadata_RemoteURL_Error.
        // Remote http(s):// URLs are not supported; callers must download locally.
        for scheme in ["http://", "https://"] {
            let err = process_attachment_with_metadata(&image_url_part(&format!(
                "{scheme}example.com/photo.jpg"
            )))
            .unwrap_err();
            assert!(
                err.to_string().contains("remote URLs are not supported"),
                "expected error for scheme {scheme}, got {err}"
            );
        }
    }

    #[test]
    fn process_attachment_unsupported_scheme_error() {
        // Go TestProcessAttachmentWithMetadata_UnsupportedScheme_Error.
        let err = process_attachment_with_metadata(&image_url_part("ftp://example.com/image.jpg"))
            .unwrap_err();
        assert!(
            err.to_string().contains("unsupported image URL scheme"),
            "{err}"
        );
    }

    #[test]
    fn process_attachment_nil_image_url_error() {
        // Go TestProcessAttachmentWithMetadata_NilImageURL_Error.
        let part = MessagePart {
            kind: Some(MessagePartType::ImageUrl),
            text: String::new(),
            image_url: None,
            file: None,
            document: None,
        };
        assert!(process_attachment_with_metadata(&part).is_err());
    }

    // ──────────────────────────────────────────────────────────────────────
    // ProcessAttachmentWithMetadata — MessagePartTypeDocument
    // ──────────────────────────────────────────────────────────────────────

    #[test]
    fn process_attachment_document_with_inline_data_passthrough() {
        // Go TestProcessAttachmentWithMetadata_Document_WithInlineData_Passthrough.
        let pdf_bytes = b"%PDF-1.4 test".to_vec();
        let (doc, _meta) = process_attachment_with_metadata(&document_part(Document {
            name: "spec.pdf".to_string(),
            mime_type: "application/pdf".to_string(),
            source: DocumentSource {
                inline_data: pdf_bytes.clone(),
                ..Default::default()
            },
            ..Default::default()
        }))
        .unwrap();
        assert_eq!(doc.source.inline_data, pdf_bytes);
        assert_eq!(doc.mime_type, "application/pdf");
    }

    #[test]
    fn process_attachment_document_with_inline_text_passthrough() {
        // Go TestProcessAttachmentWithMetadata_Document_WithInlineText_Passthrough.
        let text = "# Markdown content";
        let (doc, _meta) = process_attachment_with_metadata(&document_part(Document {
            name: "readme.md".to_string(),
            mime_type: "text/markdown".to_string(),
            source: DocumentSource {
                inline_text: text.to_string(),
                ..Default::default()
            },
            ..Default::default()
        }))
        .unwrap();
        assert_eq!(doc.source.inline_text, text);
        assert!(doc.source.inline_data.is_empty());
    }

    #[test]
    fn process_attachment_document_image_inline_data_transcoded() {
        // Go TestProcessAttachmentWithMetadata_Document_ImageInlineData_Transcoded.
        let jpeg_data = encode_jpeg_bytes(40, 40);
        let (doc, _meta) = process_attachment_with_metadata(&document_part(Document {
            name: "photo.jpg".to_string(),
            mime_type: "image/jpeg".to_string(),
            source: DocumentSource {
                inline_data: jpeg_data,
                ..Default::default()
            },
            ..Default::default()
        }))
        .unwrap();
        assert!(!doc.source.inline_data.is_empty());
        assert!(doc.mime_type == "image/jpeg" || doc.mime_type == "image/png");
    }

    #[test]
    fn process_attachment_document_no_content_error() {
        // Go TestProcessAttachmentWithMetadata_Document_NoContent_Error.
        let err = process_attachment_with_metadata(&document_part(Document {
            name: "empty.md".to_string(),
            mime_type: "text/markdown".to_string(),
            source: DocumentSource::default(),
            ..Default::default()
        }))
        .unwrap_err();
        assert!(err.to_string().contains("no inline content"), "{err}");
    }

    #[test]
    fn process_attachment_document_nil_document_error() {
        // Go TestProcessAttachmentWithMetadata_Document_NilDocument_Error.
        let part = MessagePart {
            kind: Some(MessagePartType::Document),
            text: String::new(),
            image_url: None,
            file: None,
            document: None,
        };
        assert!(process_attachment_with_metadata(&part).is_err());
    }

    // ──────────────────────────────────────────────────────────────────────
    // ProcessAttachmentWithMetadata — unsupported type
    // ──────────────────────────────────────────────────────────────────────

    #[test]
    fn process_attachment_unsupported_type_error() {
        // Go TestProcessAttachmentWithMetadata_UnsupportedType_Error.
        let part = MessagePart {
            kind: Some(MessagePartType::Text),
            text: "hello".to_string(),
            image_url: None,
            file: None,
            document: None,
        };
        let err = process_attachment_with_metadata(&part).unwrap_err();
        assert!(
            err.to_string().to_lowercase().contains("unsupported"),
            "{err}"
        );
    }
}
