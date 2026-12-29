//! Port of docker-agent `pkg/tui/image/writer_test.go`.
//!
//! DEVIATION: Go's tests share one `*bytes.Buffer` between the test and the
//! `Writer`; Rust's `Writer` owns its output, so tests observe it through an
//! `Arc<Mutex<Vec<u8>>>` (`SharedOut`) or an `Arc`-shared `FailSecondWrite`.

use std::io::{self, Write};
use std::sync::{Arc, Mutex};

use super::super::{kitty_sequence, render_markers, test_lock, Inline, MARKER_PREFIX};
use super::*;
use crate::lipgloss::Rect;

/// `failSecondWrite`: fails the second `write` call with "terminal write
/// failed", then behaves normally. DEVIATION: `Arc`-shared because `Writer`
/// takes ownership of the output.
#[derive(Clone)]
struct FailSecondWrite {
    state: Arc<Mutex<FailSecondWriteState>>,
}

#[derive(Default)]
struct FailSecondWriteState {
    buf: Vec<u8>,
    writes: usize,
    failed: bool,
}

impl FailSecondWrite {
    fn new() -> Self {
        Self {
            state: Arc::new(Mutex::new(FailSecondWriteState::default())),
        }
    }

    /// `Reset`.
    fn reset(&self) {
        self.state.lock().expect("state lock").buf.clear();
    }

    /// `String`.
    fn contents(&self) -> String {
        String::from_utf8(self.state.lock().expect("state lock").buf.clone()).expect("valid utf-8")
    }
}

impl Write for FailSecondWrite {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        let mut state = self.state.lock().expect("state lock");
        state.writes += 1;
        if state.writes == 2 && !state.failed {
            state.failed = true;
            Err(io::Error::other("terminal write failed"))
        } else {
            state.buf.extend_from_slice(buf);
            Ok(buf.len())
        }
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

/// Shared stand-in for Go's `*bytes.Buffer` test output.
#[derive(Clone)]
struct SharedOut(Arc<Mutex<Vec<u8>>>);

impl SharedOut {
    fn new() -> (Self, Arc<Mutex<Vec<u8>>>) {
        let buffer = Arc::new(Mutex::new(Vec::new()));
        (Self(buffer.clone()), buffer)
    }
}

impl Write for SharedOut {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.0.lock().expect("buffer lock").extend_from_slice(buf);
        Ok(buf.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

fn contents(out: &Arc<Mutex<Vec<u8>>>) -> String {
    String::from_utf8(out.lock().expect("buffer lock").clone()).expect("valid utf-8")
}

fn reset(out: &Arc<Mutex<Vec<u8>>>) {
    out.lock().expect("buffer lock").clear();
}

/// Go's `writeFrame` helper: reset the output, write "frame", return it.
fn write_frame(writer: &mut Writer, buffer: &Arc<Mutex<Vec<u8>>>) -> String {
    reset(buffer);
    writer.write_all(b"frame").expect("write frame");
    contents(buffer)
}

/// Encodes a `width`x`height` gray PNG the way Go's
/// `png.Encode(&data, stdimage.NewGray(...))` does.
fn gray_png(width: u32, height: u32) -> Vec<u8> {
    let gray = ::image::GrayImage::new(width, height);
    let mut out = Vec::new();
    gray.write_to(
        &mut std::io::Cursor::new(&mut out),
        ::image::ImageOutputFormat::Png,
    )
    .expect("encode gray png");
    out
}

/// Go `TestWriterRetriesImageStateAfterOverlayWriteFailure`.
#[test]
fn test_writer_retries_image_state_after_overlay_write_failure() {
    let output = FailSecondWrite::new();
    let mut writer = Writer::new(output.clone());
    writer.set_content(&kitty_sequence(b"png-data", 20, 10), &[]);

    assert!(writer.write_all(b"first frame").is_err());
    assert!(writer.uploaded.is_empty());
    assert!(writer.dirty);
    assert!(!writer.active);

    output.reset();
    assert!(writer.write_all(b"second frame").is_ok());
    let rendered = output.contents();
    assert!(
        rendered.contains("a=t,t=d"),
        "failed image upload must be retried"
    );
    assert!(
        rendered.contains("a=d,d=a"),
        "failed placement reset must be retried"
    );
}

/// Go `TestWriterExtractsAndOverlaysKittyImage`.
#[test]
fn test_writer_extracts_and_overlays_kitty_image() {
    let data = b"png-data";
    let content = format!("header\n    {}\n", kitty_sequence(data, 20, 10));
    let (out, buffer) = SharedOut::new();
    let mut writer = Writer::new(out);

    let clean = writer.set_content(&content, &[]);
    assert!(!clean.contains("\x1b_G"));
    assert_eq!(clean, "header\n    \n");

    assert!(writer.write_all(b"frame").is_ok());
    let rendered = contents(&buffer);
    assert!(rendered.starts_with("frame"));
    assert!(rendered.contains("a=t,t=d,f=100"));
    assert!(rendered.contains("\x1b[2;5H"));
    assert!(rendered.contains("a=p,i="));
    assert!(rendered.contains("c=20,r=10"));
}

/// Go `TestWriterOnlyUploadsUnchangedImageOnce`.
#[test]
fn test_writer_only_uploads_unchanged_image_once() {
    let (out, buffer) = SharedOut::new();
    let mut writer = Writer::new(out);
    writer.set_content(&kitty_sequence(b"png-data", 20, 10), &[]);
    assert!(writer.write_all(b"first").is_ok());

    reset(&buffer);
    writer.set_content(&kitty_sequence(b"png-data", 20, 10), &[]);
    assert!(writer.write_all(b"second").is_ok());
    let rendered = contents(&buffer);
    assert!(
        !rendered.contains("a=t,t=d"),
        "image data should remain cached"
    );
    assert!(
        rendered.contains("a=p"),
        "placement is refreshed after terminal text updates"
    );
}

/// Go `TestMarkerOverlayCropsScrolledImage`.
#[test]
fn test_marker_overlay_crops_scrolled_image() {
    let _guard = test_lock();
    let img = Inline {
        name: "test".into(),
        mime: String::new(),
        png_data: b"png-data".to_vec(),
        width: 100,
        height: 100,
    };
    let lines = render_markers(&img, 24);
    assert!(lines.len() >= 8);

    let (clean, overlays) = extract_overlays(&lines[4..8].join("\n"));
    assert_eq!(overlays.len(), 1);
    assert!(!clean.contains(MARKER_PREFIX));
    assert_eq!(overlays[0].y, 0);
    assert_eq!(overlays[0].rows, 4);
    assert!(overlays[0].source_y > 0);
    assert!((overlays[0].source_h as usize) < img.height);
}

/// Go `TestWriterClipsSingleVisibleUpscaledMarkerRow`.
#[test]
fn test_writer_clips_single_visible_upscaled_marker_row() {
    let _guard = test_lock();
    let img = Inline {
        name: String::new(),
        mime: String::new(),
        png_data: gray_png(16, 16),
        width: 16,
        height: 16,
    };
    let lines = render_markers(&img, 44);
    assert_eq!(lines.len(), 20);

    let (out, buffer) = SharedOut::new();
    let mut writer = Writer::new(out);

    writer.set_content(&lines.join("\n"), &[]);
    let commands = write_frame(&mut writer, &buffer);
    assert_eq!(
        commands.matches("\x1b_Ga=p,").count(),
        1,
        "contiguous marker rows remain grouped"
    );
    assert!(commands.contains(",c=40,r=20\x1b\\"));

    writer.set_content(&lines[0], &[]);
    writer.set_occlusion(Rect::new(12, 0, 13, 1));
    let commands = write_frame(&mut writer, &buffer);
    assert_eq!(commands.matches("\x1b_Ga=p,").count(), 2, "{commands}");
    assert!(commands.contains(",c=10,r=1,x=0,y=0,w=4,h=1\x1b\\"));
    assert!(commands.contains(",c=29,r=1,x=4,y=0,w=12,h=1\x1b\\"));
    assert!(commands.contains("\x1b[1;14H\x1b_Ga=p,"));
    assert!(!commands.contains("\x1b_Ga=t,"));

    writer.set_occlusion(Rect::new(2, 0, 42, 1));
    let commands = write_frame(&mut writer, &buffer);
    assert!(commands.contains("\x1b_Ga=d,"));
    assert!(!commands.contains("\x1b_Ga=p,"));

    writer.set_occlusion(Rect::default());
    let commands = write_frame(&mut writer, &buffer);
    assert_eq!(commands.matches("\x1b_Ga=p,").count(), 1);
    assert!(commands.contains("\x1b[1;3H\x1b_Ga=p,"));
    assert!(commands.contains(",c=40,r=1,"));
    assert!(!commands.contains("\x1b_Ga=t,"));

    // A foreground mask at the image edge must retain the later row's source offset.
    writer.set_content(
        &lines[15],
        &[ForegroundLayer {
            bounds: Rect::new(2, 0, 3, 1),
            image_content: String::new(),
        }],
    );
    let commands = write_frame(&mut writer, &buffer);
    assert_eq!(commands.matches("\x1b_Ga=p,").count(), 1);
    assert!(commands.contains("\x1b[1;4H\x1b_Ga=p,"));
    assert!(commands.contains(",c=39,r=1,x=0,y=12,w=16,h=1\x1b\\"));
}

/// Go `TestWriterUnsupportedTerminalStripsMarkersWithoutRendering`.
#[test]
fn test_writer_unsupported_terminal_strips_markers_without_rendering() {
    let _guard = test_lock();
    let img = Inline {
        name: String::new(),
        mime: String::new(),
        png_data: b"png-data".to_vec(),
        width: 100,
        height: 100,
    };
    let (out, buffer) = SharedOut::new();
    let mut writer = Writer::new(out);
    writer.set_supported(false);

    let clean = writer.set_content(&render_markers(&img, 40).join("\n"), &[]);
    assert!(!clean.contains(MARKER_PREFIX));
    assert!(writer.write_all(b"frame").is_ok());
    assert_eq!(contents(&buffer), "frame");
}

/// Go `TestWriterDisabledStripsMarkersWithoutRendering`.
#[test]
fn test_writer_disabled_strips_markers_without_rendering() {
    let _guard = test_lock();
    let img = Inline {
        name: String::new(),
        mime: String::new(),
        png_data: b"png-data".to_vec(),
        width: 100,
        height: 100,
    };
    let (out, buffer) = SharedOut::new();
    let mut writer = Writer::new(out);
    writer.set_enabled(false);

    let clean = writer.set_content(&render_markers(&img, 40).join("\n"), &[]);
    assert!(!clean.contains(MARKER_PREFIX));
    assert!(writer.write_all(b"frame").is_ok());
    assert_eq!(contents(&buffer), "frame");
}

/// Go `TestWriterDeletesPlacementWhenImageLeavesView`.
#[test]
fn test_writer_deletes_placement_when_image_leaves_view() {
    let (out, buffer) = SharedOut::new();
    let mut writer = Writer::new(out);
    writer.set_content(&kitty_sequence(b"png-data", 20, 10), &[]);
    assert!(writer.write_all(b"first").is_ok());

    reset(&buffer);
    writer.set_content("no image", &[]);
    assert!(writer.write_all(b"second").is_ok());
    assert!(contents(&buffer).contains("a=d,d=a"));
}

/// Go `TestWriterDisablingClearsExistingPlacements` (2 subtests → 2 fns).
#[test]
fn test_writer_disabling_clears_existing_placements_preference() {
    disabling_clears_existing_placements(false);
}

#[test]
fn test_writer_disabling_clears_existing_placements_capability() {
    disabling_clears_existing_placements(true);
}

fn disabling_clears_existing_placements(capability: bool) {
    let (out, buffer) = SharedOut::new();
    let mut writer = Writer::new(out);
    let content = kitty_sequence(b"png-data", 20, 10);
    writer.set_content(&content, &[]);
    assert!(writer.write_all(b"first frame").is_ok());
    reset(&buffer);
    if capability {
        writer.set_supported(false);
    } else {
        writer.set_enabled(false);
    }
    // A hidden pane can retain its previous frame without calling SetContent.
    assert!(writer.write_all(b"cached frame").is_ok());
    let rendered = contents(&buffer);
    assert!(rendered.contains("a=d,d=a"));
    assert!(!rendered.contains("a=p,i="));
    assert!(!rendered.contains("a=t,t=d"));
    reset(&buffer);
    writer.set_supported(true);
    writer.set_enabled(true);
    writer.set_content(&content, &[]);
    assert!(writer.write_all(b"enabled frame").is_ok());
    assert!(contents(&buffer).contains("a=p,i="));
}

/// Go `TestWriterClipsForegroundPreviewToViewport`.
#[test]
fn test_writer_clips_foreground_preview_to_viewport() {
    let _guard = test_lock();
    let img = Inline {
        name: String::new(),
        mime: String::new(),
        png_data: gray_png(100, 100),
        width: 100,
        height: 100,
    };
    let marker_lines = render_markers(&img, 24);
    assert!(marker_lines.len() >= 4);
    let layer_content = marker_lines.join("\n");
    let frame = format!("{}\n", " ".repeat(40)).repeat(11) + &" ".repeat(40);

    let (out, buffer) = SharedOut::new();
    let mut writer = Writer::new(out);

    // Partly off the left and top edges: clipped to (0,0) with non-zero source crop.
    writer.set_content(
        &frame,
        &[ForegroundLayer {
            bounds: Rect::new(-10, -2, 14, marker_lines.len() as i32 - 2),
            image_content: layer_content.clone(),
        }],
    );
    reset(&buffer);
    assert!(writer.write_all(b"frame").is_ok());
    let rendered = contents(&buffer);
    assert_eq!(rendered.matches("\x1b_Ga=p,").count(), 1);
    assert!(rendered.contains("\x1b[1;1H\x1b_Ga=p,"));
    assert!(!rendered.contains("\x1b[1;-"));
    assert!(!rendered.contains(",x=0,"));

    // Fully off-screen to the left: dropped completely.
    writer.set_content(
        &frame,
        &[ForegroundLayer {
            bounds: Rect::new(-30, 0, -6, marker_lines.len() as i32),
            image_content: layer_content,
        }],
    );
    reset(&buffer);
    assert!(writer.write_all(b"frame").is_ok());
    assert!(!contents(&buffer).contains("\x1b_Ga=p,"));
}
