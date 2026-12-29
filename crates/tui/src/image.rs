//! Port of docker-agent `pkg/tui/image` (`image.go`, `probe.go`,
//! `writer.go`): the [`Inline`] data type shared with `tui::types`
//! (`Message.Images`, `AssistantMedia.Image`), the kitty marker/rendering
//! half, image loading/decoding (`from_bytes`, `from_base64`,
//! `load_markdown_reference`, `from_tool_result`), the terminal graphics
//! probe ([`probe`], unix only) and the frame-level kitty [`writer`].

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{LazyLock, Mutex};

#[cfg(unix)]
mod probe;
#[cfg(unix)]
pub use probe::supports_kitty_graphics;
mod writer;

#[cfg(test)]
mod image_tests;

pub use writer::{ForegroundLayer, Writer};

/// `image.Inline`: one decoded image ready for terminal rendering.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Inline {
    /// Display name (e.g. `image-1`, or the document name).
    pub name: String,
    /// MIME type of the original bytes.
    pub mime: String,
    /// Decoded PNG bytes the terminal renderer draws.
    pub png_data: Vec<u8>,
    /// Pixel dimensions of the source image.
    pub width: usize,
    pub height: usize,
}

/// `maxImageCols`.
const MAX_IMAGE_COLS: usize = 60;
/// `maxImageRows`.
const MAX_IMAGE_ROWS: usize = 20;
/// `maxInlineRegistryEntries`.
const MAX_INLINE_REGISTRY_ENTRIES: usize = 128;
/// `markerPrefix`.
const MARKER_PREFIX: &str = "\x1b_cagent-image;";
/// `kittyMaxChunkSize`.
const KITTY_MAX_CHUNK_SIZE: usize = 4096;

/// `renderingDisabled`: global switch set by [`set_rendering_enabled`].
static RENDERING_DISABLED: AtomicBool = AtomicBool::new(false);

/// `SetRenderingEnabled`: controls whether the full-screen TUI reserves
/// image rows.
pub fn set_rendering_enabled(enabled: bool) {
    RENDERING_DISABLED.store(!enabled, Ordering::Relaxed);
}

/// Serializes tests that flip [`set_rendering_enabled`]: the switch is
/// process-wide, and tests in several modules toggle it.
#[cfg(test)]
pub(crate) fn test_lock() -> std::sync::MutexGuard<'static, ()> {
    static LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());
    LOCK.lock().unwrap_or_else(|e| e.into_inner())
}

/// `Render`: returns a kitty image sequence and the rows reserved by it.
/// Like Go, this does not consult the rendering-disabled switch (only
/// [`render_markers`] does).
pub fn render(img: &Inline, width: usize) -> Vec<String> {
    if img.png_data.is_empty() || img.width == 0 || img.height == 0 || width == 0 {
        return Vec::new();
    }

    let (cols, rows) = cell_size(img, width);

    let mut out = vec![format!("  {}", kitty_sequence(&img.png_data, cols, rows))];
    out.extend(std::iter::repeat_with(String::new).take(rows - 1));
    out
}

/// `KittySequence`: encodes PNG data as a kitty graphics escape sequence.
pub fn kitty_sequence(png_data: &[u8], cols: usize, rows: usize) -> String {
    use base64::Engine as _;
    let encoded = base64::engine::general_purpose::STANDARD.encode(png_data);
    let mut out = String::new();
    let mut offset = 0;
    while offset < encoded.len() {
        let end = (offset + KITTY_MAX_CHUNK_SIZE).min(encoded.len());
        let more = usize::from(end < encoded.len());
        if offset == 0 {
            out.push_str(&format!(
                "\x1b_Ga=T,t=d,f=100,q=2,C=1,c={cols},r={rows},m={more};{}\x1b\\",
                &encoded[offset..end]
            ));
        } else {
            out.push_str(&format!("\x1b_Gm={more};{}\x1b\\", &encoded[offset..end]));
        }
        offset = end;
    }
    out
}

/// `RenderMarkers`: renders a compact marker on every occupied row. The
/// normal TUI resolves these after viewport clipping, which lets it crop
/// images that are partially scrolled off-screen without copying PNG
/// data into every row.
///
/// Returns an empty vec when rendering is disabled, the image has no PNG
/// data or non-positive dimensions, or `width` is zero (Go's `width <= 0`
/// guard; `usize` makes negative widths unrepresentable).
pub fn render_markers(img: &Inline, width: usize) -> Vec<String> {
    if RENDERING_DISABLED.load(Ordering::Relaxed)
        || img.png_data.is_empty()
        || img.width == 0
        || img.height == 0
        || width == 0
    {
        return Vec::new();
    }
    let (cols, rows) = cell_size(img, width);
    let id = register_image(image_id(&img.png_data), img.clone());
    (0..rows)
        .map(|row| format!("  {MARKER_PREFIX}{id};{cols};{rows};{row}\x1b\\"))
        .collect()
}

/// `cellSize`: the marker grid for an image at the given terminal width.
fn cell_size(img: &Inline, width: usize) -> (usize, usize) {
    let cols = width.saturating_sub(4).clamp(1, MAX_IMAGE_COLS);
    let rows = rows_for(img, cols);
    if rows <= MAX_IMAGE_ROWS {
        return (cols, rows);
    }

    // Shrink both dimensions together. Capping rows alone stretches tall
    // and square images horizontally because terminal cells are roughly
    // twice as tall as they are wide.
    let cols = cols.min(((MAX_IMAGE_ROWS * 2) * img.width / img.height).max(1));
    let rows = rows_for(img, cols).min(MAX_IMAGE_ROWS);
    (cols, rows)
}

/// Go's `(img.Height*cols+2*img.Width-1)/(2*img.Width)` with the `max(1)`
/// floor; integer division matches Go's `int` truncation.
fn rows_for(img: &Inline, cols: usize) -> usize {
    let exact = img.height * cols + 2 * img.width - 1;
    (exact / (2 * img.width)).max(1)
}

/// `imageID`: FNV-1a 32 of the PNG data, never zero.
fn image_id(data: &[u8]) -> u32 {
    let mut hash: u32 = 2166136261;
    for byte in data {
        hash ^= u32::from(*byte);
        hash = hash.wrapping_mul(16777619);
    }
    if hash != 0 {
        hash
    } else {
        1
    }
}

/// `inlineRegistry`: LRU of registered images (most recent last).
static INLINE_REGISTRY: LazyLock<Mutex<InlineRegistry>> =
    LazyLock::new(|| Mutex::new(InlineRegistry::default()));

#[derive(Default)]
struct InlineRegistry {
    entries: HashMap<u32, Inline>,
    order: Vec<u32>,
}

/// `registerImage`: stores the image under its id (probing upward on
/// collision) and evicts the least recently used entry past the cap.
fn register_image(id: u32, img: Inline) -> u32 {
    let mut registry = INLINE_REGISTRY.lock().expect("image registry lock");
    let mut id = id;
    loop {
        if let Some(existing) = registry.entries.get(&id) {
            if existing.png_data == img.png_data {
                // Same bytes: refresh and move to front.
                registry.entries.insert(id, img);
                registry.order.retain(|&registered| registered != id);
                registry.order.push(id);
                return id;
            }
            id = if id == u32::MAX { 1 } else { id + 1 };
            continue;
        }

        registry.entries.insert(id, img);
        registry.order.push(id);
        if registry.order.len() > MAX_INLINE_REGISTRY_ENTRIES {
            if let Some(oldest) = registry.order.first().copied() {
                registry.order.remove(0);
                registry.entries.remove(&oldest);
            }
        }
        return id;
    }
}

/// `registeredImage`: looks up an image by id and marks it most recently
/// used.
fn registered_image(id: u32) -> Option<Inline> {
    let mut registry = INLINE_REGISTRY.lock().expect("image registry lock");
    let position = registry
        .order
        .iter()
        .position(|&registered| registered == id)?;
    let img = registry.entries.get(&id)?.clone();
    registry.order.remove(position);
    registry.order.push(id);
    Some(img)
}

/// `image.MarkdownReference`: one image reference `![alt](source)` in markdown.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct MarkdownReference {
    pub alt: String,
    pub source: String,
    pub start: usize,
    pub end: usize,
}

const MAX_MARKDOWN_IMAGE_BYTES: usize = 20 * 1024 * 1024;

/// `MarkdownReferences`: extracts `![alt](source)` references outside fenced
/// and inline code spans.
pub fn markdown_references(markdown: &str) -> Vec<MarkdownReference> {
    if !markdown.contains("![") {
        return Vec::new();
    }
    let bytes = markdown.as_bytes();
    let mut refs = Vec::new();
    let mut i = 0;
    let mut fence_char: u8 = 0;
    let mut fence_len: usize = 0;
    let mut at_line_start = true;

    while i < bytes.len() {
        if at_line_start {
            let mut j = i;
            let mut spaces = 0;
            while j < bytes.len() && bytes[j] == b' ' && spaces < 3 {
                j += 1;
                spaces += 1;
            }
            if j < bytes.len() && (bytes[j] == b'`' || bytes[j] == b'~') {
                let ch = bytes[j];
                let mut k = j;
                while k < bytes.len() && bytes[k] == ch {
                    k += 1;
                }
                let count = k - j;
                if count >= 3 {
                    if fence_len == 0 {
                        fence_char = ch;
                        fence_len = count;
                    } else if ch == fence_char && count >= fence_len {
                        let rest_end = markdown[k..]
                            .find('\n')
                            .map(|p| k + p)
                            .unwrap_or(bytes.len());
                        if markdown[k..rest_end].trim().is_empty() {
                            fence_len = 0;
                            fence_char = 0;
                        }
                    }
                    i = markdown[k..]
                        .find('\n')
                        .map(|p| k + p + 1)
                        .unwrap_or(bytes.len());
                    at_line_start = true;
                    continue;
                }
            }
            at_line_start = false;
        }

        if fence_len > 0 {
            i = markdown[i..]
                .find('\n')
                .map(|p| i + p + 1)
                .unwrap_or(bytes.len());
            at_line_start = true;
            continue;
        }

        if bytes[i] == b'\n' {
            i += 1;
            at_line_start = true;
            continue;
        }

        if bytes[i] == b'`' {
            let mut ticks = 0;
            let mut k = i;
            while k < bytes.len() && bytes[k] == b'`' {
                ticks += 1;
                k += 1;
            }
            if let Some(close) = find_closing_backticks(markdown, k, ticks) {
                i = close;
                continue;
            }
            i = k;
            continue;
        }

        if bytes[i] == b'!' && i + 1 < bytes.len() && bytes[i + 1] == b'[' {
            if let Some((alt, source, end)) = parse_image_ref(markdown, i) {
                // Go extends the range to the enclosing link for
                // `[![alt](src)](dest)`; the hand-rolled parser applies the
                // same extension at the parsed image position.
                let (start, end) = linked_image_range(markdown, i, end);
                refs.push(MarkdownReference {
                    alt,
                    source,
                    start,
                    end,
                });
                i = end;
                continue;
            }
        }

        i += markdown[i..]
            .chars()
            .next()
            .map(char::len_utf8)
            .unwrap_or(1);
    }

    refs
}

fn find_closing_backticks(s: &str, mut i: usize, count: usize) -> Option<usize> {
    let bytes = s.as_bytes();
    while i < bytes.len() {
        if bytes[i] == b'`' {
            let mut k = i;
            while k < bytes.len() && bytes[k] == b'`' {
                k += 1;
            }
            if k - i == count {
                return Some(k);
            }
            i = k;
        } else {
            i += 1;
        }
    }
    None
}

/// Parses `![alt](source)` starting at the `!` of `start`, mirroring Go's
/// `markdownImageRangePattern`:
/// `!\[([^\]\n]*)\]\([ \t]*(?:<([^>\n]+)>|([^ \t)\n]+))(?:[ \t]+(?:"…"|'…'|(…)))?[ \t]*\)`.
fn parse_image_ref(s: &str, start: usize) -> Option<(String, String, usize)> {
    let bytes = s.as_bytes();
    let mut i = start + 2;
    while i < bytes.len() && bytes[i] != b']' && bytes[i] != b'\n' {
        i += 1;
    }
    if i >= bytes.len() || bytes[i] != b']' {
        return None;
    }
    let alt = s[start + 2..i].to_string();
    let mut j = i + 1;
    if j >= bytes.len() || bytes[j] != b'(' {
        return None;
    }
    j += 1;
    while j < bytes.len() && (bytes[j] == b' ' || bytes[j] == b'\t') {
        j += 1;
    }
    let source;
    if j < bytes.len() && bytes[j] == b'<' {
        let content_start = j + 1;
        let mut k = content_start;
        while k < bytes.len() && bytes[k] != b'>' && bytes[k] != b'\n' {
            k += 1;
        }
        if k >= bytes.len() || bytes[k] != b'>' || k == content_start {
            return None;
        }
        source = s[content_start..k].to_string();
        j = k + 1;
    } else {
        let content_start = j;
        while j < bytes.len()
            && bytes[j] != b' '
            && bytes[j] != b'\t'
            && bytes[j] != b')'
            && bytes[j] != b'\n'
        {
            j += 1;
        }
        if j == content_start {
            return None;
        }
        source = s[content_start..j].to_string();
    }
    // Optional title: [ \t]+ ("…" | '…' | (…)), each closing char
    // exclusive of newlines (Go's regex character classes).
    let mut k = j;
    while k < bytes.len() && (bytes[k] == b' ' || bytes[k] == b'\t') {
        k += 1;
    }
    if k > j && k < bytes.len() {
        let quote = bytes[k];
        if quote == b'"' || quote == b'\'' || quote == b'(' {
            let mut m = k + 1;
            while m < bytes.len() && bytes[m] != quote && bytes[m] != b'\n' {
                m += 1;
            }
            if m < bytes.len() && bytes[m] == quote {
                k = m + 1;
            }
        }
    }
    while k < bytes.len() && (bytes[k] == b' ' || bytes[k] == b'\t') {
        k += 1;
    }
    if k >= bytes.len() || bytes[k] != b')' {
        return None;
    }
    Some((alt, source, k + 1))
}

/// `markdownLinkedImageRange`: extends an image range to the whole link
/// when the image is wrapped as `[![alt](src)](dest)`, tracking nested
/// parentheses and backslash escapes. Go applies this per regex match; the
/// hand-rolled parser applies it at the position it parsed.
fn linked_image_range(s: &str, start: usize, end: usize) -> (usize, usize) {
    let bytes = s.as_bytes();
    if start == 0
        || bytes[start - 1] != b'['
        || end + 2 > bytes.len()
        || bytes[end..end + 2] != [b']', b'(']
    {
        return (start, end);
    }
    let mut depth: i64 = 1;
    let mut i = end + 2;
    while i < bytes.len() {
        match bytes[i] {
            // Skip the escaped byte (Go's `case '\\': i++` plus the loop
            // increment skips two bytes).
            b'\\' => i += 1,
            b'(' => depth += 1,
            b')' => {
                depth -= 1;
                if depth == 0 {
                    return (start - 1, i + 1);
                }
            }
            _ => {}
        }
        i += 1;
    }
    (start, end)
}

/// `FromBase64`: decodes and normalizes one base64-encoded image.
pub fn from_base64(name: &str, mime_type: &str, encoded: &str) -> Option<Inline> {
    if encoded.trim().is_empty() {
        return None;
    }
    let decoded = ruagent_core::chat::decode_base64_bounded(
        encoded,
        ruagent_core::chat::MAX_INLINE_BINARY_SIZE,
    )
    .ok()?;
    from_bytes(name, mime_type, &decoded)
}

/// `FromBytes`: normalizes encoded image bytes for terminal rendering.
/// MIME type falls back to content detection, the image is resized within
/// provider limits when possible, then decoded and re-encoded as PNG.
pub fn from_bytes(name: &str, mime_type: &str, data: &[u8]) -> Option<Inline> {
    let detected = if ruagent_core::chat::is_image_mime_type(mime_type) {
        None
    } else {
        Some(ruagent_core::chat::detect_mime_type_by_content(data))
    };
    let mime_type = detected.as_deref().unwrap_or(mime_type);
    if !ruagent_core::chat::is_image_mime_type(mime_type) {
        return None;
    }
    let resized;
    let resize_err = match ruagent_core::chat::resize_image(data, mime_type) {
        Ok(result) => {
            resized = Some(result);
            None
        }
        Err(err) => {
            resized = None;
            Some(err)
        }
    };
    let (data, mime_type) = match &resized {
        Some(result) => (result.data.as_slice(), result.mime_type.as_str()),
        None => (data, mime_type),
    };
    decode_inline(name, mime_type, data, resize_err.as_ref())
}

/// `decodeInline`: decodes normalized image bytes and re-encodes them as
/// PNG. A Go `chat.ErrImageDimensions` resize error rejects the image
/// before any pixel decode (the original bytes must not be used as a
/// fallback); any other resize error is survivable and the original data
/// is decoded as-is.
fn decode_inline(
    name: &str,
    mime_type: &str,
    data: &[u8],
    resize_err: Option<&ruagent_core::chat::ResizeImageError>,
) -> Option<Inline> {
    if matches!(
        resize_err,
        Some(ruagent_core::chat::ResizeImageError::Dimensions { .. })
    ) {
        return None;
    }
    // Go `stdimage.Decode` sniffs the format from the content (image/gif
    // registered by the package import); the image crate guesses the same.
    let img = image::io::Reader::new(std::io::Cursor::new(data))
        .with_guessed_format()
        .ok()?
        .decode()
        .ok()?;
    let mut png_buf = std::io::Cursor::new(Vec::new());
    img.write_to(&mut png_buf, image::ImageOutputFormat::Png)
        .ok()?;
    Some(Inline {
        name: name.to_string(),
        mime: mime_type.to_string(),
        png_data: png_buf.into_inner(),
        width: img.width() as usize,
        height: img.height() as usize,
    })
}

/// `isWindowsDrivePath`: reports whether source is an absolute Windows
/// path (`C:\...` or `C:/...`), whose drive letter a URL parser would
/// misread as a scheme. Real URI schemes are never a single letter, so
/// this cannot re-admit file:// or sandbox:// sources.
fn is_windows_drive_path(source: &str) -> bool {
    let bytes = source.as_bytes();
    if bytes.len() < 3 || bytes[1] != b':' || (bytes[2] != b'\\' && bytes[2] != b'/') {
        return false;
    }
    bytes[0].is_ascii_alphabetic()
}

/// `LoadMarkdownReference`: resolves a data URI, local path, or public
/// HTTP URL. DEVIATION: async and takes a [`Context`] for request
/// cancellation (Go binds the context to the http.Request).
pub async fn load_markdown_reference(
    ctx: &ruagent_core::context::Context,
    reference: &MarkdownReference,
) -> Option<Inline> {
    let mut name = reference.alt.clone();
    if name.is_empty() {
        name = std::path::Path::new(&reference.source)
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or("")
            .to_string();
    }

    if let Some(rest) = reference.source.strip_prefix("data:") {
        let comma = rest.find(',')?;
        let header = &rest[..comma];
        let mime = header.strip_suffix(";base64")?;
        let payload = &rest[comma + 1..];
        let decoded =
            ruagent_core::chat::decode_base64_bounded(payload, MAX_MARKDOWN_IMAGE_BYTES).ok()?;
        return from_bytes(&name, mime, &decoded);
    }

    let parsed = url::Url::parse(&reference.source).ok();
    if parsed
        .as_ref()
        .is_some_and(|p| p.scheme() == "http" || p.scheme() == "https")
    {
        let client = ruagent_platform::httpclient::ssrf::new_safe_client(
            std::time::Duration::from_secs(10),
            false,
        );
        let response = tokio::select! {
            res = client.get(reference.source.as_str()).send() => res.ok()?,
            _ = ctx.cancelled() => return None,
        };
        let status = response.status().as_u16();
        if !(200..300).contains(&status) {
            return None;
        }
        let mime = response
            .headers()
            .get("Content-Type")
            .and_then(|v| v.to_str().ok())
            .map(|v| v.split(';').next().unwrap_or("").trim().to_string())
            .unwrap_or_default();
        let mut data = Vec::new();
        let mut response = response;
        loop {
            let chunk = tokio::select! {
                res = response.chunk() => res.ok()?,
                _ = ctx.cancelled() => return None,
            };
            let Some(chunk) = chunk else { break };
            data.extend_from_slice(&chunk);
            if data.len() > MAX_MARKDOWN_IMAGE_BYTES {
                return None;
            }
        }
        return from_bytes(&name, &mime, &data);
    }

    // Sources come from LLM-generated markdown, so local schemes like
    // file:// and sandbox:// would let a prompt-injected response read
    // arbitrary local files (confused deputy). Only bare paths pass.
    // Absolute Windows paths (C:\…) are bare paths too, even though a
    // URL parser reads their drive letter as a single-letter scheme.
    // DEVIATION: Go's url.Parse is lenient where the url crate is strict;
    // a parse error falls through to the bare-path branch exactly like
    // Go's `parsed == nil`, and Windows drive paths are re-allowed below.
    if let Some(p) = &parsed {
        if !p.scheme().is_empty() && !is_windows_drive_path(&reference.source) {
            return None;
        }
    }
    use std::io::Read as _;
    let mut file = std::fs::File::open(&reference.source).ok()?;
    let mut data = Vec::new();
    file.by_ref()
        .take(u64::try_from(MAX_MARKDOWN_IMAGE_BYTES).ok()? + 1)
        .read_to_end(&mut data)
        .ok()?;
    if data.len() > MAX_MARKDOWN_IMAGE_BYTES {
        return None;
    }
    from_bytes(&name, "", &data)
}

/// `FromToolResult`: converts displayable images attached to a
/// `ToolCallResult` (base64 `Images` plus image `Documents`).
pub fn from_tool_result(result: Option<&ruagent_core::tools::ToolCallResult>) -> Vec<Inline> {
    let Some(res) = result else {
        return Vec::new();
    };
    let mut images = Vec::with_capacity(res.images.len() + res.documents.len());
    for (i, img) in res.images.iter().enumerate() {
        let name = format!("image-{}", i + 1);
        if let Some(inline) = from_base64(&name, &img.mime_type, &img.data) {
            images.push(inline);
        }
    }
    for doc in &res.documents {
        if !ruagent_core::chat::is_image_mime_type(&doc.mime_type) || doc.data.is_empty() {
            continue;
        }
        let name = if doc.name.is_empty() {
            "image"
        } else {
            doc.name.as_str()
        };
        if let Some(inline) = from_base64(name, &doc.mime_type, &doc.data) {
            images.push(inline);
        }
    }
    images
}
