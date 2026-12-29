//! Port of `docker-agent/pkg/tui/dialog/attachment_preview.go`.

use std::any::Any;
use std::sync::Arc;

use crate::ansi;
use crate::components::editor::attachment_preview::AttachmentPreview;
use crate::components::scrollview;
use crate::components::tool::shell::preview::hardwrap;
use crate::core::layout::{Model, Sizeable};
use crate::dialog::base::{render_separator, render_title};
use crate::dialog::common::dialog::Dialog;
use crate::dialog::readonly_scroll_dialog::{ReadOnlyScrollDialog, ReadOnlyScrollDialogSize};
use crate::image::{self, Inline};
use crate::styles::{self, Styles};
use crate::tea::{Cmd, Msg};

pub const ATTACHMENT_PREVIEW_LAYER_ID: &str = "attachment-preview";

/// Shows text or a bounded image preview (`attachmentPreviewDialog`).
pub(crate) struct AttachmentPreviewDialog {
    scroll: ReadOnlyScrollDialog,
}

/// Creates a new attachment preview dialog (`NewAttachmentPreviewDialog`).
pub fn new_attachment_preview_dialog(
    mut preview: AttachmentPreview,
    render_images: bool,
) -> Box<dyn Dialog> {
    let mut picture = Inline::default();
    if preview.is_image {
        const MAX_PIXELS: usize = 16_000_000;
        match decode_image_config(&preview.image_data) {
            None => {
                preview.content =
                    "Image preview unavailable: invalid or unsupported image data.".to_string();
            }
            Some((width, height, format)) => {
                if width == 0 || height == 0 || width > MAX_PIXELS / height {
                    preview.content =
                        "Image preview unavailable: image exceeds the 16 megapixel preview limit."
                            .to_string();
                } else {
                    preview.content = format!("image/{format} · {width} × {height} pixels");
                    if render_images {
                        if let Some(inline) = image::from_bytes(
                            &preview.title,
                            &format!("image/{format}"),
                            &preview.image_data,
                        ) {
                            picture = inline;
                        } else {
                            preview.content.push_str(
                                "\n\nImage preview unavailable: unable to decode image data.",
                            );
                        }
                    } else {
                        preview.content.push_str(
                            "\n\nImage rendering is disabled or unsupported in this terminal.",
                        );
                    }
                }
            }
        }
    }

    let mut cached: Option<Vec<String>> = None;
    let mut cached_width: i32 = 0;
    let mut cached_styles: Option<Arc<Styles>> = None;

    let size = ReadOnlyScrollDialogSize {
        width_percent: 80,
        min_width: 40,
        max_width: 140,
        height_percent: 80,
        height_max: 60,
    };
    let scroll = ReadOnlyScrollDialog::new(
        size,
        Box::new(move |width, _max_height| {
            let current = styles::current();
            if let (Some(ref lines), Some(ref prev)) = (&cached, &cached_styles) {
                if cached_width == width && Arc::ptr_eq(prev, &current) {
                    return lines.clone();
                }
            }
            cached_width = width;
            cached_styles = Some(Arc::clone(&current));

            let title = ansi::truncate(&preview.title, width.max(0) as usize, "…");
            let mut lines = vec![
                render_title(&title, width, current.dialog_title_style.clone()),
                render_separator(width),
                String::new(),
            ];
            let wrap_width = width.max(1) as usize;
            for line in preview.content.split('\n') {
                for wrapped in hardwrap(line, wrap_width, true).split('\n') {
                    lines.push(wrapped.to_string());
                }
            }
            lines.extend(image::render_markers(&picture, width.max(0) as usize));
            cached = Some(lines.clone());
            lines
        }),
    );

    Box::new(AttachmentPreviewDialog { scroll })
}

fn decode_image_config(data: &[u8]) -> Option<(usize, usize, &'static str)> {
    // PNG
    const PNG_SIG: &[u8; 8] = b"\x89PNG\r\n\x1a\n";
    if data.len() >= 24 && &data[..8] == PNG_SIG && &data[12..16] == b"IHDR" {
        let w = u32::from_be_bytes([data[16], data[17], data[18], data[19]]) as usize;
        let h = u32::from_be_bytes([data[20], data[21], data[22], data[23]]) as usize;
        return Some((w, h, "png"));
    }
    // GIF
    if data.len() >= 10 && (&data[..6] == b"GIF87a" || &data[..6] == b"GIF89a") {
        let w = u16::from_le_bytes([data[6], data[7]]) as usize;
        let h = u16::from_le_bytes([data[8], data[9]]) as usize;
        return Some((w, h, "gif"));
    }
    // JPEG SOF0/SOF2
    if data.len() >= 4 && data[0] == 0xFF && data[1] == 0xD8 {
        let mut i = 2usize;
        while i + 4 < data.len() {
            if data[i] != 0xFF {
                break;
            }
            let marker = data[i + 1];
            i += 2;
            if marker == 0xD9 || marker == 0xDA {
                break;
            }
            if marker == 0x00 || (0xD0..=0xD7).contains(&marker) {
                continue;
            }
            let seg_len = u16::from_be_bytes([data[i], data[i + 1]]) as usize;
            if seg_len < 2 || i + seg_len > data.len() {
                break;
            }
            if (marker == 0xC0 || marker == 0xC2) && seg_len >= 7 {
                let h = u16::from_be_bytes([data[i + 3], data[i + 4]]) as usize;
                let w = u16::from_be_bytes([data[i + 5], data[i + 6]]) as usize;
                return Some((w, h, "jpeg"));
            }
            i += seg_len;
        }
    }
    None
}

impl Sizeable for AttachmentPreviewDialog {
    fn set_size(&mut self, width: usize, height: usize) -> Cmd {
        self.scroll.set_size(width, height)
    }
}

impl Model for AttachmentPreviewDialog {
    fn init(&mut self) -> Cmd {
        Cmd::none()
    }

    fn update(&mut self, msg: Msg) -> Cmd {
        self.scroll.update(msg)
    }

    fn view(&mut self) -> String {
        self.scroll.view()
    }
}

impl Dialog for AttachmentPreviewDialog {
    fn position(&mut self) -> (i32, i32) {
        self.scroll.position()
    }

    fn as_any_mut(&mut self) -> &mut dyn Any {
        self
    }

    fn active_scrollview(&mut self) -> Option<&mut scrollview::Model> {
        Some(&mut self.scroll.scrollview)
    }
}
