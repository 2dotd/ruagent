//! Port of docker-agent `pkg/tui/image/writer.go`: overlays kitty graphics
//! on top of completed Bubble Tea frames (Bubble Tea consumes APC sequences
//! while parsing view content, so images must be drawn afterwards).

use std::collections::HashSet;
use std::fmt::Write as _;
use std::io::{self, Write};

use crate::lipgloss::Rect;
use base64::Engine as _;

#[cfg(test)]
#[path = "writer_tests.rs"]
mod writer_tests;

/// `image.overlay`: one placed image region.
#[derive(Debug, Clone, Default)]
struct Overlay {
    id: u32,
    png: Vec<u8>,
    x: i32,
    y: i32,
    cols: i32,
    rows: i32,
    pixel_w: i32,
    pixel_h: i32,
    source_x: i32,
    source_y: i32,
    source_w: i32,
    source_h: i32,
}

/// `image.Writer` adds kitty graphics after Bubble Tea has rendered its text
/// cell buffer.
///
/// DEVIATION: every method takes `&mut self` (Go shares one `*Writer` behind
/// a mutex); Rust's borrow checker replaces the lock. Go's `Fd`, `Read` and
/// `Close` passthroughs (terminal-file interface for Bubble Tea's TTY
/// detection) have no Rust counterpart.
pub struct Writer {
    out: Box<dyn Write + Send>,

    base: Vec<Overlay>,
    row_offset: i32,
    occlusion: Rect,
    overlays: Vec<Overlay>,
    uploaded: HashSet<u32>,
    active: bool,
    dirty: bool,
    enabled: bool,
    supported: bool,
}

impl Writer {
    /// `NewWriter`.
    pub fn new(out: impl Write + Send + 'static) -> Self {
        Self {
            out: Box::new(out),
            base: Vec::new(),
            row_offset: 0,
            occlusion: Rect::default(),
            overlays: Vec::new(),
            uploaded: HashSet::new(),
            active: false,
            dirty: false,
            enabled: true,
            supported: true,
        }
    }

    /// `SetSupported` records whether the terminal answered the Kitty
    /// graphics probe.
    pub fn set_supported(&mut self, supported: bool) {
        if self.supported != supported {
            self.supported = supported;
            if !supported {
                self.base = Vec::new();
                self.overlays = Vec::new();
            }
            self.dirty = true;
        }
    }

    /// `Supported` reports whether startup confirmed terminal image support.
    pub fn supported(&self) -> bool {
        self.supported
    }

    /// `RenderingEnabled` reports whether both the user setting and terminal
    /// support allow images.
    pub fn rendering_enabled(&self) -> bool {
        self.enabled && self.supported
    }

    /// `Enabled` reports the user preference independently of terminal
    /// support.
    pub fn enabled(&self) -> bool {
        self.enabled
    }

    /// `SetEnabled` controls whether image markers become terminal overlays.
    pub fn set_enabled(&mut self, enabled: bool) {
        if self.enabled != enabled {
            self.enabled = enabled;
            if !enabled {
                self.base = Vec::new();
                self.overlays = Vec::new();
            }
            self.dirty = true;
        }
    }

    /// `Invalidate` forces image data and placements to be rebuilt after the
    /// terminal clears graphics state, such as during a resize or terminal
    /// restore.
    pub fn invalidate(&mut self) {
        self.uploaded.clear();
        self.active = false;
        self.dirty = true;
    }

    /// `SetRowOffset` moves placements without discarding uploaded image
    /// data.
    pub fn set_row_offset(&mut self, row_offset: i32) {
        if self.row_offset != row_offset {
            self.row_offset = row_offset;
            self.dirty = true;
        }
    }

    /// `SetContent` extracts placements from the text frame and clips them
    /// around foreground layers. DEVIATION: Go's variadic
    /// `foreground ...ForegroundLayer` becomes a slice.
    pub fn set_content(&mut self, content: &str, foreground: &[ForegroundLayer]) -> String {
        let (clean, mut overlays) = extract_overlays(content);
        if !self.enabled || !self.supported {
            overlays = Vec::new();
        } else {
            let mut viewport = Rect::default();
            for layer in foreground {
                overlays = clip_overlays(&overlays, layer.bounds);
                if layer.image_content.contains(super::MARKER_PREFIX) {
                    if viewport.empty() {
                        viewport = frame_bounds(&clean);
                    }
                    let mut layer_lines: Vec<String> = layer
                        .image_content
                        .split('\n')
                        .map(str::to_string)
                        .collect();
                    let images = extract_marker_overlays(&mut layer_lines);
                    for mut img in images {
                        img.x += layer.bounds.min_x;
                        img.y += layer.bounds.min_y;
                        let (clipped, ok) = clip_overlay_to_viewport(img, viewport);
                        if ok {
                            overlays.push(clipped);
                        }
                    }
                }
            }
        }
        if !same_overlays(&self.base, &overlays) {
            self.base = overlays;
            self.update_overlays();
        }
        clean
    }

    /// `SetOcclusion` masks part of the cached frame without reprocessing its
    /// content.
    pub fn set_occlusion(&mut self, area: Rect) {
        if self.occlusion != area {
            self.occlusion = area;
            self.update_overlays();
        }
    }

    fn update_overlays(&mut self) {
        let overlays = clip_overlays(&self.base, self.occlusion);
        if !same_overlays(&self.overlays, &overlays) {
            self.overlays = overlays;
            self.dirty = true;
        }
    }
}

/// `image.ForegroundLayer`.
#[derive(Debug, Clone)]
pub struct ForegroundLayer {
    pub bounds: Rect,
    pub image_content: String,
}

/// DEVIATION: Go's `io.WriteString` + explicit short-write check becomes
/// `write_all`, which loops until the whole overlay is written. Go's partial
/// write count on failure is not reported (`write_all` yields only `Err`).
impl Write for Writer {
    fn write(&mut self, p: &[u8]) -> io::Result<usize> {
        let cleared = contains_bytes(p, b"\x1b[2J") || contains_bytes(p, b"\x1b[?1049h");
        // Go writes the frame text first and bails out before touching any
        // image state when the terminal write fails.
        self.out.write_all(p)?;

        if cleared {
            self.uploaded.clear();
            self.dirty = true;
            self.active = false;
        }
        if self.overlays.is_empty() && !self.active {
            return Ok(p.len());
        }

        let was_dirty = self.dirty;
        let mut new_uploads: Vec<u32> = Vec::new();
        let mut b = String::new();
        b.push_str("\x1b7");
        if was_dirty {
            b.push_str("\x1b_Ga=d,d=a,q=2\x1b\\");
        }
        for (index, image) in self.overlays.iter().enumerate() {
            if !self.uploaded.contains(&image.id) && !new_uploads.contains(&image.id) {
                write_transmission(&mut b, image.id, &image.png);
                new_uploads.push(image.id);
            }
            let _ = write!(b, "\x1b[{};{}H", self.row_offset + image.y + 1, image.x + 1);
            let _ = write!(
                b,
                "\x1b_Ga=p,i={},p={},q=2,C=1,c={},r={}",
                image.id,
                index + 1,
                image.cols,
                image.rows
            );
            if image.source_x > 0
                || image.source_y > 0
                || image.source_w < image.pixel_w
                || image.source_h < image.pixel_h
            {
                let _ = write!(
                    b,
                    ",x={},y={},w={},h={}",
                    image.source_x, image.source_y, image.source_w, image.source_h
                );
            }
            b.push_str("\x1b\\");
        }
        b.push_str("\x1b8");
        self.out.write_all(b.as_bytes())?;

        self.dirty = false;
        self.active = !self.overlays.is_empty();
        for id in new_uploads {
            self.uploaded.insert(id);
        }
        Ok(p.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        self.out.flush()
    }
}

fn contains_bytes(haystack: &[u8], needle: &[u8]) -> bool {
    haystack
        .windows(needle.len())
        .any(|window| window == needle)
}

/// `writeTransmission`: base64-chunked kitty image upload for one overlay.
fn write_transmission(b: &mut String, id: u32, data: &[u8]) {
    let encoded = base64::engine::general_purpose::STANDARD.encode(data);
    let mut offset = 0;
    while offset < encoded.len() {
        let end = (offset + super::KITTY_MAX_CHUNK_SIZE).min(encoded.len());
        let more = usize::from(end < encoded.len());
        if offset == 0 {
            let _ = write!(
                b,
                "\x1b_Ga=t,t=d,f=100,i={id},q=2,m={more};{}\x1b\\",
                &encoded[offset..end]
            );
        } else {
            let _ = write!(b, "\x1b_Gm={more};{}\x1b\\", &encoded[offset..end]);
        }
        offset = end;
    }
}

/// `sameOverlays`: compares placement-relevant fields (Go does not compare
/// the PNG bytes).
fn same_overlays(a: &[Overlay], b: &[Overlay]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    a.iter().zip(b).all(|(a, b)| {
        a.id == b.id
            && a.x == b.x
            && a.y == b.y
            && a.cols == b.cols
            && a.rows == b.rows
            && a.pixel_w == b.pixel_w
            && a.pixel_h == b.pixel_h
            && a.source_x == b.source_x
            && a.source_y == b.source_y
            && a.source_w == b.source_w
            && a.source_h == b.source_h
    })
}

/// `frameBounds`: the full text frame as a rectangle.
fn frame_bounds(frame: &str) -> Rect {
    if frame.is_empty() {
        return Rect::default();
    }
    let lines: Vec<&str> = frame.split('\n').collect();
    let mut width = 0i32;
    for line in &lines {
        width = width.max(crate::ansi::string_width(line) as i32);
    }
    Rect::new(0, 0, width, lines.len() as i32)
}

/// `clipOverlayToViewport`: crops one overlay to the visible viewport,
/// preserving its source crop.
fn clip_overlay_to_viewport(mut img: Overlay, viewport: Rect) -> (Overlay, bool) {
    if viewport.empty() {
        return (Overlay::default(), false);
    }
    let bounds = Rect::new(img.x, img.y, img.x + img.cols, img.y + img.rows);
    let visible = bounds.intersect(viewport);
    if visible.empty() {
        return (Overlay::default(), false);
    }
    if visible == bounds {
        return (img, true);
    }
    if img.source_h == 0 && img.source_y >= 0 && img.source_y < img.pixel_h {
        img.source_h = 1;
    }
    if img.source_w <= 0 || img.source_h <= 0 {
        return (Overlay::default(), false);
    }
    (img.crop(visible), true)
}

/// `clipOverlays`: splits overlays intersecting `area` into the up-to-four
/// visible pieces around the cut.
fn clip_overlays(overlays: &[Overlay], area: Rect) -> Vec<Overlay> {
    if area.empty() {
        return overlays.to_vec();
    }
    let mut clipped: Option<Vec<Overlay>> = None;
    for (i, img) in overlays.iter().enumerate() {
        let bounds = Rect::new(img.x, img.y, img.x + img.cols, img.y + img.rows);
        let cut = bounds.intersect(area);
        if cut.empty() {
            if let Some(c) = clipped.as_mut() {
                c.push(img.clone());
            }
            continue;
        }
        let c = clipped.get_or_insert_with(|| {
            let mut v = Vec::with_capacity(overlays.len() + 3);
            v.extend_from_slice(&overlays[..i]);
            v
        });
        // Upscaled marker rows can round to an empty source interval.
        // Normalize only the clipped copy.
        let mut img = img.clone();
        if img.source_h == 0 && img.source_y >= 0 && img.source_y < img.pixel_h {
            img.source_h = 1;
        }
        // Pair each visible cell rectangle with its portion of the existing
        // source crop.
        let pieces = [
            Rect::new(bounds.min_x, bounds.min_y, bounds.max_x, cut.min_y),
            Rect::new(bounds.min_x, cut.max_y, bounds.max_x, bounds.max_y),
            Rect::new(bounds.min_x, cut.min_y, cut.min_x, cut.max_y),
            Rect::new(cut.max_x, cut.min_y, bounds.max_x, cut.max_y),
        ];
        for piece in pieces {
            if !piece.empty() && img.source_w > 0 && img.source_h > 0 {
                c.push(img.crop(piece));
            }
        }
    }
    clipped.unwrap_or_else(|| overlays.to_vec())
}

impl Overlay {
    /// `crop`: maps one visible cell piece back onto the source image.
    /// Go's value receiver keeps `img` reusable across the piece loop.
    fn crop(&self, piece: Rect) -> Overlay {
        let mut o = self.clone();
        let x0 = (piece.min_x - o.x) * o.source_w / o.cols;
        let x1 = (piece.max_x - o.x) * o.source_w / o.cols;
        let y0 = (piece.min_y - o.y) * o.source_h / o.rows;
        let y1 = (piece.max_y - o.y) * o.source_h / o.rows;
        o.source_x += x0;
        o.source_y += y0;
        // A zero Kitty crop dimension would use the full image dimension.
        o.source_w = (x1 - x0).max(1);
        o.source_h = (y1 - y0).max(1);
        o.x = piece.min_x;
        o.y = piece.min_y;
        o.cols = piece.dx();
        o.rows = piece.dy();
        o
    }
}

/// `extractOverlays`: strips inline kitty graphics sequences from the frame
/// and returns the cleaned text plus the extracted placements.
fn extract_overlays(content: &str) -> (String, Vec<Overlay>) {
    let mut lines: Vec<String> = content.split('\n').map(str::to_string).collect();
    let mut overlays = extract_marker_overlays(&mut lines);
    for (y, line) in lines.iter_mut().enumerate() {
        while let Some(start) = line.find("\x1b_G") {
            let x = crate::ansi::string_width(&line[..start]) as i32;
            let mut encoded = String::new();
            let mut cols: i32 = 0;
            let mut rows: i32 = 0;
            let mut end = start;
            while line[end..].starts_with("\x1b_G") {
                let Some(stop_rel) = line[end + 3..].find("\x1b\\") else {
                    end += 3;
                    break;
                };
                let stop = end + 3 + stop_rel;
                let body = &line[end + 3..stop];
                // strings.Cut(body, ";")
                let (params, payload) = match body.find(';') {
                    Some(idx) => (&body[..idx], &body[idx + 1..]),
                    None => (body, ""),
                };
                for param in params.split(',') {
                    if let Some((key, value)) = param.split_once('=') {
                        match key {
                            "c" => cols = value.parse().unwrap_or(0),
                            "r" => rows = value.parse().unwrap_or(0),
                            _ => {}
                        }
                    }
                }
                encoded.push_str(payload);
                end = stop + 2;
            }
            if let Ok(data) = base64::engine::general_purpose::STANDARD.decode(encoded.as_bytes()) {
                if !data.is_empty() && cols > 0 && rows > 0 {
                    let (pixel_w, pixel_h) = png_dimensions(&data);
                    overlays.push(Overlay {
                        id: super::image_id(&data),
                        png: data.clone(),
                        x,
                        y: y as i32,
                        cols,
                        rows,
                        pixel_w,
                        pixel_h,
                        source_w: pixel_w,
                        source_h: pixel_h,
                        ..Default::default()
                    });
                }
            }
            let stripped = format!("{}{}", &line[..start], &line[end..]);
            *line = stripped;
        }
    }
    (lines.join("\n"), overlays)
}

/// Go's `png.DecodeConfig` ignores decode errors and leaves zero dimensions;
/// the image crate needs the PNG signature checked first because
/// `into_dimensions` errors on non-PNG data.
fn png_dimensions(data: &[u8]) -> (i32, i32) {
    const SIGNATURE: &[u8] = b"\x89PNG\r\n\x1a\n";
    if data.len() < SIGNATURE.len() || &data[..SIGNATURE.len()] != SIGNATURE {
        return (0, 0);
    }
    match ::image::io::Reader::new(std::io::Cursor::new(data)).with_guessed_format() {
        Ok(reader) => match reader.into_dimensions() {
            Ok((w, h)) => (w as i32, h as i32),
            Err(_) => (0, 0),
        },
        Err(_) => (0, 0),
    }
}

/// `extractMarkerOverlays`: strips `\x1b_cagent-image;...` markers from the
/// lines (in place) and merges contiguous marker rows of the same image into
/// single overlays.
fn extract_marker_overlays(lines: &mut [String]) -> Vec<Overlay> {
    let mut overlays: Vec<Overlay> = Vec::new();
    for (y, line) in lines.iter_mut().enumerate() {
        while let Some(start) = line.find(super::MARKER_PREFIX) {
            let prefix_end = start + super::MARKER_PREFIX.len();
            let Some(stop_rel) = line[prefix_end..].find("\x1b\\") else {
                // Unterminated marker: drop the prefix and rescan.
                let repaired = format!("{}{}", &line[..start], &line[prefix_end..]);
                *line = repaired;
                continue;
            };
            let stop = prefix_end + stop_rel;
            let fields: Vec<&str> = line[prefix_end..stop].split(';').collect();
            if fields.len() == 4 {
                // Go parses each field independently and calls
                // registeredImage even when other fields fail to parse
                // (ParseUint/Atoi yield 0 on error); mirror that order.
                let id = fields[0].parse::<u32>();
                let cols = fields[1].parse::<i32>();
                let total_rows = fields[2].parse::<i32>();
                let row = fields[3].parse::<i32>();
                // Go looks up `uint32(id64)` (0 on parse error) regardless of
                // the other fields' parse results.
                let img = super::registered_image(id.as_ref().map_or(0, |v| *v));
                if let (Ok(id), Ok(cols), Ok(total_rows), Ok(row), Some(img)) =
                    (id, cols, total_rows, row, img)
                {
                    if total_rows > 0 {
                        let x = crate::ansi::string_width(&line[..start]) as i32;
                        if let Some(last) = overlays.last_mut() {
                            let last_end_row = last.source_y + last.source_h;
                            let expected_source_y = (img.height as i32) * row / total_rows;
                            if last.id == id
                                && last.x == x
                                && last.y + last.rows == y as i32
                                && last_end_row == expected_source_y
                            {
                                last.rows += 1;
                                last.source_h =
                                    (img.height as i32) * (row + 1) / total_rows - last.source_y;
                            } else {
                                overlays.push(marker_overlay(
                                    id, &img, x, y as i32, cols, total_rows, row,
                                ));
                            }
                        } else {
                            overlays
                                .push(marker_overlay(id, &img, x, y as i32, cols, total_rows, row));
                        }
                    }
                }
            }
            let stripped = format!("{}{}", &line[..start], &line[stop + 2..]);
            *line = stripped;
        }
    }
    overlays
}

/// `markerOverlay`: one marker row as a single-row overlay with its source
/// slice of the registered image.
fn marker_overlay(
    id: u32,
    img: &super::Inline,
    x: i32,
    y: i32,
    cols: i32,
    total_rows: i32,
    row: i32,
) -> Overlay {
    let source_y = (img.height as i32) * row / total_rows;
    let source_end = (img.height as i32) * (row + 1) / total_rows;
    Overlay {
        id,
        png: img.png_data.clone(),
        x,
        y,
        cols,
        rows: 1,
        pixel_w: img.width as i32,
        pixel_h: img.height as i32,
        source_w: img.width as i32,
        source_y,
        source_h: source_end - source_y,
        ..Default::default()
    }
}
