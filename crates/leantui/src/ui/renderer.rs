//! Port of `pkg/leantui/ui/renderer.go`: differential whole-screen sync.
//!
//! The renderer draws the whole conversation as a single, growing array of
//! lines and keeps it in sync with the terminal using minimal, differential
//! updates. It writes to the normal screen buffer (never the alternate
//! screen): content that scrolls off the top becomes immutable terminal
//! scrollback, while the bottom of the array (the input box and status
//! footer) is rewritten in place.
//!
//! The model mirrors how Claude Code / pi render: each frame the controller
//! produces the full set of lines; the renderer diffs them against the
//! previous frame and rewrites only the changed rows within the visible
//! viewport, letting the terminal scroll naturally when content is appended
//! past the bottom.

use std::io::Write;

use super::rowalign::{archived_rows, block_at, frame_rows};
use crate::shims::ansi::{cursor_down, cursor_forward, cursor_up, erase_display};

pub(crate) const SEQ_HIDE_CURSOR: &str = "\x1b[?25l";
pub(crate) const SEQ_SHOW_CURSOR: &str = "\x1b[?25h";
pub(crate) const SEQ_SYNC_START: &str = "\x1b[?2026h";
pub(crate) const SEQ_SYNC_END: &str = "\x1b[?2026l";
pub(crate) const SEQ_ERASE_LINE: &str = "\x1b[2K";
pub(crate) const SEQ_CLEAR_SCREEN: &str = "\x1b[2J\x1b[H\x1b[3J";
#[allow(dead_code)] // Kept for parity with Go; the app enables it on startup.
pub(crate) const SEQ_ENABLE_BRACKETED_PASTE: &str = "\x1b[?2004h";
#[allow(dead_code)] // Kept for parity with Go; the app disables it on shutdown.
pub(crate) const SEQ_DISABLE_BRACKETED_PASTE: &str = "\x1b[?2004l";

/// `Renderer`.
pub struct Renderer {
    w: Box<dyn Write>,

    // Stored for parity with the Go struct; the renderer itself never
    // reads it (wrapping happens before Frame is called).
    #[allow(dead_code)]
    width: usize,
    height: usize,

    prev: Vec<String>,
    /// Index in `prev` of the topmost visible row.
    viewport_top: usize,
    /// Buffer row the hardware cursor currently sits on.
    cursor_row: usize,
    initialized: bool,
    needs_redraw: bool,
    live_tool_rows: [usize; 2],
    /// `row_blocks` and `prev_row_blocks` hold the transcript block ID of
    /// each row of the next and previous frames; rows past their end
    /// belong to none.
    row_blocks: Vec<i64>,
    prev_row_blocks: Vec<i64>,
}

impl Renderer {
    /// `NewRenderer`.
    pub fn new(w: Box<dyn Write>, width: usize, height: usize) -> Self {
        Self {
            w,
            width,
            height: height.max(1),
            prev: Vec::new(),
            viewport_top: 0,
            cursor_row: 0,
            initialized: false,
            needs_redraw: false,
            live_tool_rows: [0, 0],
            row_blocks: Vec::new(),
            prev_row_blocks: Vec::new(),
        }
    }

    /// `SetSize`: records a new terminal size and forces a clean repaint on
    /// the next frame, since wrapping and the viewport both change with the
    /// dimensions.
    pub fn set_size(&mut self, width: usize, height: usize) {
        self.width = width;
        self.height = height.max(1);
        self.needs_redraw = true;
    }

    /// `Repaint`: forces the next frame to clear the screen and redraw from
    /// scratch.
    pub fn repaint(&mut self) {
        self.needs_redraw = true;
    }

    /// `SetRowBlocks`: records the transcript block of each row of the next
    /// frame, so rows already in scrollback are only matched within their
    /// own block.
    pub fn set_row_blocks(&mut self, blocks: Vec<i64>) {
        self.row_blocks = blocks;
    }

    /// `ViewportTop`: the index of the topmost visible row in `prev`.
    pub fn viewport_top(&self) -> usize {
        self.viewport_top
    }

    /// `Frame`: reconciles the screen with `new_lines` and places the
    /// hardware cursor at (cursor_line, cursor_col), where cursor_line is an
    /// index into `new_lines`.
    pub fn frame(
        &mut self,
        new_lines: Vec<String>,
        cursor_line: usize,
        cursor_col: usize,
    ) {
        self.frame_live(new_lines, cursor_line, cursor_col, None);
    }

    /// `Frame` with the variadic `liveToolRows` argument: the half-open row
    /// range of the still-streaming tool preview.
    pub fn frame_live(
        &mut self,
        new_lines: Vec<String>,
        cursor_line: usize,
        cursor_col: usize,
        live_tool_rows: Option<[usize; 2]>,
    ) {
        let live_rows = live_tool_rows.unwrap_or([0, 0]);
        self.frame_inner(new_lines, cursor_line, cursor_col, live_rows);
        // Go's defer: these run on every return path.
        self.live_tool_rows = live_rows;
        self.prev_row_blocks = self.row_blocks.clone();
    }

    fn frame_inner(
        &mut self,
        mut new_lines: Vec<String>,
        cursor_line: usize,
        cursor_col: usize,
        live_rows: [usize; 2],
    ) {
        if new_lines.is_empty() {
            new_lines = vec![String::new()];
        }

        if !self.initialized || self.needs_redraw {
            let wipe = self.initialized;
            self.full_redraw(new_lines, cursor_line, cursor_col, wipe);
            self.initialized = true;
            self.needs_redraw = false;
            return;
        }

        let (first_i, last_i) = diff_lines(&self.prev, &new_lines);
        if first_i == -1 {
            // Content is unchanged; only the cursor may need to move.
            let mut b = String::new();
            b.push_str(SEQ_SYNC_START);
            b.push_str(SEQ_HIDE_CURSOR);
            self.cursor_row = self.move_cursor(&mut b, self.cursor_row, cursor_line, cursor_col);
            b.push_str(SEQ_SHOW_CURSOR);
            b.push_str(SEQ_SYNC_END);
            self.write(&b);
            self.prev = new_lines;
            return;
        }
        let (first, last) = (first_i as usize, last_i as usize);

        // Shrinking content cannot pull immutable scrollback back into the
        // viewport.
        let new_viewport_top =
            self.viewport_top.max(new_lines.len().saturating_sub(self.height));
        // Changes to a live block may start above the viewport. Repaint only
        // the visible rows rather than clearing terminal scrollback on every
        // update.
        if first < self.viewport_top || new_lines.len() < self.prev.len() {
            if first < new_viewport_top {
                // Scrollback cannot be edited; replay the changed suffix
                // without erasing history.
                self.redraw_suffix(new_lines, first, cursor_line, cursor_col, live_rows);
                return;
            }
            self.repaint_visible(new_lines, cursor_line, cursor_col);
            return;
        }

        let render_end = last.min(new_lines.len() - 1);

        let mut b = String::new();
        b.push_str(SEQ_SYNC_START);
        b.push_str(SEQ_HIDE_CURSOR);

        let mut cur = self.cursor_row;
        let viewport_bottom = self.viewport_top + self.height - 1;

        // Move to the first changed row. If it sits one row below the
        // visible area (a fresh append onto a full screen), scroll a single
        // line into view.
        // (Go: `first-r.viewportTop <= r.height-1`; height >= 1 here.)
        if first - self.viewport_top < self.height {
            self.move_row(&mut b, cur, first);
            b.push('\r');
        } else {
            self.move_row(&mut b, cur, viewport_bottom);
            b.push_str("\r\n");
        }

        for (i, line) in new_lines
            .iter()
            .enumerate()
            .take(render_end + 1)
            .skip(first)
        {
            if i > first {
                b.push_str("\r\n");
            }
            b.push_str(SEQ_ERASE_LINE);
            b.push_str(line);
        }
        cur = render_end;

        self.viewport_top = new_viewport_top;
        cur = self.move_cursor(&mut b, cur, cursor_line, cursor_col);

        b.push_str(SEQ_SHOW_CURSOR);
        b.push_str(SEQ_SYNC_END);
        self.write(&b);

        self.cursor_row = cur;
        self.prev = new_lines;
    }

    /// `repaintVisible`: reconciles changes that start above the viewport
    /// without erasing the terminal's scrollback. Growth scrolls the screen
    /// before painting the new visible tail; shrinkage simply replaces the
    /// visible rows.
    fn repaint_visible(
        &mut self,
        new_lines: Vec<String>,
        cursor_line: usize,
        cursor_col: usize,
    ) {
        let top = new_lines
            .len()
            .saturating_sub(self.height)
            .max(self.viewport_top);
        let mut b = String::new();
        b.push_str(SEQ_SYNC_START);
        b.push_str(SEQ_HIDE_CURSOR);
        if top > self.viewport_top {
            let delta = top - self.viewport_top;
            self.move_row(&mut b, self.cursor_row, self.viewport_top + self.height - 1);
            for _ in 0..delta {
                b.push_str("\r\n");
            }
        }
        b.push_str("\x1b[H");
        for i in 0..self.height {
            if i > 0 {
                b.push_str("\r\n");
            }
            b.push_str(SEQ_ERASE_LINE);
            if top + i < new_lines.len() {
                b.push_str(&new_lines[top + i]);
            }
        }
        self.viewport_top = top;
        let cur = self.move_cursor(&mut b, top + self.height - 1, cursor_line, cursor_col);
        b.push_str(SEQ_SHOW_CURSOR);
        b.push_str(SEQ_SYNC_END);
        self.write(&b);
        self.cursor_row = cur;
        self.prev = new_lines;
    }

    /// `redrawSuffix`: archives only changed offscreen rows, then restores
    /// the visible tail. Scrollback is immutable; replaying the whole suffix
    /// would duplicate old answers.
    fn redraw_suffix(
        &mut self,
        new_lines: Vec<String>,
        first: usize,
        cursor_line: usize,
        cursor_col: usize,
        live_rows: [usize; 2],
    ) {
        let top = new_lines.len().saturating_sub(self.height);
        // diffLines reports rows past the end of the shorter frame as
        // changed.
        let first = first.min(self.prev.len()).min(new_lines.len());
        let mut old_end = self.prev.len();
        let mut new_end = new_lines.len();
        while old_end > first
            && new_end > first
            && self.prev[old_end - 1] == new_lines[new_end - 1]
            && block_at(&self.prev_row_blocks, old_end - 1)
                == block_at(&self.row_blocks, new_end - 1)
        {
            old_end -= 1;
            new_end -= 1;
        }
        let archived = archived_rows(
            &frame_rows(&self.prev, &self.prev_row_blocks, first, old_end),
            &frame_rows(&new_lines, &self.row_blocks, first, new_end),
        );
        let mut changed: Vec<String> = Vec::new();
        for i in first..new_end.min(top) {
            if i < self.viewport_top
                && i >= live_rows[0]
                && i < live_rows[1]
                && i >= self.live_tool_rows[0]
                && i < self.live_tool_rows[1]
            {
                // Offscreen tool animations must not become new scrollback
                // entries.
                continue;
            }
            // Rows already in scrollback must not replay, even when shifted
            // by an earlier change; rows that were on screen are erased and
            // must.
            let old = archived[i - first];
            if old >= 0 && (first as i64 + old) < self.viewport_top as i64 {
                continue;
            }
            changed.push(new_lines[i].clone());
        }
        let mut b = String::new();
        b.push_str(SEQ_SYNC_START);
        b.push_str(SEQ_HIDE_CURSOR);
        b.push_str("\x1b[2J\x1b[H");
        let mut rows = changed;
        rows.extend_from_slice(&new_lines[top..]);
        for (i, line) in rows.iter().enumerate() {
            if i > 0 {
                b.push_str("\r\n");
            }
            b.push_str(SEQ_ERASE_LINE);
            b.push_str(line);
        }
        self.viewport_top = top;
        self.cursor_row = self.move_cursor(&mut b, new_lines.len() - 1, cursor_line, cursor_col);
        b.push_str(SEQ_SHOW_CURSOR);
        b.push_str(SEQ_SYNC_END);
        self.write(&b);
        self.prev = new_lines;
    }

    /// `fullRedraw`: repaints every line. When `wipe` is set it also clears
    /// the screen and scrollback first (used on resize); otherwise it assumes
    /// a clean line and streams the content out, letting the terminal scroll
    /// as needed.
    fn full_redraw(
        &mut self,
        new_lines: Vec<String>,
        cursor_line: usize,
        cursor_col: usize,
        wipe: bool,
    ) {
        let mut b = String::new();
        b.push_str(SEQ_SYNC_START);
        b.push_str(SEQ_HIDE_CURSOR);
        if wipe {
            b.push_str(SEQ_CLEAR_SCREEN);
        } else {
            b.push('\r');
        }

        for (i, line) in new_lines.iter().enumerate() {
            if i > 0 {
                b.push_str("\r\n");
            }
            b.push_str(SEQ_ERASE_LINE);
            b.push_str(line);
        }

        self.viewport_top = new_lines.len().saturating_sub(self.height);
        let cur = self.move_cursor(&mut b, new_lines.len() - 1, cursor_line, cursor_col);

        b.push_str(SEQ_SHOW_CURSOR);
        b.push_str(SEQ_SYNC_END);
        self.write(&b);

        self.cursor_row = cur;
        self.prev = new_lines;
    }

    /// `EraseBelow`: drops everything from buffer row `line` downward (the
    /// interactive chrome), leaving the cursor on that now-blank row so the
    /// shell prompt returns directly beneath the conversation. Used on exit.
    pub fn erase_below(&mut self, line: usize) {
        let lo = self.viewport_top;
        let hi = self.viewport_top + self.height - 1;
        let line = line.clamp(lo, hi);

        let mut b = String::new();
        b.push_str(SEQ_SYNC_START);
        self.move_row(&mut b, self.cursor_row, line);
        b.push('\r');
        b.push_str(&erase_display(0));
        b.push_str(SEQ_SHOW_CURSOR);
        b.push_str(SEQ_SYNC_END);
        self.write(&b);

        self.cursor_row = line;
    }

    /// `moveRow`: emits a vertical cursor move from buffer row `from` to
    /// `to`. Both rows are assumed to be within the visible viewport.
    fn move_row(&self, b: &mut String, from: usize, to: usize) {
        if to > from {
            b.push_str(&cursor_down(to - from));
        } else if to < from {
            b.push_str(&cursor_up(from - to));
        }
    }

    /// `moveCursor`: positions the hardware cursor at (line, col), clamping
    /// both the current and target rows to the visible viewport, and returns
    /// the row it ended on.
    fn move_cursor(&self, b: &mut String, from: usize, line: usize, col: usize) -> usize {
        let lo = self.viewport_top;
        let hi = self.viewport_top + self.height - 1;
        let from = from.clamp(lo, hi);
        let line = line.clamp(lo, hi);
        self.move_row(b, from, line);
        b.push('\r');
        if col > 0 {
            b.push_str(&cursor_forward(col));
        }
        line
    }

    fn write(&mut self, s: &str) {
        let _ = self.w.write_all(s.as_bytes());
        let _ = self.w.flush();
    }
}

/// `diffLines`: returns the first and last indices at which `prev` and
/// `next` differ, or (-1, -1) when they are identical.
fn diff_lines(prev: &[String], next: &[String]) -> (isize, isize) {
    let mut first = -1isize;
    let mut last = -1isize;
    let n = prev.len().max(next.len());
    for i in 0..n {
        let p = prev.get(i).map(String::as_str).unwrap_or("");
        let x = next.get(i).map(String::as_str).unwrap_or("");
        if p != x {
            if first == -1 {
                first = i as isize;
            }
            last = i as isize;
        }
    }
    (first, last)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::render::render_assistant_lines;
    use ruagent_tui::ansi;
    use std::sync::{Arc, Mutex};

    /// `scrollbackScreen`: ASCII-only screen fixture covers the cursor/erase
    /// sequences used by Renderer.
    struct ScrollbackScreen {
        rows: Vec<String>,
        history: Vec<String>,
        row: usize,
        col: usize,
    }

    impl ScrollbackScreen {
        fn new(height: usize) -> Self {
            Self {
                rows: vec![String::new(); height],
                history: Vec::new(),
                row: 0,
                col: 0,
            }
        }

        fn write(&mut self, output: &str) {
            let mut rest = output;
            while !rest.is_empty() {
                // Go: `^\x1b\[([?0-9;]*)([A-Za-z])` (FindStringSubmatch).
                if let Some((consumed, params, final_byte)) = csi_match(rest) {
                    let n = {
                        let p = params.trim_start_matches('?');
                        let n = if !p.is_empty() && p.bytes().all(|b| b.is_ascii_digit()) {
                            p.parse().unwrap_or(0)
                        } else {
                            0
                        };
                        if n == 0 {
                            1
                        } else {
                            n
                        }
                    };
                    match final_byte {
                        'H' => {
                            self.row = 0;
                            self.col = 0;
                        }
                        'A' => self.row = self.row.saturating_sub(n),
                        'B' => self.row = (self.row + n).min(self.rows.len() - 1),
                        'C' => self.col += n,
                        'K' => self.rows[self.row] = String::new(),
                        'J' => {
                            if params == "2" {
                                for row in &mut self.rows {
                                    *row = String::new();
                                }
                            }
                            if params == "3" {
                                self.history = Vec::new();
                            }
                        }
                        _ => {}
                    }
                    rest = &rest[consumed..];
                    continue;
                }
                // Go slices one byte at a time; the fixtures are ASCII, so
                // one char is the same here.
                let c = rest.chars().next().unwrap();
                match c {
                    '\r' => self.col = 0,
                    '\n' => {
                        if self.row == self.rows.len() - 1 {
                            self.history.push(self.rows[0].clone());
                            for i in 0..self.rows.len() - 1 {
                                self.rows[i] = self.rows[i + 1].clone();
                            }
                            self.rows[self.row] = String::new();
                        } else {
                            self.row += 1;
                        }
                    }
                    _ => {
                        let mut line: Vec<char> = self.rows[self.row].chars().collect();
                        while line.len() <= self.col {
                            line.push(' ');
                        }
                        line[self.col] = c;
                        self.rows[self.row] = line.into_iter().collect();
                        self.col += 1;
                    }
                }
                rest = &rest[c.len_utf8()..];
            }
        }
    }

    /// The Go fixture's CSI regex, scanned by hand (no regex dependency).
    fn csi_match(output: &str) -> Option<(usize, &str, char)> {
        let b = output.as_bytes();
        if b.len() < 2 || b[0] != 0x1b || b[1] != b'[' {
            return None;
        }
        let mut i = 2;
        while i < b.len() && (b[i].is_ascii_digit() || b[i] == b';' || b[i] == b'?') {
            i += 1;
        }
        if i >= b.len() || !b[i].is_ascii_alphabetic() {
            return None;
        }
        Some((i + 1, &output[2..i], b[i] as char))
    }

    /// history + rows joined, the Go tests' repeated
    /// `append(slices.Clone(screen.history), screen.rows...)`.
    fn screen_text(screen: &ScrollbackScreen) -> String {
        let mut all = screen.history.clone();
        all.extend(screen.rows.iter().cloned());
        all.join("\n")
    }

    // SharedBuf / helpers ...

    /// Shared capture buffer mirroring the Go tests' `bytes.Buffer`.
    struct SharedBuf(Arc<Mutex<Vec<u8>>>);

    impl Write for SharedBuf {
        fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
            self.0.lock().unwrap().extend_from_slice(buf);
            Ok(buf.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    fn new_test_renderer(height: usize) -> (Renderer, Arc<Mutex<Vec<u8>>>) {
        let buf = Arc::new(Mutex::new(Vec::new()));
        let w = SharedBuf(buf.clone());
        (Renderer::new(Box::new(w), 80, height), buf)
    }

    fn out(buf: &Arc<Mutex<Vec<u8>>>) -> String {
        String::from_utf8(buf.lock().unwrap().clone()).unwrap()
    }

    fn lines(items: &[&str]) -> Vec<String> {
        items.iter().map(|s| s.to_string()).collect()
    }

    // TestRendererFirstFrame
    #[test]
    fn renderer_first_frame() {
        let (mut r, buf) = new_test_renderer(24);
        r.frame(lines(&["alpha", "beta", "input"]), 2, 0);

        let out = out(&buf);
        assert!(out.contains(SEQ_SYNC_START));
        assert!(out.contains(SEQ_SYNC_END));
        assert!(out.contains("alpha"));
        assert!(out.contains("beta"));
        assert_eq!(lines(&["alpha", "beta", "input"]), r.prev);
    }

    // TestRendererInPlaceUpdate
    #[test]
    fn renderer_in_place_update() {
        let (mut r, buf) = new_test_renderer(24);
        r.frame(lines(&["alpha", "beta", "in"]), 2, 2);
        buf.lock().unwrap().clear();

        // Only the last line changes; the differ should rewrite just that row.
        r.frame(lines(&["alpha", "beta", "input"]), 2, 5);
        let out = out(&buf);
        assert!(out.contains("input"));
        // unchanged rows are not rewritten
        assert!(!out.contains("alpha"));
    }

    // TestRendererAppendScrolls
    #[test]
    fn renderer_append_scroll() {
        let (mut r, buf) = new_test_renderer(3); // tiny viewport forces scrolling
        r.frame(lines(&["l1", "l2", "input"]), 2, 0);
        buf.lock().unwrap().clear();

        r.frame(lines(&["l1", "l2", "l3", "l4", "input"]), 4, 0);
        let out = out(&buf);
        // Appending past the bottom scrolls via CRLF and the viewport tracks
        // the tail.
        assert!(out.contains("\r\n"));
        assert_eq!(2usize, r.viewport_top);
    }

    // TestRendererShrinkClearsTrailing
    #[test]
    fn renderer_shrink_clears_trailing() {
        let (mut r, buf) = new_test_renderer(24);
        r.frame(lines(&["a", "b", "c", "d"]), 3, 0);
        buf.lock().unwrap().clear();

        r.frame(lines(&["a", "b"]), 1, 0);
        let out = out(&buf);
        assert!(out.contains(SEQ_ERASE_LINE));
        assert_eq!(lines(&["a", "b"]), r.prev);
    }

    // TestRendererNoChangeOnlyMovesCursor
    #[test]
    fn renderer_no_change_only_moves_cursor() {
        let (mut r, buf) = new_test_renderer(24);
        r.frame(lines(&["a", "b", "c"]), 0, 0);
        buf.lock().unwrap().clear();

        r.frame(lines(&["a", "b", "c"]), 2, 0);
        let out = out(&buf);
        // nothing redrawn
        assert!(!out.contains(SEQ_ERASE_LINE));
        assert!(out.contains(SEQ_SYNC_START));
    }

    // TestRendererMoveCursorClampsCurrentRow
    #[test]
    fn renderer_move_cursor_clamps_current_row() {
        let (mut r, _buf) = new_test_renderer(3);
        r.viewport_top = 5;

        let mut b = String::new();
        let row = r.move_cursor(&mut b, 100, 5, 0);

        assert_eq!(5, row);
        assert!(b.contains(&cursor_up(2)));
        assert!(!b.contains(&cursor_up(95)));
    }

    // TestRendererChangingOffscreenToolPreservesScrollback
    #[test]
    fn renderer_changing_offscreen_tool_preserves_scrollback() {
        let (mut r, buf) = new_test_renderer(4);
        r.frame(
            lines(&["history", "tool start", "tool body", "input", "footer"]),
            3,
            0,
        );
        buf.lock().unwrap().clear();

        // A partial tool call grows above the visible area.
        r.frame(
            lines(&[
                "history",
                "tool start",
                "tool body updated",
                "more arguments",
                "input",
                "footer",
            ]),
            4,
            0,
        );
        assert!(!out(&buf).contains(SEQ_CLEAR_SCREEN));
        assert!(out(&buf).contains("more arguments"));
        assert_eq!(2, r.viewport_top());
        buf.lock().unwrap().clear();

        // A shorter rendering must clear stale rows without wiping scrollback.
        r.frame(lines(&["history", "short tool", "input", "footer"]), 2, 0);
        assert!(!out(&buf).contains(SEQ_CLEAR_SCREEN));
        assert!(out(&buf).contains("short tool"));
        assert_eq!(0, r.viewport_top());
    }

    // TestRendererResizeForcesFullRedraw
    #[test]
    fn renderer_resize_forces_full_redraw() {
        let (mut r, buf) = new_test_renderer(24);
        r.frame(lines(&["a", "b", "c"]), 0, 0);
        buf.lock().unwrap().clear();

        r.set_size(100, 30);
        r.frame(lines(&["a", "b", "c"]), 0, 0);
        assert!(out(&buf).contains(SEQ_CLEAR_SCREEN));
    }

    // TestDiffLines
    #[test]
    fn diff_lines_cases() {
        let (first, last) = diff_lines(
            &lines(&["a", "b", "c"]),
            &lines(&["a", "x", "c"]),
        );
        assert_eq!(1, first);
        assert_eq!(1, last);

        let (first, last) = diff_lines(&lines(&["a"]), &lines(&["a"]));
        assert_eq!(-1, first);
        assert_eq!(-1, last);

        let (first, last) = diff_lines(&lines(&["a"]), &lines(&["a", "b", "c"]));
        assert_eq!(1, first);
        assert_eq!(2, last);
    }

    // TestRendererEraseBelow
    #[test]
    fn renderer_erase_below() {
        let (mut r, buf) = new_test_renderer(24);
        r.frame(lines(&["msg1", "msg2", "input", "footer"]), 2, 0);
        buf.lock().unwrap().clear();
        r.erase_below(2); // drop the input/footer chrome
        let out = out(&buf);
        assert!(out.contains(SEQ_SHOW_CURSOR));
        assert_eq!(2, r.cursor_row);
    }

    // TestRendererOffscreenInsertionWritesEntireChangedSuffix
    #[test]
    fn renderer_offscreen_insertion_writes_entire_changed_suffix() {
        let (mut r, buf) = new_test_renderer(3);
        r.frame(
            lines(&["old-header", "history", "old-tail", "input", "footer"]),
            3,
            0,
        );
        buf.lock().unwrap().clear();
        let frame_lines = lines(&[
            "new-header",
            "FINAL-ANSWER",
            "new-line-1",
            "new-line-2",
            "new-line-3",
            "new-tail",
            "input",
            "footer",
        ]);
        r.frame(frame_lines.clone(), 6, 0);
        let first_out = out(&buf);
        assert!(first_out.contains("FINAL-ANSWER"));
        assert!(first_out.contains("new-line-1"));
        assert!(first_out.contains("new-tail"));
        // immutable terminal history must not be erased
        assert!(!first_out.contains("\x1b[3J"));
        assert_eq!(5, r.viewport_top());
        buf.lock().unwrap().clear();
        r.frame(frame_lines, 6, 0);
        // identical frames must not duplicate content
        assert!(!out(&buf).contains("FINAL-ANSWER"));
    }

    // TestRendererLongAppendWritesAllNewRowsWithoutRedraw
    #[test]
    fn renderer_long_append_writes_all_new_rows_without_redraw() {
        let (mut r, buf) = new_test_renderer(3);
        r.frame(lines(&["history", "old-tail", "input", "footer"]), 2, 0);
        buf.lock().unwrap().clear();
        r.frame(
            lines(&[
                "history",
                "old-tail",
                "FINAL-ANSWER",
                "line2",
                "line3",
                "line4",
                "input",
                "footer",
            ]),
            6,
            0,
        );
        let out = out(&buf);
        assert!(out.contains("FINAL-ANSWER"));
        assert!(out.contains("line2"));
        assert!(!out.contains("\x1b[2J"));
        assert!(!out.contains("\x1b[3J"));
    }

    // TestRendererOffscreenCanonicalCorrectionWithoutGrowthIsWritten
    #[test]
    fn renderer_offscreen_canonical_correction_without_growth_is_written() {
        let (mut r, buf) = new_test_renderer(3);
        r.frame(
            lines(&["ANSWER", "tool1", "tool2", "tool3", "input", "footer"]),
            4,
            0,
        );
        buf.lock().unwrap().clear();
        r.frame(
            lines(&["FINAL-ANSWER", "tool1", "tool2", "tool3", "input", "footer"]),
            4,
            0,
        );
        assert!(out(&buf).contains("FINAL-ANSWER"));
        assert!(!out(&buf).contains("\x1b[3J"));
        buf.lock().unwrap().clear();
        r.frame(
            lines(&["SHORT-FINAL-ANSWER", "tool1", "tool2", "input", "footer"]),
            3,
            0,
        );
        assert!(out(&buf).contains("SHORT-FINAL-ANSWER"));
        assert!(!out(&buf).contains("\x1b[3J"));
    }

    // TestRendererStreamingWrappedParagraphDoesNotDuplicateLines
    #[test]
    fn renderer_streaming_wrapped_paragraph_does_not_duplicate_lines() {
        let (mut r, buf) = new_test_renderer(5);
        let mut screen = ScrollbackScreen::new(5);
        let text = "For the personal-agent model you have built, B should not automatically invoke either agent inside A's active thread. Give B a private explanation and a way to start their own conversation.";
        let mut content = String::new();
        for (i, word) in text.split_whitespace().enumerate() {
            if i > 0 {
                content.push(' ');
            }
            content.push_str(word);
            let mut lines = render_assistant_lines(&content, 80);
            lines.push(String::new());
            lines.push("input".to_string());
            lines.push(String::new());
            lines.push("footer".to_string());
            let cursor = lines.len() - 3;
            r.frame(lines, cursor, 0);
            screen.write(&out(&buf));
            buf.lock().unwrap().clear();
        }
        let expected: Vec<String> = render_assistant_lines(text, 80)
            .iter()
            .map(|line| ansi::strip(line))
            .collect();
        let mut actual = screen.history.clone();
        actual.extend(screen.rows.iter().cloned());
        let mut want = expected;
        want.push(String::new());
        want.push("input".to_string());
        want.push(String::new());
        want.push("footer".to_string());
        assert_eq!(want, actual);
    }

    // TestRendererShrinkThenGrowDoesNotArchiveVisibleRowsTwice
    #[test]
    fn renderer_shrink_then_grow_does_not_archive_visible_rows_twice() {
        let (mut r, buf) = new_test_renderer(3);
        let mut screen = ScrollbackScreen::new(3);
        let frames: Vec<Vec<&str>> = vec![
            vec!["history", "answer", "temporary", "input", "footer"],
            vec!["history", "answer", "input", "footer"],
            vec!["history", "answer", "next", "input", "footer"],
            vec!["history", "answer", "next", "last", "input", "footer"],
        ];
        for frame in frames {
            let lines = lines(&frame);
            let cursor = lines.len() - 2;
            r.frame(lines, cursor, 0);
            screen.write(&out(&buf));
            buf.lock().unwrap().clear();
            assert_eq!(
                ["history".to_string(), "answer".to_string()],
                screen.history[..2]
            );
        }
        assert_eq!(
            ["history".to_string(), "answer".to_string(), "next".to_string()],
            screen.history[..]
        );
        assert_eq!(
            ["last".to_string(), "input".to_string(), "footer".to_string()],
            screen.rows[..]
        );
    }

    // TestRendererStreamingMarkdownDoesNotDuplicateLines
    #[test]
    fn renderer_streaming_markdown_does_not_duplicate_lines() {
        const TEXT: &str = r#"The garden project has several tasks planned for the weekend:

- Prepare the vegetable beds.
- Label the seed trays.
- Inspect the watering system.
- Move the young plants into larger containers.
- Replace the damaged fence panels near the compost heap.
- Set aside spare pots for the next planting season.

The schedule **depends on the weather forecast**.

The main question is **which tasks can happen indoors**:

- Seed trays can stay on the workshop shelves until the seedlings are ready to move outside.
- Larger containers should remain near the greenhouse where they are protected from cold winds.

Keep the paths clear while moving supplies. Any tools left outside should be cleaned and returned to the shed before the evening rain arrives.

### 3. Supplies

Check the cupboard for **everything needed next week**:

- Extra gardening gloves.
- Replacement plant labels."#;
        let text_chars: Vec<char> = TEXT.chars().collect();
        for height in [5usize, 12, 24] {
            for chunk_size in [1usize, 7, 40] {
                let (mut r, buf) = new_test_renderer(height);
                let mut screen = ScrollbackScreen::new(height);
                let mut end = chunk_size;
                while end < text_chars.len() + chunk_size {
                    let slice: String = text_chars[..end.min(text_chars.len())]
                        .iter()
                        .collect();
                    let mut lines = render_assistant_lines(&slice, 80);
                    lines.push(String::new());
                    lines.push("input".to_string());
                    lines.push(String::new());
                    lines.push("footer".to_string());
                    let cursor = lines.len() - 3;
                    r.frame(lines, cursor, 0);
                    screen.write(&out(&buf));
                    buf.lock().unwrap().clear();
                    end += chunk_size;
                }
                let expected: Vec<String> = render_assistant_lines(TEXT, 80)
                    .iter()
                    .map(|line| ansi::strip(line))
                    .collect();
                let mut actual = screen.history.clone();
                actual.extend(screen.rows.iter().cloned());
                // Transient markdown spacing may already be in immutable scrollback.
                let mut want = expected;
                want.push(String::new());
                want.push("input".to_string());
                want.push(String::new());
                want.push("footer".to_string());
                want.retain(|line| !line.trim().is_empty());
                actual.retain(|line| !line.trim().is_empty());
                assert_eq!(want, actual, "height={height}/chunk={chunk_size}");
            }
        }
    }

    // TestRendererRepeatedOffscreenChangesDoNotReplayUnchangedAnswers
    #[test]
    fn renderer_repeated_offscreen_changes_do_not_replay_unchanged_answers() {
        let (mut r, buf) = new_test_renderer(3);
        let mut screen = ScrollbackScreen::new(3);
        let mut lines: Vec<String> = lines(&[
            "header",
            "tool-start",
            "tool-timer-0",
            "tool-end",
            "UNCHANGED-ANSWER",
            "input",
            "footer",
        ]);
        r.frame(lines.clone(), 5, 0);
        screen.write(&out(&buf));
        buf.lock().unwrap().clear();
        for i in 0..10 {
            let mut updated = lines.clone();
            updated[2] = format!("tool-timer-{}", i + 1);
            r.frame(updated.clone(), 5, 0);
            screen.write(&out(&buf));
            buf.lock().unwrap().clear();
            lines = updated;
        }
        assert_eq!(
            1,
            screen_text(&screen).matches("UNCHANGED-ANSWER").count(),
            "the unchanged answer must appear exactly once"
        );
        assert!(!screen.history.contains(&"input".to_string()));
        assert!(!screen.history.contains(&"footer".to_string()));
        assert_eq!(
            [
                "UNCHANGED-ANSWER".to_string(),
                "input".to_string(),
                "footer".to_string()
            ],
            screen.rows[..]
        );
        // one changed timer row per update, not the full transcript suffix
        assert_eq!(14, screen.history.len());
    }

    // TestRendererPreservesAnswerPushedOffscreenDuringCorrection
    #[test]
    fn renderer_preserves_answer_pushed_offscreen_during_correction() {
        let (mut r, buf) = new_test_renderer(3);
        let mut screen = ScrollbackScreen::new(3);
        r.frame(
            lines(&["history", "timer-old", "ANSWER", "input", "footer"]),
            3,
            0,
        );
        screen.write(&out(&buf));
        buf.lock().unwrap().clear();
        r.frame(
            lines(&[
                "history",
                "timer-new",
                "ANSWER",
                "input",
                "input-line2",
                "footer",
            ]),
            4,
            0,
        );
        screen.write(&out(&buf));
        assert_eq!(
            1,
            screen_text(&screen).matches("ANSWER").count(),
            "the pushed-offscreen answer must not duplicate"
        );
        assert_eq!(
            ["input".to_string(), "input-line2".to_string(), "footer".to_string()],
            screen.rows[..]
        );
    }

    // TestRendererOffscreenLiveToolUpdatesDoNotPolluteScrollback
    #[test]
    fn renderer_offscreen_live_tool_updates_do_not_pollute_scrollback() {
        let (mut r, buf) = new_test_renderer(3);
        let mut screen = ScrollbackScreen::new(3);
        let mut lines: Vec<String> = lines(&[
            "history",
            "tool-timer-0",
            "command",
            "body",
            "input",
            "footer",
        ]);
        let live_rows = [1usize, 4];
        r.frame_live(lines.clone(), 4, 0, Some(live_rows));
        screen.write(&out(&buf));
        buf.lock().unwrap().clear();
        let history = screen.history.clone();
        for i in 0..30 {
            let mut updated = lines.clone();
            updated[1] = format!("tool-timer-{}", i + 1);
            r.frame_live(updated.clone(), 4, 0, Some(live_rows));
            screen.write(&out(&buf));
            buf.lock().unwrap().clear();
            lines = updated;
        }
        assert_eq!(history, screen.history);
        assert_eq!(
            ["body".to_string(), "input".to_string(), "footer".to_string()],
            screen.rows[..]
        );

        let mut completed = lines.clone();
        completed[1] = "tool-completed".to_string();
        r.frame_live(completed.clone(), 4, 0, Some([0, 0]));
        screen.write(&out(&buf));
        buf.lock().unwrap().clear();
        // final results must still be archived
        assert!(screen.history.contains(&"tool-completed".to_string()));
        let history = screen.history.clone();
        r.frame_live(completed, 4, 0, Some([0, 0]));
        screen.write(&out(&buf));
        assert_eq!(history, screen.history);
    }

    // TestRendererLiveToolGrowthPreservesNewlyOffscreenRows
    #[test]
    fn renderer_live_tool_growth_preserves_newly_offscreen_rows() {
        let (mut r, buf) = new_test_renderer(3);
        let mut screen = ScrollbackScreen::new(3);
        r.frame_live(
            lines(&["history", "timer-old", "command", "input", "footer"]),
            3,
            0,
            Some([1, 3]),
        );
        screen.write(&out(&buf));
        buf.lock().unwrap().clear();
        r.frame_live(
            lines(&["history", "timer-new", "command", "body", "input", "footer"]),
            4,
            0,
            Some([1, 4]),
        );
        screen.write(&out(&buf));
        assert_eq!(
            [
                "history".to_string(),
                "timer-old".to_string(),
                "command".to_string()
            ],
            screen.history[..]
        );
        assert_eq!(
            ["body".to_string(), "input".to_string(), "footer".to_string()],
            screen.rows[..]
        );
    }
}
