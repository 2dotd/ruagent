//! Port of `pkg/leantui/ui/image.go`: inline kitty-protocol image rendering.
//!
//! `InlineImage` aliases [`ruagent_tui::image::Inline`]. `render_inline_image`
//! and `kitty_sequence` mirror `pkg/tui/image` (`Render`, `KittySequence`)
//! until that half of `ruagent_tui::image` is ported.

use std::fmt::Write as _;

use base64::Engine;
pub use ruagent_tui::image::Inline as InlineImage;

const MAX_IMAGE_COLS: usize = 60;
const MAX_IMAGE_ROWS: usize = 20;
const KITTY_MAX_CHUNK_SIZE: usize = 4096;

/// `RenderInlineImage`: renders a kitty image sequence and reserves its rows.
pub fn render_inline_image(img: &InlineImage, width: usize) -> Vec<String> {
    if img.png_data.is_empty() || img.width == 0 || img.height == 0 || width == 0 {
        return Vec::new();
    }
    let (cols, rows) = cell_size(img, width);
    let mut out = Vec::with_capacity(rows);
    out.push(format!("  {}", kitty_sequence(&img.png_data, cols, rows)));
    for _ in 1..rows {
        out.push(String::new());
    }
    out
}

fn cell_size(img: &InlineImage, width: usize) -> (usize, usize) {
    let cols = width.saturating_sub(4).clamp(1, MAX_IMAGE_COLS);
    let rows = (img.height * cols).div_ceil(2 * img.width).max(1);
    if rows <= MAX_IMAGE_ROWS {
        return (cols, rows);
    }
    let cols = cols.min(((MAX_IMAGE_ROWS * 2) * img.width / img.height).max(1));
    let rows = (img.height * cols)
        .div_ceil(2 * img.width)
        .clamp(1, MAX_IMAGE_ROWS);
    (cols, rows)
}

pub(crate) fn kitty_sequence(png_data: &[u8], cols: usize, rows: usize) -> String {
    let encoded = base64::engine::general_purpose::STANDARD.encode(png_data);
    let mut out = String::new();
    let mut offset = 0;
    while offset < encoded.len() {
        let end = (offset + KITTY_MAX_CHUNK_SIZE).min(encoded.len());
        let more = usize::from(end < encoded.len());
        if offset == 0 {
            let _ = write!(
                out,
                "\x1b_Ga=T,t=d,f=100,q=2,C=1,c={cols},r={rows},m={more};{}\x1b\\",
                &encoded[offset..end]
            );
        } else {
            let _ = write!(out, "\x1b_Gm={more};{}\x1b\\", &encoded[offset..end]);
        }
        offset = end;
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn test_png_data() -> Vec<u8> {
        // Minimal valid 2x1 RGBA PNG.
        vec![
            0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a, 0x00, 0x00, 0x00, 0x0d, 0x49, 0x48,
            0x44, 0x52, 0x00, 0x00, 0x00, 0x02, 0x00, 0x00, 0x00, 0x01, 0x08, 0x06, 0x00, 0x00,
            0x00, 0xf4, 0x22, 0x7f, 0x8a, 0x00, 0x00, 0x00, 0x10, 0x49, 0x44, 0x41, 0x54, 0x78,
            0x9c, 0x63, 0xf8, 0xcf, 0xc0, 0xf0, 0x1f, 0x00, 0x03, 0x00, 0xff, 0xff, 0x04, 0xfe,
            0x02, 0xfe, 0x3b, 0x5b, 0x8a, 0x9c, 0x00, 0x00, 0x00, 0x00, 0x49, 0x45, 0x4e, 0x44,
            0xae, 0x42, 0x60, 0x82,
        ]
    }

    // TestRenderInlineImageIncludesKittyImageSequence
    #[test]
    fn render_inline_image_includes_kitty_image_sequence() {
        let img = InlineImage {
            name: "sample.png".to_string(),
            mime: "image/png".to_string(),
            png_data: test_png_data(),
            width: 2,
            height: 1,
        };

        let lines = render_inline_image(&img, 80);
        let joined = lines.join("\n");

        assert!(joined.contains("\x1b_G"));
        assert!(joined.contains("a=T"));
        assert!(joined.contains("f=100"));
        assert_eq!(lines.len(), 15);
        assert_eq!(lines[0], format!("  {}", kitty_sequence(&img.png_data, 60, 15)));
        for line in &lines[1..] {
            assert!(
                line.is_empty(),
                "remaining rows must only reserve space for the image"
            );
        }
    }
}
