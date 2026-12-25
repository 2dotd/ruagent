//! Port of `pkg/leantui/ui/terminal.go`: the raw-mode TTY owner.
//!
//! The terminal switches the process terminal into raw mode, buffers output
//! and exposes the window size. It deliberately never enters the alternate
//! screen so the conversation is written to (and scrolls in) the normal
//! terminal buffer.
//!
//! Deviations (coordinator-approved 2026-12-25: crossterm port, tests
//! behind an injectable IO, no real TTY):
//!
//! - Raw mode is toggled with `crossterm::terminal::{enable,disable}_raw_mode`
//!   (process controlling terminal), not `term.MakeRaw` on the given input
//!   fd; the previous termios state is managed by crossterm, so
//!   [`Terminal::restore`] does not carry a saved state.
//! - The cancelable input reader (`cancelreader.CancelReader`, Go
//!   `Terminal.Reader`) has no crossterm equivalent here: keyboard input
//!   lands as crossterm events with the root-controller port (blocked on
//!   `ruagent-app`). `Terminal::new` therefore does not open the input side.
//! - `lipgloss.EnableLegacyWindowsANSI` is Windows-only (a no-op on the
//!   unix build in Go) and is omitted.
//! - The size probe and the writer are injectable so the ported tests run
//!   without a TTY (Go builds `&Terminal{…}` literals in-package).
//! - `Size` returns `usize` (Go `int`).

use std::fs::File;
use std::io::{BufWriter, Write};

use crossterm::terminal::{disable_raw_mode, enable_raw_mode, size as query_crossterm_size};

use crate::shims::ansi;
use crate::ui::renderer::{
    SEQ_DISABLE_BRACKETED_PASTE, SEQ_ENABLE_BRACKETED_PASTE, SEQ_SHOW_CURSOR,
};

/// Window-size probe: `(width, height)`, `(0, 0)` when unknown (Go's
/// `term.GetSize` error path).
type SizeProbe = Box<dyn Fn() -> (i64, i64) + Send + Sync>;

pub struct Terminal {
    writer: Option<BufWriter<Box<dyn Write + Send>>>,
    size_probe: SizeProbe,
    raw_enabled: bool,
}

impl Terminal {
    /// `NewTerminal`: enables raw mode and primes the output with bracketed
    /// paste + kitty keyboard disambiguation. `in_file` is accepted for the
    /// Go signature but unused — crossterm owns the process terminal (see
    /// module docs).
    pub fn new(_in_file: File, out_file: File) -> anyhow::Result<Self> {
        enable_raw_mode().map_err(|err| anyhow::anyhow!("enabling raw mode: {err}"))?;

        let mut t = Self {
            writer: Some(BufWriter::with_capacity(
                16 * 1024,
                Box::new(out_file) as Box<dyn Write + Send>,
            )),
            size_probe: Box::new(|| match query_crossterm_size() {
                Ok((w, h)) => (w as i64, h as i64),
                Err(_) => (0, 0),
            }),
            raw_enabled: true,
        };

        t.write_string(SEQ_ENABLE_BRACKETED_PASTE);
        t.write_string(&ansi::push_kitty_keyboard(ansi::KITTY_DISAMBIGUATE_ESCAPE_CODES));
        t.flush();

        Ok(t)
    }

    fn query_size(&self) -> (i64, i64) {
        (self.size_probe)()
    }

    /// `Size`: the current output terminal dimensions, falling back to
    /// 80×24.
    pub fn size(&self) -> (usize, usize) {
        // Go: `normalizeTerminalSize(t.querySize())` spreads the tuple.
        let (w, h) = self.query_size();
        let (w, h) = normalize_terminal_size(w, h);
        (w as usize, h as usize)
    }

    /// `SetClipboard`: OSC 52 copy request (best-effort; errors ignored as
    /// in Go).
    pub fn set_clipboard(&mut self, text: &str) {
        self.write_string(&ansi::set_system_clipboard(text));
        self.flush();
    }

    /// `SetWindowTitle`: OSC 0 title, sanitized; a writer-less terminal is
    /// a no-op (Go also guards a nil receiver).
    pub fn set_window_title(&mut self, title: &str) {
        if self.writer.is_none() {
            return;
        }
        self.write_string(&ansi::set_window_title(&sanitize_window_title(title)));
        self.flush();
    }

    fn write_string(&mut self, s: &str) {
        if let Some(writer) = self.writer.as_mut() {
            let _ = writer.write_all(s.as_bytes());
        }
    }

    fn flush(&mut self) {
        if let Some(writer) = self.writer.as_mut() {
            let _ = writer.flush();
        }
    }

    /// `Restore`: tears the terminal back down — disables bracketed paste,
    /// pops the kitty keyboard flags, shows the cursor and leaves raw mode.
    /// (Go also cancels and closes the input reader; that lands with the
    /// controller port — see module docs.)
    pub fn restore(&mut self) {
        self.write_string(SEQ_DISABLE_BRACKETED_PASTE);
        self.write_string(&ansi::pop_kitty_keyboard(1));
        self.write_string(SEQ_SHOW_CURSOR);
        self.flush();

        if self.raw_enabled {
            self.raw_enabled = false;
            let _ = disable_raw_mode();
        }
    }
}

/// `normalizeTerminalSize`: falls back to 80×24 for non-positive dimensions.
/// Signed input preserves the Go contract (including negative probes).
fn normalize_terminal_size(w: i64, h: i64) -> (i64, i64) {
    let w = if w <= 0 { 80 } else { w };
    let h = if h <= 0 { 24 } else { h };
    (w, h)
}

/// `sanitizeWindowTitle`: newlines/tabs become spaces, other control
/// characters are dropped, and the result is trimmed.
fn sanitize_window_title(s: &str) -> String {
    let mut b = String::with_capacity(s.len());
    for r in s.chars() {
        match r {
            '\r' | '\n' | '\t' => b.push(' '),
            r if r.is_control() => {}
            r => b.push(r),
        }
    }
    b.trim().to_string()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{Arc, Mutex};

    /// Test-side writer sink (same shape as the renderer test harness).
    struct SharedWriter(Arc<Mutex<Vec<u8>>>);

    impl Write for SharedWriter {
        fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
            self.0.lock().unwrap().extend_from_slice(buf);
            Ok(buf.len())
        }

        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    fn test_terminal(buf: Arc<Mutex<Vec<u8>>>) -> Terminal {
        Terminal {
            writer: Some(BufWriter::with_capacity(
                1024,
                Box::new(SharedWriter(buf)) as Box<dyn Write + Send>,
            )),
            size_probe: Box::new(|| (0, 0)),
            raw_enabled: false,
        }
    }

    // TestNormalizeTerminalSize (6 subcases as one table loop)
    #[test]
    fn normalize_terminal_size_cases() {
        for (w, h, want_w, want_h) in [
            (120, 40, 120, 40), // valid
            (0, 0, 80, 24),     // zero
            (-1, -1, 80, 24),   // negative
            (0, 40, 80, 40),    // width only
            (120, 0, 120, 24),  // height only
            (1, 1, 1, 1),       // tiny
        ] {
            assert_eq!((want_w, want_h), normalize_terminal_size(w, h));
        }
    }

    // TestTerminalSizeWithoutTTY (Go: out = /dev/null → GetSize fails → 80×24)
    #[test]
    fn terminal_size_without_tty() {
        let terminal = Terminal {
            writer: None,
            size_probe: Box::new(|| (0, 0)),
            raw_enabled: false,
        };
        let (w, h) = terminal.size();
        assert_eq!(80, w);
        assert_eq!(24, h);
    }

    // TestTerminalSetWindowTitle
    #[test]
    fn terminal_set_window_title() {
        let buf = Arc::new(Mutex::new(Vec::new()));
        let mut terminal = test_terminal(buf.clone());

        terminal.set_window_title("docker agent: Fix auth bug");
        assert_eq!(
            ansi::set_window_title("docker agent: Fix auth bug"),
            String::from_utf8_lossy(&buf.lock().unwrap()).into_owned()
        );

        buf.lock().unwrap().clear();
        terminal.set_window_title("docker agent: Line 1\nLine 2\x07\x1b]0;injected");
        assert_eq!(
            ansi::set_window_title("docker agent: Line 1 Line 2]0;injected"),
            String::from_utf8_lossy(&buf.lock().unwrap()).into_owned()
        );

        // Go guards a nil receiver and a nil writer; the Rust equivalent is
        // a writer-less Terminal, which must not panic.
        let mut empty = Terminal {
            writer: None,
            size_probe: Box::new(|| (0, 0)),
            raw_enabled: false,
        };
        empty.set_window_title("ignored");
    }
}