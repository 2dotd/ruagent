//! Port of docker-agent `pkg/chat/image_metadata.go`.

use super::mime::detect_content_type;

/// Go `chat.MaxImageDimension`: the maximum width or height for resized
/// images.
pub const MAX_IMAGE_DIMENSION: i64 = 2000;
/// Go `chat.MaxImageBytes`: the maximum size of a resized image in bytes.
pub const MAX_IMAGE_BYTES: usize = 4_500_000;

/// Go `chat.DetectMimeTypeByContent`: detects the MIME type of data by
/// inspecting its content (magic bytes). Returns the MIME type or
/// "application/octet-stream" if unknown. This supplements extension-based
/// detection for files with missing or wrong extensions.
pub fn detect_mime_type_by_content(data: &[u8]) -> String {
    if data.is_empty() {
        return "application/octet-stream".to_string();
    }

    // Check WebP first — the content sniffer doesn't recognise a bare WEBP
    // payload (its mask also requires the "VP" chunk marker).
    if data.len() >= 12 && &data[0..4] == b"RIFF" && &data[8..12] == b"WEBP" {
        return "image/webp".to_string();
    }

    // The sniffer returns types like "image/jpeg", "image/png", "image/gif",
    // "application/pdf", etc. For our purposes we accept it as-is (as Go
    // does with http.DetectContentType).
    detect_content_type(data)
}

/// Go `chat.ImageResizeResult`: holds the output of an image resize operation.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ImageResizeResult {
    /// The (possibly re-encoded) image bytes.
    pub data: Vec<u8>,
    /// The MIME type of the output image.
    pub mime_type: String,
    /// Dimensions of the input image.
    pub original_width: i64,
    pub original_height: i64,
    /// Dimensions of the output image.
    pub width: i64,
    pub height: i64,
    /// Whether the image was actually modified.
    pub resized: bool,
}

/// Go `chat.FormatDimensionNote`: produces a human-readable note describing
/// the resize mapping. This helps the model translate coordinates from the
/// resized image back to the original.
///
/// Because [`crate::chat::resize_image`] uses fit_dimensions (which preserves
/// aspect ratio), the X and Y scale factors are always equal in practice. If
/// they ever differ (e.g. because the function is called with a manually
/// constructed result), separate per-axis factors are emitted so that
/// coordinate mapping remains correct.
pub fn format_dimension_note(r: &ImageResizeResult) -> String {
    if !r.resized {
        return String::new();
    }
    let scale_x = r.original_width as f64 / r.width as f64;
    let scale_y = r.original_height as f64 / r.height as f64;

    // Uniform scaling (the normal path): a single factor suffices.
    const EPSILON: f64 = 0.01;
    if (scale_x - scale_y).abs() < EPSILON {
        return format!(
            "[Image: original {}x{}, displayed at {}x{}. Multiply coordinates by {:.2} to map to original image.]",
            r.original_width, r.original_height, r.width, r.height, scale_x
        );
    }

    // Non-uniform scaling: provide separate X and Y factors.
    format!(
        "[Image: original {}x{}, displayed at {}x{}. Multiply X coordinates by {:.2} and Y coordinates by {:.2} to map to original image.]",
        r.original_width, r.original_height, r.width, r.height, scale_x, scale_y
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detect_mime_type_by_content_cases() {
        // Go TestDetectMimeTypeByContent (image_test.go).
        let cases: Vec<(&str, Vec<u8>, &str)> = vec![
            ("empty", vec![], "application/octet-stream"),
            (
                "png",
                vec![0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A],
                "image/png",
            ),
            ("jpeg", vec![0xFF, 0xD8, 0xFF, 0xE0], "image/jpeg"),
            ("gif87a", b"GIF87a".to_vec(), "image/gif"),
            ("gif89a", b"GIF89a".to_vec(), "image/gif"),
            (
                "webp",
                [b"RIFF".to_vec(), vec![0, 0, 0, 0], b"WEBP".to_vec()].concat(),
                "image/webp",
            ),
            ("pdf", b"%PDF-1.4".to_vec(), "application/pdf"),
            (
                "text",
                b"Hello, world!".to_vec(),
                "text/plain; charset=utf-8",
            ),
        ];
        for (name, data, want) in cases {
            assert_eq!(detect_mime_type_by_content(&data), want, "{name}");
        }
    }

    #[test]
    fn format_dimension_note_cases() {
        // Go TestFormatDimensionNote (image_test.go).
        // Not resized.
        let result = ImageResizeResult {
            resized: false,
            ..Default::default()
        };
        assert!(format_dimension_note(&result).is_empty());

        // Uniform scaling.
        let result = ImageResizeResult {
            resized: true,
            original_width: 4000,
            original_height: 3000,
            width: 2000,
            height: 1500,
            ..Default::default()
        };
        let note = format_dimension_note(&result);
        assert!(note.contains("original 4000x3000"));
        assert!(note.contains("displayed at 2000x1500"));
        assert!(note.contains("Multiply coordinates by 2.00"));
        // Should NOT contain separate X/Y factors.
        assert!(!note.contains("X coordinates"));

        // Non-uniform scaling: manually constructed result with different X
        // and Y scale factors.
        let result = ImageResizeResult {
            resized: true,
            original_width: 4000,
            original_height: 2000,
            width: 2000,
            height: 2000,
            ..Default::default()
        };
        let note = format_dimension_note(&result);
        assert!(note.contains("original 4000x2000"));
        assert!(note.contains("displayed at 2000x2000"));
        assert!(note.contains("Multiply X coordinates by 2.00"));
        assert!(note.contains("Y coordinates by 1.00"));
    }
}
