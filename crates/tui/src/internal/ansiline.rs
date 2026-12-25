//! Port of `pkg/tui/internal/ansiline`: ANSI-aware line surgery.

use crate::ansi::{first_grapheme_cluster, string_width, strip, truncate, truncate_left};

/// Strips ANSI and trailing spaces/tabs from every line of a frame.
pub fn plain_frame(content: &str) -> String {
    strip(content)
        .split('\n')
        .map(|l| l.trim_end_matches([' ', '\t']))
        .collect::<Vec<_>>()
        .join("\n")
}

/// Overlays `overlay` at cell `x`, padding short lines and replacing the
/// cells it covers; wide graphemes cut by the overlay become spaces.
pub fn splice(line: &str, overlay: &str, x: usize) -> String {
    let mut left = truncate(line, x, "");
    let lw = string_width(&left);
    if x > lw {
        left.push_str(&" ".repeat(x - lw));
    }
    let cut = x + string_width(overlay);
    let line_width = string_width(line);
    let mut right = String::new();
    if cut < line_width {
        right = truncate_left(line, cut, "");
        let extra = string_width(&right) as i64 - (line_width - cut) as i64;
        if extra > 0 {
            right = truncate_left(&right, extra as usize + 1, "");
            right = " ".repeat(line_width - cut - string_width(&right)) + &right;
        }
    }
    left + overlay + &right
}

/// Decodes the control or escape sequence at `s[0]`; returns its length
/// and whether it is complete (Go `DecodeSequence` reaching NormalState).
fn decode_control(s: &[u8]) -> (usize, bool) {
    if s[0] != 0x1b {
        return (1, true);
    }
    let Some(&kind) = s.get(1) else {
        return (1, false);
    };
    match kind {
        b'[' => {
            let mut j = 2;
            while j < s.len() {
                if (0x40..=0x7e).contains(&s[j]) {
                    return (j + 1, true);
                }
                j += 1;
            }
            (s.len(), false)
        }
        b']' | b'P' | b'X' | b'^' | b'_' => {
            let mut j = 2;
            while j < s.len() {
                if s[j] == 0x07 {
                    return (j + 1, true);
                }
                if s[j] == 0x1b && s.get(j + 1) == Some(&b'\\') {
                    return (j + 2, true);
                }
                j += 1;
            }
            (s.len(), false)
        }
        _ => {
            let mut j = 1;
            while j < s.len() && (0x20..=0x2f).contains(&s[j]) {
                j += 1;
            }
            if j < s.len() {
                (j + 1, true)
            } else {
                (s.len(), false)
            }
        }
    }
}

/// SGR and OSC 8 sequences can be replayed after the overlay.
fn replayable(seq: &str) -> bool {
    if let Some(rest) = seq.strip_prefix("\x1b[") {
        if let Some(params) = rest.strip_suffix('m') {
            return params.bytes().all(|c| (b'0'..=b';').contains(&c));
        }
        return false;
    }
    if let Some(rest) = seq.strip_prefix("\x1b]") {
        return rest.starts_with("8;");
    }
    false
}

/// Paints `overlay` at cell `x` on rows `start..end` of `frame`, keeping
/// styling and hyperlinks active on both sides of the painted cell.
pub fn paint_column(frame: &str, overlay: &str, x: usize, start: usize, end: usize) -> String {
    if start >= end {
        return frame.to_string();
    }
    let mut out = String::with_capacity(frame.len() + (end - start) * (overlay.len() + 256));
    let mut prefix = String::new();
    let mut rest = frame;
    for y in 0..end {
        let (line, tail, more) = match rest.split_once('\n') {
            Some((l, t)) => (l, t, true),
            None => (rest, "", false),
        };
        if y >= start {
            prefix.clear();
            paint_cell(&mut out, line, overlay, x, &mut prefix);
        } else {
            out.push_str(line);
        }
        if !more {
            return out;
        }
        out.push('\n');
        rest = tail;
    }
    out.push_str(rest);
    out
}

fn paint_cell(out: &mut String, line: &str, overlay: &str, x: usize, prefix: &mut String) {
    let b = line.as_bytes();
    let (mut col, mut left_width) = (0usize, 0usize);
    let mut left_done = false;
    let mut right_pad = 0;
    let mut right: Option<usize> = None;
    let mut right_controls = String::new();
    let mut i = 0;
    while i < b.len() {
        let c = b[i];
        let (mut size, mut width) = (1usize, 1usize);
        if c < b' ' || (0x7f..0xc0).contains(&c) {
            let (n, complete) = decode_control(&b[i..]);
            let n = n.max(1);
            let seq = &line[i..i + n];
            if complete && replayable(seq) {
                if left_done {
                    out.push_str(seq);
                }
                if right.is_none() {
                    prefix.push_str(seq);
                }
            } else if left_done && right.is_none() {
                right_controls.push_str(seq);
            }
            i += n;
            continue;
        }
        if c >= 0xc0 || b.get(i + 1).is_some_and(|&n| n >= 0xc2) {
            let (cluster, cells) = first_grapheme_cluster(&line[i..]);
            size = cluster.len().max(1);
            width = cells;
        }
        if !left_done {
            if col + width <= x {
                left_width = col + width;
            } else {
                out.push_str(&line[..i]);
                left_done = true;
            }
        }
        if right.is_none() {
            if col > x && width > 0 {
                right = Some(i);
            } else if col <= x && col + width > x + 1 {
                right_pad = col + width - x - 1;
            }
        }
        col += width;
        i += size;
    }
    if !left_done {
        out.push_str(line);
    }
    out.push_str(&" ".repeat(x.saturating_sub(left_width)));
    out.push_str(overlay);
    out.push_str(&" ".repeat(right_pad));
    out.push_str(&right_controls);
    if let Some(r) = right {
        out.push_str(prefix);
        out.push_str(&line[r..]);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn plain_frame_strips() {
        assert_eq!(plain_frame("\x1b[1;31mhi\x1b[0m \t\n  hello world \n"), "hi\n  hello world\n");
    }

    #[test]
    fn splice_line() {
        assert_eq!(splice("hello world", "XY", 6), "hello XYrld");
        assert_eq!(splice("hi", "XY", 5), "hi   XY");
        assert_eq!(splice("", "XY", 3), "   XY");
        assert_eq!(splice("hello", "XY", 0), "XYllo");
        let got = splice("\x1b[31mhello world\x1b[0m", "XY", 6);
        assert_eq!(strip(&got), "hello XYrld");
        assert_eq!(string_width(&got), 11);
        assert!(got.contains("\x1b[31m"));
        let overlay = "\x1b[7mX\x1b[0m";
        let got = splice("hello world", overlay, 6);
        assert_eq!(strip(&got), "hello Xorld");
        assert_eq!(string_width(&got), 11);
        assert!(got.contains(overlay));
        let got = splice("ab界cd", "X", 1);
        assert_eq!(strip(&got), "aX界cd");
        assert_eq!(string_width(&got), 6);
        let got = splice("ab界cd", "X", 2);
        assert_eq!(string_width(&got), 6);
        assert_eq!(strip(&got), "abX cd");
    }

    #[test]
    fn paint_column_cases() {
        let glyph = "\x1b[38;2;10;20;30m│\x1b[m";
        let link = "\x1b]8;id=target;https://example.test\x1b\\";
        let close = "\x1b]8;;\x1b\\";
        let red = "\x1b[31m";
        let reset = "\x1b[0m";
        let image = "\x1b_cagent-image;1;10;3;0\x1b\\";
        let title = "\x1b]2;terminal title\x07";
        let dev = "👩\u{200d}💻";
        let cases: Vec<(&str, String, String, usize)> = vec![
            (
                "inside styled hyperlink",
                format!("{red}{link}abcd{close}{reset}"),
                format!("{red}{link}a{close}{reset}{glyph}{red}{link}cd{close}{reset}"),
                1,
            ),
            (
                "styled wide grapheme starts on guide",
                format!("a{red}{dev}b{reset}"),
                format!("a{red}{reset}{glyph} {red}b{reset}"),
                1,
            ),
            (
                "styled wide grapheme ends on guide",
                format!("a{red}{dev}b{reset}"),
                format!("a{red}{reset} {glyph}{red}b{reset}"),
                2,
            ),
            ("wide grapheme immediately before guide", "a界bc".into(), format!("a界{glyph}c"), 3),
            ("wide grapheme immediately after guide", "ab界c".into(), format!("a{glyph}界c"), 1),
            (
                "position-sensitive controls on both sides",
                format!("{image}ab{title}cd{image}"),
                format!("{image}a{glyph}{title}cd{image}"),
                1,
            ),
            (
                "image and style before guide",
                format!("{red}a{image}bc{reset}"),
                format!("{red}a{image}{reset}{glyph}{red}c{reset}"),
                1,
            ),
            ("image just beyond final cell", format!("ab{image}"), format!("a{glyph}{image}"), 1),
            (
                "image after a partially covered wide grapheme",
                format!("a界{image}b"),
                format!("a{glyph} {image}b"),
                1,
            ),
            ("only wide grapheme", "界".into(), format!("{glyph} "), 0),
            ("first cell", format!("{red}abc{reset}"), format!("{red}{reset}{glyph}{red}bc{reset}"), 0),
            ("last cell", format!("{red}abc{reset}"), format!("{red}ab{reset}{glyph}"), 2),
            ("short row", format!("{red}a{reset}"), format!("{red}a{reset}  {glyph}"), 3),
            ("empty row", String::new(), format!("  {glyph}"), 2),
            ("ASCII-led keycap", "x1\u{20e3}y".into(), format!("x{glyph} y"), 1),
            ("combining mark outside guide", "ae\u{301}b".into(), format!("{glyph}e\u{301}b"), 0),
        ];
        for (name, row, want, x) in cases {
            assert_eq!(paint_column(&row, glyph, x, 0, 1), want, "{name}");
        }
        let frame = "top\nleft\n\nright\n";
        assert_eq!(paint_column(frame, glyph, 1, 1, 3), format!("top\nl{glyph}ft\n {glyph}\nright\n"));
        assert_eq!(
            paint_column(frame, glyph, 1, 4, 7),
            format!("{}\n {glyph}", &frame[..frame.len() - 1])
        );
        let long_link = format!("\x1b]8;;https://example.test/{}\x07", "x".repeat(400));
        let row = format!("abc{red}界漢{reset}{long_link}{dev} xyz{close} finish");
        for x in 0..string_width(&row) + 2 {
            assert_eq!(paint_column(&row, glyph, x, 0, 1), splice(&row, glyph, x), "column {x}");
        }
    }
}
