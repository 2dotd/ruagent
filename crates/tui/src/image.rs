//! Partial port of docker-agent `pkg/tui/image` (`image.go`): the
//! [`Inline`] data type shared with `tui::types` (`Message.Images`,
//! `AssistantMedia.Image`). The loading, probing, rendering and writer
//! halves of the package land with the image wave; only the plain data
//! struct is needed here.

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
}
