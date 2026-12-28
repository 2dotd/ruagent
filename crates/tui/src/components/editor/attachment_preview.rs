//! Port of `docker-agent/pkg/tui/components/editor/attachment_preview.go`.

use std::io::Read;
use std::path::Path;

#[allow(dead_code)]
const MAX_ATTACHMENT_PREVIEW_BYTES: usize = 20 << 20;

/// Keeps encoded image bytes out of the terminal text path (`AttachmentPreview`).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct AttachmentPreview {
    pub title: String,
    pub content: String,
    pub mime: String,
    pub image_data: Vec<u8>,
    pub is_image: bool,
}

#[allow(dead_code)]
pub(crate) fn load_attachment_preview(title: &str, path: &str) -> AttachmentPreview {
    let mut preview = AttachmentPreview {
        title: safe_preview_label(title),
        ..Default::default()
    };
    let file = match std::fs::File::open(Path::new(path)) {
        Ok(f) => f,
        Err(err) => {
            preview.content = format!("Unable to read attachment: {}", safe_preview_label(&err.to_string()));
            return preview;
        }
    };
    let mut data = Vec::new();
    if let Err(err) = file
        .take((MAX_ATTACHMENT_PREVIEW_BYTES + 1) as u64)
        .read_to_end(&mut data)
    {
        preview.content = format!("Unable to read attachment: {}", safe_preview_label(&err.to_string()));
        return preview;
    }
    if data.len() > MAX_ATTACHMENT_PREVIEW_BYTES {
        preview.content =
            "Attachment preview unavailable: file exceeds the 20 MiB preview limit.".to_string();
        return preview;
    }

    if let Some(mime) = detect_decodable_image_mime(&data) {
        preview.mime = mime.to_string();
        preview.is_image = true;
        preview.image_data = data;
        return preview;
    }

    preview.mime = detect_mime(&data).to_string();
    match std::str::from_utf8(&data) {
        Ok(text)
            if !text
                .chars()
                .any(|r| r.is_control() && r != '\n' && r != '\r' && r != '\t') =>
        {
            preview.content = text.replace("\r\n", "\n").replace('\r', "\n");
        }
        _ => {
            preview.content = format!(
                "Attachment preview unavailable: binary or terminal-control data ({}).",
                preview.mime
            );
        }
    }
    preview
}

#[allow(dead_code)]
pub(crate) fn safe_preview_label(text: &str) -> String {
    text.chars()
        .map(|r| if r.is_control() { '\u{FFFD}' } else { r })
        .collect()
}

#[allow(dead_code)]
fn detect_decodable_image_mime(data: &[u8]) -> Option<&'static str> {
    if data.starts_with(b"\x89PNG\r\n\x1a\n") {
        Some("image/png")
    } else if data.starts_with(b"GIF87a") || data.starts_with(b"GIF89a") {
        Some("image/gif")
    } else if data.starts_with(&[0xff, 0xd8, 0xff]) {
        Some("image/jpeg")
    } else {
        None
    }
}

#[allow(dead_code)]
fn detect_mime(data: &[u8]) -> &'static str {
    if let Some(m) = detect_decodable_image_mime(data) {
        return m;
    }
    if data.starts_with(b"RIFF") && data.get(8..12) == Some(b"WEBP") {
        return "image/webp";
    }
    if std::str::from_utf8(data).is_ok() {
        "text/plain; charset=utf-8"
    } else {
        "application/octet-stream"
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // TestLoadAttachmentPreview_SVGShowsTextAndUnsupportedBinaryFailsGracefully
    #[test]
    fn load_attachment_preview_svg_shows_text_and_unsupported_binary_fails_gracefully() {
        let dir = tempfile::tempdir().unwrap();

        let svg_path = dir.path().join("diagram.svg");
        let svg_content = r#"<svg xmlns="http://www.w3.org/2000/svg"><circle r="5"/></svg>"#;
        std::fs::write(&svg_path, svg_content).unwrap();

        let svg_preview = load_attachment_preview("diagram.svg", &svg_path.to_string_lossy());
        assert!(!svg_preview.is_image, "SVG should fall through to text preview");
        assert_eq!(svg_preview.content, svg_content);

        // Fake binary .webp bytes (not decodable by stdlib png/gif/jpeg decoders)
        let webp_path = dir.path().join("photo.webp");
        std::fs::write(
            &webp_path,
            [0x52, 0x49, 0x46, 0x46, 0x00, 0x00, 0x00, 0x00, 0x57, 0x45, 0x42, 0x50],
        )
        .unwrap();

        let webp_preview = load_attachment_preview("photo.webp", &webp_path.to_string_lossy());
        assert!(
            !webp_preview.is_image,
            "undecodable image format should not claim raster preview"
        );
        assert!(webp_preview.content.contains("Attachment preview unavailable"));
    }
}
