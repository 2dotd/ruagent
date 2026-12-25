//! Port of `sgr.go`: the SGR state replayed across wrapped lines and runs.

use super::scan_ansi_sequence;
use super::AnsiStyle;

const BOLD: usize = 0;
const FAINT: usize = 1;
const ITALIC: usize = 2;
const UNDERLINE: usize = 3;
const BLINK: usize = 4;
const REVERSE: usize = 5;
const HIDDEN: usize = 6;
const STRIKE: usize = 7;
const OVERLINE: usize = 8;
const FONT: usize = 9;
const SPACING: usize = 10;
const FRAME: usize = 11;
const IDEOGRAM: usize = 12;
const SCRIPT: usize = 13;
const FOREGROUND: usize = 14;
const BACKGROUND: usize = 15;
const UNDERLINE_COLOR: usize = 16;
const ATTRIBUTES: usize = 17;

/// One value per attribute, so replaying it at a line break stays bounded
/// however many codes the text holds.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct SgrState {
    attrs: [String; ATTRIBUTES],
}

impl SgrState {
    fn is_empty(&self) -> bool {
        self.attrs.iter().all(String::is_empty)
    }

    /// Folds the SGR sequences in `s` into the state.
    pub(crate) fn apply_codes(&mut self, s: &str) {
        self.write_text(None, s, "");
    }

    /// Writes `s`, folding its SGR sequences into the state. A sequence that
    /// turns attributes off is followed by `restore` and the remaining state.
    pub(crate) fn write_text(&mut self, mut out: Option<&mut String>, s: &str, restore: &str) {
        let mut written = 0;
        let mut i = s.find('\x1b');
        while let Some(start) = i {
            let (end, kind) = scan_ansi_sequence(s, start);
            if kind == b'[' {
                if let Some(params) = sgr_params(&s[start..end]) {
                    if self.apply(params) && !restore.is_empty() {
                        if let Some(o) = out.as_deref_mut() {
                            o.push_str(&s[written..end]);
                            o.push_str(restore);
                            self.write_to(o);
                            written = end;
                        }
                    }
                }
            }
            i = s[end..].find('\x1b').map(|n| end + n);
        }
        if let Some(o) = out {
            o.push_str(&s[written..]);
        }
    }

    /// Folds one sequence's parameters; reports whether any attribute was turned off.
    fn apply(&mut self, params: &str) -> bool {
        let mut cleared = false;
        let ps: Vec<&str> = params.split(';').collect();
        let mut i = 0;
        while i < ps.len() {
            let p = ps[i];
            let (head, sub, colon) = match p.split_once(':') {
                Some((h, s)) => (h, s, true),
                None => (p, "", false),
            };
            let n: i64 = if head.is_empty() {
                0
            } else {
                match head.parse() {
                    Ok(v) => v,
                    Err(_) => {
                        i += 1;
                        continue;
                    }
                }
            };
            let code = n.to_string();
            macro_rules! off {
                ($($a:expr),*) => {{
                    $(self.attrs[$a].clear();)*
                    cleared = true;
                }};
            }
            match n {
                0 => {
                    *self = SgrState::default();
                    cleared = true;
                }
                1 => self.attrs[BOLD] = code,
                2 => self.attrs[FAINT] = code,
                22 => off!(BOLD, FAINT),
                3 | 20 => self.attrs[ITALIC] = code,
                4 if colon => match sub.parse::<i64>() {
                    Err(_) => {}
                    Ok(0) => off!(UNDERLINE),
                    Ok(style) => self.attrs[UNDERLINE] = format!("4:{style}"),
                },
                24 => off!(UNDERLINE),
                4 | 21 => self.attrs[UNDERLINE] = code,
                5 | 6 => self.attrs[BLINK] = code,
                7 => self.attrs[REVERSE] = code,
                8 => self.attrs[HIDDEN] = code,
                9 => self.attrs[STRIKE] = code,
                23 => off!(ITALIC),
                25 => off!(BLINK),
                27 => off!(REVERSE),
                28 => off!(HIDDEN),
                29 => off!(STRIKE),
                53 => self.attrs[OVERLINE] = code,
                55 => off!(OVERLINE),
                11..=19 => self.attrs[FONT] = code,
                10 => off!(FONT),
                26 => self.attrs[SPACING] = code,
                50 => off!(SPACING),
                51 | 52 => self.attrs[FRAME] = code,
                54 => off!(FRAME),
                60..=64 => self.attrs[IDEOGRAM] = code,
                65 => off!(IDEOGRAM),
                73 | 74 => self.attrs[SCRIPT] = code,
                75 => off!(SCRIPT),
                30..=37 | 90..=97 => self.attrs[FOREGROUND] = code,
                40..=47 | 100..=107 => self.attrs[BACKGROUND] = code,
                39 => off!(FOREGROUND),
                49 => off!(BACKGROUND),
                59 => off!(UNDERLINE_COLOR),
                38 | 48 | 58 => {
                    let (sep, fields): (&str, Vec<&str>) = if colon {
                        (":", sub.split(':').collect())
                    } else {
                        // "38;5;n" and "38;2;r;g;b" span several parameters.
                        let take = match ps.get(i + 1).and_then(|m| m.parse::<i64>().ok()).unwrap_or(0) {
                            5 => 2,
                            2 => 4,
                            _ => 0,
                        };
                        if take == 0 || i + take >= ps.len() {
                            return cleared;
                        }
                        let f = ps[i + 1..i + take + 1].to_vec();
                        i += take;
                        (";", f)
                    };
                    if let Some(value) = extended_color(&code, sep, &fields) {
                        self.attrs[FOREGROUND + (n / 10 - 3) as usize] = value;
                    }
                }
                _ => {}
            }
            i += 1;
        }
        cleared
    }

    /// Closes the active styles, writes '\n', and reopens them.
    pub(crate) fn write_line_break(&self, out: &mut String) {
        if self.is_empty() {
            out.push('\n');
            return;
        }
        out.push_str("\x1b[m\n");
        self.write_to(out);
    }

    /// Writes `text` in a renderer style with the active state replayed after
    /// its prefix; styling still open at the end is closed.
    pub(crate) fn render_styled(&mut self, out: &mut String, style: &AnsiStyle, text: &str) {
        if self.is_empty() && !text.contains('\x1b') {
            style.render_to(out, text);
            return;
        }
        out.push_str(&style.prefix);
        self.write_to(out);
        self.write_text(Some(out), text, &style.prefix);
        if !self.is_empty() {
            out.push_str("\x1b[m");
        }
        if !style.prefix.is_empty() {
            out.push_str(&style.suffix);
        }
    }

    /// Writes the active styles as one SGR sequence.
    pub(crate) fn write_to(&self, out: &mut String) {
        if self.is_empty() {
            return;
        }
        out.push_str("\x1b[");
        let mut first = true;
        for attr in self.attrs.iter().filter(|a| !a.is_empty()) {
            if !first {
                out.push(';');
            }
            out.push_str(attr);
            first = false;
        }
        out.push('m');
    }
}

fn extended_color(code: &str, sep: &str, fields: &[&str]) -> Option<String> {
    let mode: i64 = fields.first()?.parse().ok()?;
    let mut components = &fields[1..];
    match (mode, components.len()) {
        (5, 1) | (2, 3) => {}
        (2, 4) if sep == ":" => components = &components[1..],
        _ => return None,
    }
    let mut value = format!("{code}{sep}{mode}");
    if mode == 2 && sep == ":" {
        value.push(':');
    }
    for c in components {
        let v: i64 = c.parse().ok()?;
        if !(0..=255).contains(&v) {
            return None;
        }
        value.push_str(sep);
        value.push_str(&v.to_string());
    }
    Some(value)
}

/// Removes the SGR sequences that end `s`.
pub(crate) fn trim_trailing_sgr(mut s: &str) -> &str {
    while s.ends_with('m') {
        let b = s.as_bytes();
        let mut j = b.len() - 1;
        while j > 0 && b"0123456789;:".contains(&b[j - 1]) {
            j -= 1;
        }
        if !s[..j].ends_with("\x1b[") {
            break;
        }
        s = &s[..j - 2];
    }
    s
}

/// The parameters of an SGR sequence.
pub(crate) fn sgr_params(seq: &str) -> Option<&str> {
    let params = seq.strip_prefix("\x1b[")?.strip_suffix('m')?;
    params
        .bytes()
        .all(|b| b.is_ascii_digit() || b == b';' || b == b':')
        .then_some(params)
}
