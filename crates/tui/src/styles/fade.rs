//! Port of `pkg/tui/styles/fade.go`: blends SGR colors of a rendered line
//! toward the theme background.

use std::fmt::Write as _;

use super::current_theme;
use crate::lipgloss::{color, Color};

const RESET_SHORT: &str = "\x1b[m";

/// The theme colors used to fade viewport rows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FadePalette {
    pub(crate) background: (u8, u8, u8),
    pub(crate) foreground: (u8, u8, u8),
}

/// The active theme's background and default text colors.
pub fn current_fade_palette() -> FadePalette {
    let theme = current_theme();
    FadePalette {
        background: fade_rgb(color(&theme.colors.background)),
        foreground: fade_rgb(color(&theme.colors.text_primary)),
    }
}

fn fade_rgb(c: Color) -> (u8, u8, u8) {
    c.rgb()
}

/// One SGR parameter; `more` means it is followed by a ':' sub-parameter.
#[derive(Debug, Clone, Copy)]
struct Param {
    value: Option<i64>,
    more: bool,
}

impl Param {
    fn get(self, default: i64) -> i64 {
        self.value.unwrap_or(default)
    }
}

fn parse_params(raw: &str) -> Vec<Param> {
    if raw.is_empty() {
        return Vec::new();
    }
    let mut out = Vec::new();
    let mut cur = String::new();
    for ch in raw.chars() {
        match ch {
            ';' | ':' => {
                out.push(Param {
                    value: cur.parse().ok(),
                    more: ch == ':',
                });
                cur.clear();
            }
            _ => cur.push(ch),
        }
    }
    out.push(Param {
        value: cur.parse().ok(),
        more: false,
    });
    out
}

enum Seq<'a> {
    Text(&'a str),
    Control(&'a str),
    /// CSI with its prefix/intermediate-free params when the final byte is 'm'.
    Sgr(&'a str, &'a str),
    Other(&'a str),
}

/// Decodes the next sequence; `None` when an escape sequence is incomplete.
fn decode(s: &str) -> Option<(Seq<'_>, usize)> {
    let b = s.as_bytes();
    if b[0] == 0x1b {
        let kind = *b.get(1)?;
        match kind {
            b'[' => {
                let mut j = 2;
                while j < b.len() && !(0x40..=0x7e).contains(&b[j]) {
                    j += 1;
                }
                if j >= b.len() {
                    return None;
                }
                let seq = &s[..=j];
                let body = &s[2..j];
                let plain = body.bytes().all(|c| c.is_ascii_digit() || c == b';' || c == b':');
                if b[j] == b'm' && plain {
                    return Some((Seq::Sgr(seq, body), j + 1));
                }
                Some((Seq::Other(seq), j + 1))
            }
            b']' | b'P' | b'X' | b'^' | b'_' => {
                let mut j = 2;
                while j < b.len() {
                    if b[j] == 0x07 && kind == b']' {
                        return Some((Seq::Other(&s[..=j]), j + 1));
                    }
                    if b[j] == 0x1b && b.get(j + 1) == Some(&b'\\') {
                        return Some((Seq::Other(&s[..j + 2]), j + 2));
                    }
                    j += 1;
                }
                None
            }
            _ => {
                let mut j = 1;
                while j < b.len() && (0x20..=0x2f).contains(&b[j]) {
                    j += 1;
                }
                if j >= b.len() {
                    return None;
                }
                Some((Seq::Other(&s[..=j]), j + 1))
            }
        }
    } else if b[0] < 0x20 || b[0] == 0x7f {
        Some((Seq::Control(&s[..1]), 1))
    } else {
        let (cluster, w) = crate::ansi::first_grapheme_cluster(s);
        let len = cluster.len().max(1);
        if w == 0 {
            Some((Seq::Control(&s[..len]), len))
        } else {
            Some((Seq::Text(&s[..len]), len))
        }
    }
}

impl FadePalette {
    pub fn new(background: (u8, u8, u8), foreground: (u8, u8, u8)) -> Self {
        Self { background, foreground }
    }

    /// Blends explicit SGR colors and the default foreground toward the
    /// background, leaving the default background and non-color controls alone.
    pub fn fade_line(&self, line: &str, opacity: f64) -> String {
        if line.trim().is_empty() || opacity >= 1.0 {
            return line.to_string();
        }
        let mut out = String::with_capacity(line.len() + 32);
        if !line.contains('\x1b') {
            self.write_color(&mut out, 38, self.foreground, opacity);
            out.push_str(line);
            out.push_str(RESET_SHORT);
            return out;
        }

        let mut rest = line;
        let (mut foreground, mut changed) = (false, false);
        while !rest.is_empty() {
            let Some((seq, n)) = decode(rest) else {
                return line.to_string();
            };
            rest = &rest[n..];
            match seq {
                Seq::Text(text) if !foreground => {
                    self.write_color(&mut out, 38, self.foreground, opacity);
                    foreground = true;
                    changed = true;
                    out.push_str(text);
                }
                Seq::Sgr(seq, body) => {
                    changed = self.fade_sgr(&mut out, seq, body, opacity, &mut foreground) || changed;
                }
                Seq::Text(t) | Seq::Control(t) | Seq::Other(t) => out.push_str(t),
            }
        }
        if changed {
            out.push_str(RESET_SHORT);
        }
        out
    }

    fn write_color(&self, out: &mut String, code: i64, c: (u8, u8, u8), opacity: f64) {
        out.push_str("\x1b[");
        self.write_color_params(out, code, c, opacity);
        out.push('m');
    }

    fn write_color_params(&self, out: &mut String, code: i64, c: (u8, u8, u8), opacity: f64) {
        let blend = |bg: u8, fg: u8| (bg as f64 + opacity.max(0.0) * (fg as f64 - bg as f64)) as i64;
        let bg = self.background;
        let _ = write!(
            out,
            "{code};2;{};{};{}",
            blend(bg.0, c.0),
            blend(bg.1, c.1),
            blend(bg.2, c.2)
        );
    }

    fn fade_sgr(&self, out: &mut String, seq: &str, body: &str, opacity: f64, foreground: &mut bool) -> bool {
        let params = parse_params(body);
        if params.is_empty() {
            *foreground = false;
            out.push_str(seq);
            return false;
        }
        let mut changed = false;
        out.push_str("\x1b[");
        let mut raw = body;
        let mut ps: &[Param] = &params;
        while !ps.is_empty() {
            let code = ps[0].get(0);
            let (prefix, rgb, n) = fade_color(code, ps);
            if n == 0 {
                out.push_str(raw);
                if code == 38 {
                    *foreground = true;
                }
                break;
            }
            let (chunk, rest, more) = take_sgr_params(raw, n);
            if prefix != 0 {
                self.write_color_params(out, prefix, rgb, opacity);
                changed = true;
            } else if code == 39 && n == 1 {
                self.write_color_params(out, 38, self.foreground, opacity);
                changed = true;
            } else {
                out.push_str(chunk);
            }
            if prefix == 38 || code == 38 || (code == 39 && n == 1) {
                *foreground = true;
            } else if code == 0 && n == 1 {
                *foreground = false;
            }
            if more {
                out.push(';');
            }
            ps = &ps[n.min(ps.len())..];
            raw = rest;
        }
        out.push('m');
        changed
    }
}

/// Splits off the first `n` parameters, keeping non-color groups verbatim.
fn take_sgr_params(raw: &str, n: usize) -> (&str, &str, bool) {
    let mut end = 0;
    for _ in 0..n {
        match raw[end..].find([';', ':']) {
            None => return (raw, "", false),
            Some(i) => end += i + 1,
        }
    }
    (&raw[..end - 1], &raw[end..], true)
}

fn fade_color(code: i64, params: &[Param]) -> (i64, (u8, u8, u8), usize) {
    let mut n = 1;
    while n < params.len() && params[n - 1].more {
        n += 1;
    }
    if code == 38 || code == 48 || code == 58 {
        if params.len() > 1 {
            let kind = params[1].get(0);
            if kind == 2 || kind == 5 {
                if let Some((parsed, c)) = read_style_color(params) {
                    if let Some(rgb) = c {
                        return (code, rgb, parsed);
                    }
                }
            }
        }
        if n == 1 {
            return (0, (0, 0, 0), 0);
        }
        return (0, (0, 0, 0), n);
    }
    if n > 1 {
        return (0, (0, 0, 0), n);
    }
    match code {
        30..=37 => (38, FADE_BASIC_COLORS[(code - 30) as usize], 1),
        40..=47 => (48, FADE_BASIC_COLORS[(code - 40) as usize], 1),
        90..=97 => (38, FADE_BASIC_COLORS[(code - 90 + 8) as usize], 1),
        100..=107 => (48, FADE_BASIC_COLORS[(code - 100 + 8) as usize], 1),
        _ => (0, (0, 0, 0), 1),
    }
}

/// `ansi.ReadStyleColor` for RGB (2) and indexed (5) colors, the only kinds
/// `fadeColor` asks for. Returns the parameters consumed and the color.
fn read_style_color(params: &[Param]) -> Option<(usize, Option<(u8, u8, u8)>)> {
    if params.len() < 2 {
        return None;
    }
    let (s, p) = (params[0], params[1]);
    let more = |i: usize| params.get(i).is_some_and(|x| x.more);
    let get = |i: usize| params.get(i).map(|x| x.get(0)).unwrap_or(0);
    match p.get(0) {
        2 => {
            if params.len() < 5 {
                return None;
            }
            let len = params.len();
            let (n, r, g, b) = if s.more && p.more && len > 8 && (2..=7).all(more) {
                (9, get(3), get(4), get(5))
            } else if s.more && p.more && len > 7 && (2..=6).all(more) {
                (8, get(3), get(4), get(5))
            } else if s.more && p.more && len > 6 && (2..=5).all(more) {
                (7, get(3), get(4), get(5))
            } else if s.more && p.more && len > 5 && (2..=4).all(more) && !more(5) {
                (6, get(3), get(4), get(5))
            } else if (s.more && p.more && more(2) && more(3) && !more(4))
                || (!s.more && !p.more && !more(2) && !more(3) && !more(4))
            {
                (5, get(2), get(3), get(4))
            } else {
                return None;
            };
            Some((n, Some((r as u8, g as u8, b as u8))))
        }
        5 => {
            if params.len() < 3 {
                return None;
            }
            let ok = (s.more && p.more && !more(2)) || (!s.more && !p.more && !more(2));
            if !ok {
                return None;
            }
            let idx = get(2) as u8;
            let rgb = if idx < 16 {
                FADE_BASIC_COLORS[idx as usize]
            } else {
                Color::Indexed(idx).rgb()
            };
            Some((3, Some(rgb)))
        }
        _ => None,
    }
}

/// The xterm palette used by the gradient for the first 16 indexed colors.
const FADE_BASIC_COLORS: [(u8, u8, u8); 16] = [
    (0, 0, 0),
    (205, 0, 0),
    (0, 205, 0),
    (205, 205, 0),
    (0, 0, 238),
    (205, 0, 205),
    (0, 205, 205),
    (229, 229, 229),
    (127, 127, 127),
    (255, 0, 0),
    (0, 255, 0),
    (255, 255, 0),
    (92, 92, 255),
    (255, 0, 255),
    (0, 255, 255),
    (255, 255, 255),
];
