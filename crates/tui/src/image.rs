//! Partial port of docker-agent `pkg/tui/image` (`image.go`): the
//! [`Inline`] data type shared with `tui::types` (`Message.Images`,
//! `AssistantMedia.Image`) plus the marker half of the package
//! (`RenderMarkers`, `cellSize`, the inline-image registry and the
//! rendering-enabled switch) that the tool wave's inline-image wrapper
//! and the chat page need. The loading, probing, kitty rendering and
//! writer halves land with the full image wave.

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{LazyLock, Mutex};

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

#[cfg(test)]
mod tests {
    use super::*;

    /// `Inline` is plain data: defaults are empty and every field round-trips.
    #[test]
    fn inline_fields_and_default() {
        let d = Inline::default();
        assert_eq!(d.name, "");
        assert_eq!(d.mime, "");
        assert!(d.png_data.is_empty());
        assert_eq!(d.width, 0);
        assert_eq!(d.height, 0);

        let img = Inline {
            name: "image-1".into(),
            mime: "image/png".into(),
            png_data: vec![0x89, b'P', b'N', b'G'],
            width: 64,
            height: 32,
        };
        assert_eq!(img.name, "image-1");
        assert_eq!(img.mime, "image/png");
        assert_eq!(img.png_data, [0x89, b'P', b'N', b'G']);
        assert_eq!((img.width, img.height), (64, 32));
        assert_eq!(img, img.clone());
    }

    /// `cellSize` for the factory test's 1600x900 screenshot at width 40:
    /// cols = min(36, 60) = 36, rows = (900*36 + 3199) / 3200 = 11.
    #[test]
    fn cell_size_and_markers() {
        let img = Inline {
            name: "screenshot.png".into(),
            mime: "image/png".into(),
            png_data: b"png".to_vec(),
            width: 1600,
            height: 900,
        };
        let (cols, rows) = cell_size(&img, 40);
        assert_eq!((cols, rows), (36, 11));

        let lines = render_markers(&img, 40);
        assert_eq!(lines.len(), 11);
        for (row, line) in lines.iter().enumerate() {
            assert!(line.starts_with("  \x1b_cagent-image;"), "line {row}");
            assert!(line.contains(";36;11;"), "line {row}");
            assert!(line.ends_with(&format!(";{row}\x1b\\")), "line {row}");
        }

        // Tall image: rows cap at 20 and cols shrink with the aspect.
        let tall = Inline {
            width: 100,
            height: 4000,
            png_data: b"tall".to_vec(),
            ..Default::default()
        };
        let (cols, rows) = cell_size(&tall, 60);
        assert_eq!(rows, MAX_IMAGE_ROWS);
        assert_eq!(cols, ((MAX_IMAGE_ROWS * 2) * 100 / 4000).clamp(1, 56));
    }

    /// Guard rows: no PNG data, non-positive dimensions and zero width
    /// yield no markers. (The `renderingDisabled` switch is global
    /// process state; toggling it here would race parallel tests, so it
    /// is only exercised by the full image wave's tests.)
    #[test]
    fn render_markers_guards() {
        let img = Inline {
            png_data: b"png".to_vec(),
            width: 16,
            height: 16,
            ..Default::default()
        };
        assert!(render_markers(&Inline::default(), 40).is_empty());
        assert!(render_markers(
            &Inline {
                width: 0,
                ..img.clone()
            },
            40
        )
        .is_empty());
        assert!(render_markers(
            &Inline {
                height: 0,
                ..img.clone()
            },
            40
        )
        .is_empty());
        assert!(render_markers(&img, 0).is_empty());
    }
}

/// `image.MarkdownReference`: one image reference `![alt](source)` in markdown.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct MarkdownReference {
    pub alt: String,
    pub source: String,
    pub start: usize,
    pub end: usize,
}

const MAX_MARKDOWN_IMAGE_BYTES: usize = 10 * 1024 * 1024;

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
                        let rest_end = markdown[k..].find('\n').map(|p| k + p).unwrap_or(bytes.len());
                        if markdown[k..rest_end].trim().is_empty() {
                            fence_len = 0;
                            fence_char = 0;
                        }
                    }
                    i = markdown[k..].find('\n').map(|p| k + p + 1).unwrap_or(bytes.len());
                    at_line_start = true;
                    continue;
                }
            }
            at_line_start = false;
        }

        if fence_len > 0 {
            i = markdown[i..].find('\n').map(|p| i + p + 1).unwrap_or(bytes.len());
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
                refs.push(MarkdownReference {
                    alt,
                    source,
                    start: i,
                    end,
                });
                i = end;
                continue;
            }
        }

        i += markdown[i..].chars().next().map(char::len_utf8).unwrap_or(1);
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

fn parse_image_ref(s: &str, start: usize) -> Option<(String, String, usize)> {
    let bytes = s.as_bytes();
    let mut i = start + 2;
    while i < bytes.len() {
        if bytes[i] == b'\\' && i + 1 < bytes.len() {
            i += 2;
            continue;
        }
        if bytes[i] == b'\n' {
            return None;
        }
        if bytes[i] == b']' {
            break;
        }
        i += 1;
    }
    if i >= bytes.len() || bytes[i] != b']' {
        return None;
    }
    let alt = s[start + 2..i].to_string();
    let open_paren = i + 1;
    if open_paren >= bytes.len() || bytes[open_paren] != b'(' {
        return None;
    }
    let mut j = open_paren + 1;
    while j < bytes.len() {
        if bytes[j] == b'\\' && j + 1 < bytes.len() {
            j += 2;
            continue;
        }
        if bytes[j] == b'\n' || bytes[j] == b'\r' {
            return None;
        }
        if bytes[j] == b')' {
            let raw_src = s[open_paren + 1..j].trim();
            if raw_src.is_empty() {
                return None;
            }
            let source = raw_src.split_whitespace().next().unwrap_or("").to_string();
            return Some((alt, source, j + 1));
        }
        j += 1;
    }
    None
}

/// `FromBytes`: decodes an image header (PNG) into [`Inline`].
pub fn from_bytes(name: &str, mime: &str, data: &[u8]) -> Option<Inline> {
    let (width, height) = png_dimensions(data)?;
    Some(Inline {
        name: name.to_string(),
        mime: mime.to_string(),
        png_data: data.to_vec(),
        width,
        height,
    })
}

fn png_dimensions(data: &[u8]) -> Option<(usize, usize)> {
    const PNG_SIG: &[u8; 8] = b"\x89PNG\r\n\x1a\n";
    if data.len() < 24 || &data[..8] != PNG_SIG || &data[12..16] != b"IHDR" {
        return None;
    }
    let w = u32::from_be_bytes([data[16], data[17], data[18], data[19]]) as usize;
    let h = u32::from_be_bytes([data[20], data[21], data[22], data[23]]) as usize;
    if w == 0 || h == 0 {
        return None;
    }
    Some((w, h))
}

/// `LoadMarkdownReference`: loads a `data:` URI markdown image reference.
pub fn load_markdown_reference(reference: &MarkdownReference) -> Option<Inline> {
    let mut name = reference.alt.clone();
    if name.is_empty() {
        name = std::path::Path::new(&reference.source)
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or("")
            .to_string();
    }
    let rest = reference.source.strip_prefix("data:")?;
    let comma = rest.find(',')?;
    let header = &rest[..comma];
    let mime = header.strip_suffix(";base64")?;
    let payload = &rest[comma + 1..];
    let decoded = ruagent_core::chat::decode_base64_bounded(payload, MAX_MARKDOWN_IMAGE_BYTES).ok()?;
    from_bytes(&name, mime, &decoded)
}

/// `FromToolResult`: converts decoded images attached to a `ToolCallResult`.
pub fn from_tool_result(result: Option<&ruagent_core::tools::ToolCallResult>) -> Vec<Inline> {
    let Some(res) = result else {
        return Vec::new();
    };
    res.images
        .iter()
        .enumerate()
        .filter_map(|(i, img)| {
            let bytes =
                ruagent_core::chat::decode_base64_bounded(&img.data, MAX_MARKDOWN_IMAGE_BYTES)
                    .ok()?;
            from_bytes(&format!("image-{}", i + 1), &img.mime_type, &bytes)
        })
        .collect()
}
