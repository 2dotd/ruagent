//! Port of docker-agent `pkg/promptattach`: turns attachments a protocol
//! client sends inline with a prompt into session documents, with bounded
//! decoding.
//!
//! The media-type parsing/formatting Go gets from the stdlib `mime` package
//! is ported in [`mediatype`], which is public so sibling crates porting Go
//! `mime.ParseMediaType`/`mime.FormatMediaType` call sites (e.g.
//! `agui::content`) share one Go-faithful implementation instead of the
//! divergent `mime` crate. [`MediaTypeError`] is re-exported here.

pub mod mediatype;
#[cfg(test)]
mod tests;

pub use mediatype::MediaTypeError;

use image::io::Reader as ImageReader;
use ruagent_core::chat::{
    decode_base64_bounded, detect_mime_type_by_content, format_dimension_note,
    process_attachment_with_metadata, Base64BoundedError, Document, DocumentSource, MessagePart,
    MessagePartType, MAX_INLINE_BINARY_SIZE, MAX_INLINE_FILE_SIZE,
};

/// Go `promptattach.MaxImagePixels`: bounds pixel allocation of prompt
/// images, which are decoded locally, as well as their encoded bytes.
pub const MAX_IMAGE_PIXELS: i64 = 16_000_000;

/// Go `promptattach.AudioNote`: keeps audio-only turns meaningful when a
/// model or provider drops the bytes.
pub const AUDIO_NOTE: &str = "[Audio attachment supplied; not a transcript. Audio access depends on the selected model/provider.]";

/// Categories of attachments [`document`] refuses — Go `promptattach`'s
/// sentinel errors; Go's `errors.Is` corresponds to matching the variant.
///
/// Hand-rolled `Display` (not thiserror) because Go's `fmt.Errorf("%w: …")`
/// wrapping adds context to some sites and not others; an empty context
/// string renders the bare sentinel message.
#[derive(Debug)]
pub enum PromptAttachError {
    /// Go `ErrTooLarge`.
    TooLarge,
    /// Go `ErrInvalidText`.
    InvalidText,
    /// Go `ErrUndecodable`, wrapping the decoder or attachment-processing
    /// error Go wraps with `%w`.
    Undecodable(String),
    /// Go `ErrTooManyPixels`.
    TooManyPixels,
    /// Go `ErrInvalidMIMEType`, wrapping the parse cause.
    InvalidMimeType(MediaTypeError),
    /// Go `ErrInvalidEncoding` ("invalid attachment data"), optionally with
    /// the context Go's `fmt.Errorf("%w: …")` adds. Errors never embed the
    /// data URI (Go's tests assert the token cannot leak).
    InvalidEncoding(&'static str),
}

impl std::fmt::Display for PromptAttachError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::TooLarge => f.write_str("attachment too large"),
            Self::InvalidText => f.write_str("invalid text attachment"),
            Self::Undecodable(cause) => write!(f, "image cannot be decoded: {cause}"),
            Self::TooManyPixels => f.write_str("image dimensions too large"),
            Self::InvalidMimeType(cause) => write!(f, "invalid MIME type: {cause}"),
            Self::InvalidEncoding("") => f.write_str("invalid attachment data"),
            Self::InvalidEncoding(cause) => {
                write!(f, "invalid attachment data: {cause}")
            }
        }
    }
}

impl std::error::Error for PromptAttachError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::InvalidMimeType(err) => Some(err),
            _ => None,
        }
    }
}

/// Go `promptattach.IsText`: reports whether a media type is sent to the
/// model as text.
pub fn is_text(media_type: &str) -> bool {
    media_type.starts_with("text/")
        || media_type == "application/json"
        || media_type == "application/xml"
        || media_type.ends_with("+json")
        || media_type.ends_with("+xml")
}

/// Go `promptattach.DecodeBase64`: decodes standard base64 of at most
/// [`MAX_INLINE_BINARY_SIZE`] decoded bytes.
pub fn decode_base64(encoded: &str) -> Result<Vec<u8>, PromptAttachError> {
    match decode_base64_bounded(encoded, MAX_INLINE_BINARY_SIZE) {
        Ok(data) => Ok(data),
        Err(Base64BoundedError::TooLarge) => Err(PromptAttachError::TooLarge),
        Err(Base64BoundedError::Malformed(_)) => Err(PromptAttachError::InvalidEncoding("")),
    }
}

/// Go `promptattach.Document`: builds the document of an attachment.
/// Text-like inline data becomes inline text; images are bounded, then
/// resized and transcoded. The note, when not empty, describes a change to
/// tell the model about.
///
/// Go distinguishes a nil `InlineData` from an empty one; Rust's `Vec<u8>`
/// cannot, so `is_empty()` stands in for `== nil` throughout. The only
/// observable difference: Go runs an empty-but-non-nil `[]byte{}` through
/// content detection and image decoding, this port treats it as absent.
pub fn document(
    name: &str,
    mime_type: &str,
    mut source: DocumentSource,
) -> Result<(Document, String), PromptAttachError> {
    // Go reassigns the mimeType parameter when empty.
    let detected;
    let mut mime_type = mime_type;
    if mime_type.is_empty() {
        mime_type = if source.inline_data.is_empty() {
            "text/plain"
        } else {
            detected = detect_mime_type_by_content(&source.inline_data);
            detected.as_str()
        };
    }
    let (media_type, _) =
        mediatype::parse_media_type(mime_type).map_err(PromptAttachError::InvalidMimeType)?;
    if source.inline_data.len() > MAX_INLINE_BINARY_SIZE {
        return Err(PromptAttachError::TooLarge);
    }
    if !source.inline_data.is_empty() && is_text(&media_type) {
        // Go: utf8.Valid check, then move the bytes to InlineText.
        match String::from_utf8(source.inline_data) {
            Ok(text) => {
                source.inline_text = text;
                source.inline_data = Vec::new();
            }
            Err(_) => return Err(PromptAttachError::InvalidText),
        }
    }
    // Go also checks !utf8.ValidString(InlineText); a Rust String is always
    // valid UTF-8, so only the size bound remains.
    if source.inline_data.is_empty() && source.inline_text.len() > MAX_INLINE_FILE_SIZE {
        return Err(PromptAttachError::InvalidText);
    }
    let mut doc = Document {
        name: name.to_string(),
        mime_type: media_type.clone(),
        size: (source.inline_text.len() + source.inline_data.len()) as i64,
        source,
    };
    if !doc.source.inline_data.is_empty() && media_type.starts_with("image/") {
        // Go: image.DecodeConfig — header-only dimension read.
        let (width, height) = ImageReader::new(std::io::Cursor::new(&doc.source.inline_data))
            .with_guessed_format()
            .map_err(|err| err.to_string())
            .and_then(|reader| reader.into_dimensions().map_err(|err| err.to_string()))
            .map_err(PromptAttachError::Undecodable)?;
        let (width, height) = (width as i64, height as i64);
        // Go: cfg.Width <= 0 || cfg.Height <= 0 || cfg.Width > MaxImagePixels/cfg.Height
        if width <= 0 || height <= 0 || width > MAX_IMAGE_PIXELS / height {
            return Err(PromptAttachError::TooManyPixels);
        }
        doc.mime_type = detect_mime_type_by_content(&doc.source.inline_data);
        // Go passes the doc pointer through ProcessAttachmentWithMetadata;
        // it clones the document internally.
        let part = MessagePart {
            kind: Some(MessagePartType::Document),
            text: String::new(),
            image_url: None,
            file: None,
            document: Some(doc),
        };
        let (processed, resized) = process_attachment_with_metadata(&part)
            .map_err(|err| PromptAttachError::Undecodable(err.to_string()))?;
        if let Some(resized) = resized {
            return Ok((processed, format_dimension_note(&resized)));
        }
        return Ok((processed, String::new()));
    }
    if doc.source.inline_data.is_empty() && doc.source.inline_text.is_empty() {
        return Ok((doc, format!("[Attachment: {name} (empty)]")));
    }
    Ok((doc, String::new()))
}

/// Go `promptattach.AudioMIME`: returns the canonical form of an audio MIME
/// type, or false when value is not one. Go's `FormatMediaType` iterates the
/// param map in random order only insofar as it sorts the names first — this
/// port sorts too, so the canonical string is deterministic.
pub fn audio_mime(value: &str) -> (String, bool) {
    if value.len() > 256 {
        return (String::new(), false);
    }
    let Ok((media_type, params)) = mediatype::parse_media_type(value) else {
        return (String::new(), false);
    };
    if !media_type.starts_with("audio/") || media_type.contains('*') {
        return (String::new(), false);
    }
    let canonical = mediatype::format_media_type(&media_type, &params);
    (
        canonical.clone(),
        !canonical.is_empty() && canonical.len() <= 256,
    )
}

/// Go `promptattach.DecodeDataURI`: decodes a data URI (RFC 2397), base64 or
/// percent-encoded, of at most [`MAX_INLINE_BINARY_SIZE`] decoded bytes.
/// Errors never quote the URI.
pub fn decode_data_uri(uri: &str) -> Result<(String, Vec<u8>), PromptAttachError> {
    let Some(rest) = cut_prefix_fold(uri, "data:") else {
        return Err(PromptAttachError::InvalidEncoding("not a data URI"));
    };
    let Some((header, payload)) = rest.split_once(',') else {
        return Err(PromptAttachError::InvalidEncoding("data URI has no comma"));
    };
    let mut media_type = header;
    let mut is_base64 = false;
    // The last ';' segment decides base64-ness, case-insensitively.
    if let Some(semi) = header.rfind(';') {
        if header[semi + 1..].trim().eq_ignore_ascii_case("base64") {
            media_type = &header[..semi];
            is_base64 = true;
        }
    }
    // An empty or ";"-prefixed media type defaults to text/plain, keeping
    // the parameters.
    let default_media;
    let trimmed = media_type.trim();
    if trimmed.is_empty() || trimmed.starts_with(';') {
        default_media = format!("text/plain{trimmed}");
        media_type = &default_media;
    }
    // Go validates the (possibly parameterised) media type and discards the
    // parse result; the header-derived string is what gets returned.
    mediatype::parse_media_type(media_type).map_err(PromptAttachError::InvalidMimeType)?;
    // The payload is URL-encoded even when base64 (e.g. %3D padding); an
    // escape takes 3 bytes. Go: limit = StdEncoding.EncodedLen(MaxInlineBinarySize)
    // = (n + 2) / 3 * 4 for base64.
    let limit = if is_base64 {
        MAX_INLINE_BINARY_SIZE.div_ceil(3) * 4
    } else {
        MAX_INLINE_BINARY_SIZE
    };
    if payload.len() > 3 * limit {
        return Err(PromptAttachError::TooLarge);
    }
    let Some(decoded) = path_unescape(payload) else {
        return Err(PromptAttachError::InvalidEncoding(
            "invalid percent-encoding in data URI",
        ));
    };
    if is_base64 {
        // Go hands the unescaped bytes straight to DecodeBase64 (Go strings
        // hold arbitrary bytes); the &str bound rejects non-UTF-8 payloads
        // here, which are not valid base64 either way.
        let encoded =
            String::from_utf8(decoded).map_err(|_| PromptAttachError::InvalidEncoding(""))?;
        let data = decode_base64(&encoded)?;
        return Ok((media_type.to_string(), data));
    }
    if decoded.len() > MAX_INLINE_BINARY_SIZE {
        return Err(PromptAttachError::TooLarge);
    }
    Ok((media_type.to_string(), decoded))
}

/// Go `cutPrefixFold`: strips a case-insensitive ASCII prefix.
fn cut_prefix_fold<'a>(s: &'a str, prefix: &str) -> Option<&'a str> {
    let head = s.get(..prefix.len())?;
    if !head.eq_ignore_ascii_case(prefix) {
        return None;
    }
    Some(&s[prefix.len()..])
}

/// Port of Go `net/url.PathUnescape`: decodes `%XX` sequences; `+` stays a
/// literal `+` (unlike `QueryUnescape`). `None` on an invalid or truncated
/// escape. The output is bytes: Go strings hold arbitrary bytes and a data
/// URI payload may carry non-UTF-8 after unescaping.
fn path_unescape(s: &str) -> Option<Vec<u8>> {
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] != b'%' {
            out.push(bytes[i]);
            i += 1;
            continue;
        }
        if i + 2 >= bytes.len() || !is_hex(bytes[i + 1]) || !is_hex(bytes[i + 2]) {
            return None;
        }
        out.push(un_hex(bytes[i + 1]) << 4 | un_hex(bytes[i + 2]));
        i += 3;
    }
    Some(out)
}

fn is_hex(c: u8) -> bool {
    c.is_ascii_hexdigit()
}

fn un_hex(c: u8) -> u8 {
    match c {
        b'0'..=b'9' => c - b'0',
        b'a'..=b'f' => c - b'a' + 10,
        // Callers validate with is_hex first.
        _ => c - b'A' + 10,
    }
}
