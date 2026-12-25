//! Port of `pkg/leantui/ui/keys.go`: the keyboard input parser.
//!
//! Reassembles bracketed paste and input split across reads, decodes CSI /
//! SS3 / alt-escape sequences and recognises the OSC 7501 program-status
//! reply. Stdlib-only in Go; identical here.

/// A decoded keyboard event type (`keys.go` `KeyType`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KeyType {
    None,
    ProgramStatus,
    Rune,
    Paste,
    Enter,
    /// insert a literal newline (multi-line input)
    ShiftEnter,
    /// submit an end-of-turn follow-up
    AltEnter,
    /// edit the newest pending steer or follow-up
    AltUp,
    Tab,
    ShiftTab,
    Backspace,
    Delete,
    Up,
    Down,
    Left,
    Right,
    WordLeft,
    WordRight,
    Home,
    End,
    Esc,
    CtrlC,
    CtrlD,
    /// delete to start of line
    CtrlU,
    /// delete to end of line
    CtrlK,
    /// delete word backwards
    CtrlW,
    /// redraw
    CtrlL,
    /// toggle compact/complete tool previews
    CtrlO,
}

/// A single decoded keyboard event (`keys.go` `Key`). For [`KeyType::Rune`]
/// and [`KeyType::Paste`] the decoded characters are carried in `runes`;
/// every other key type carries no payload.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Key {
    pub typ: KeyType,
    pub runes: Vec<char>,
}

impl Key {
    fn new(typ: KeyType) -> Self {
        Self {
            typ,
            runes: Vec::new(),
        }
    }
}

const PASTE_START: &[u8] = b"\x1b[200~";
const PASTE_END: &[u8] = b"\x1b[201~";

/// `InputParser` reassembles bracketed paste and input split across reads.
#[derive(Default)]
pub struct InputParser {
    in_paste: bool,
    osc_expired: bool,
    paste: Vec<u8>,
    pending: Vec<u8>,
}

impl InputParser {
    pub fn new() -> Self {
        Self::default()
    }

    /// `InputParser.Feed`: decodes as much input as is complete and keeps
    /// the rest for the next read.
    pub fn feed(&mut self, input: &[u8]) -> Vec<Key> {
        self.pending.extend_from_slice(input);
        let mut out = Vec::new();
        let mut buf = std::mem::take(&mut self.pending);
        let mut i = 0usize;
        while i < buf.len() {
            if self.in_paste {
                match find_subslice(&buf[i..], PASTE_END) {
                    Some(idx) => {
                        self.paste.extend_from_slice(&buf[i..i + idx]);
                        out.push(Key {
                            typ: KeyType::Paste,
                            runes: String::from_utf8_lossy(&self.paste).chars().collect(),
                        });
                        self.paste.clear();
                        self.in_paste = false;
                        i += idx + PASTE_END.len();
                        continue;
                    }
                    None => {
                        // Keep any suffix that could start the paste end.
                        let mut keep = 0usize;
                        for n in 1..=PASTE_END.len().min(buf.len() - i) {
                            if buf[buf.len() - n..] == PASTE_END[..n] {
                                keep = n;
                            }
                        }
                        self.paste.extend_from_slice(&buf[i..buf.len() - keep]);
                        i = buf.len() - keep;
                        break;
                    }
                }
            }
            if buf[i..].starts_with(PASTE_START) {
                self.in_paste = true;
                i += PASTE_START.len();
                continue;
            }
            let rem = buf.len() - i;
            if rem > 1 && PASTE_START.starts_with(&buf[i..]) {
                // Partial paste start at the end of the buffer: wait.
                break;
            }
            let mut size = 1usize;
            if buf[i] == 0x1b && rem == 1 {
                // Lone ESC: wait for more bytes.
                break;
            }
            if buf[i] == 0x1b && rem > 1 {
                if buf[i + 1] == b']' {
                    // OSC sequence: scan for the terminator.
                    // Some(0) marks an expired body that re-syncs at ESC.
                    let mut end: Option<Option<usize>> = None;
                    let mut j = i + 2;
                    while j < buf.len() {
                        if buf[j] == 0x07 {
                            end = Some(Some(j + 1));
                            break;
                        }
                        if buf[j] == 0x1b && j + 1 < buf.len() {
                            if buf[j + 1] == b'\\' {
                                end = Some(Some(j + 2));
                                break;
                            }
                            // ESC without ST: the body expired; re-sync at ESC.
                            i = j;
                            self.osc_expired = false;
                            end = Some(None);
                            break;
                        }
                        if buf[j] < 0x20 && buf[j] != 0x1b {
                            // Control byte inside the body: expired; re-sync at it.
                            i = j;
                            self.osc_expired = false;
                            end = Some(None);
                            break;
                        }
                        j += 1;
                    }
                    match end {
                        // Expired: restart the outer loop at the new position.
                        Some(None) => continue,
                        Some(Some(end)) => {
                            let mut body =
                                String::from_utf8_lossy(&buf[i..end]).into_owned();
                            if let Some(stripped) = body.strip_suffix("\x1b\\") {
                                body = stripped.to_string();
                            }
                            if let Some(stripped) = body.strip_suffix('\x07') {
                                body = stripped.to_string();
                            }
                            if !self.osc_expired && body.starts_with("\x1b]7501;?") {
                                out.push(Key::new(KeyType::ProgramStatus));
                            }
                            i = end;
                            self.osc_expired = false;
                            continue;
                        }
                        // Incomplete OSC: keep the remainder pending.
                        None => {
                            if buf.len() - i > 4096 {
                                buf.clear();
                                i = 0;
                            }
                            self.pending = buf[i..].to_vec();
                            return out;
                        }
                    }
                } else if buf[i + 1] == b'[' {
                    // CSI: parameter bytes 0x20-0x3f, then a final byte.
                    let mut csi = 2usize;
                    while csi < rem && buf[i + csi] >= 0x20 && buf[i + csi] <= 0x3f {
                        csi += 1;
                    }
                    if csi < rem && buf[i + csi] < 0x20 {
                        // Control byte inside the CSI: re-sync from there.
                        i += csi;
                        continue;
                    }
                    if csi == rem {
                        // Incomplete CSI: keep the remainder pending.
                        self.pending = buf[i..].to_vec();
                        return out;
                    }
                    size = csi + 1;
                } else if buf[i + 1] == b'O' && rem < 3 {
                    // Incomplete SS3: wait for the final byte.
                    self.pending = buf[i..].to_vec();
                    return out;
                } else {
                    size = parse_escape(&buf[i..]).0;
                }
            } else if buf[i] >= 0x80 {
                // UTF-8: wait for a complete encoding of the first rune.
                if !full_rune(&buf[i..]) {
                    break;
                }
                size = decode_rune_size(&buf[i..]);
            }
            out.extend(parse_chunk(&buf[i..i + size]));
            i += size;
        }
        self.pending = buf[i..].to_vec();
        out
    }

    /// `InputParser.Waiting`: reports an incomplete escape sequence, not an
    /// unfinished paste.
    pub fn waiting(&self) -> bool {
        if self.in_paste || self.pending.is_empty() {
            return false;
        }
        if self.osc_expired {
            return *self.pending.last().unwrap() == 0x1b;
        }
        self.pending[0] == 0x1b
    }

    /// `InputParser.Expire`: recovers from incomplete terminal sequences
    /// without swallowing input.
    pub fn expire(&mut self) -> Vec<Key> {
        if !self.waiting() {
            return Vec::new();
        }
        if self.osc_expired && *self.pending.last().unwrap() == 0x1b {
            self.pending.clear();
            self.osc_expired = false;
            return vec![Key::new(KeyType::Esc)];
        }
        if self.pending.starts_with(b"\x1b]") {
            self.osc_expired = true;
            return Vec::new();
        }
        let lone_escape = self.pending.len() == 1;
        self.pending.clear();
        if lone_escape {
            return vec![Key::new(KeyType::Esc)];
        }
        Vec::new()
    }
}

/// `bytes.Index`: the first occurrence of `needle` in `hay`.
fn find_subslice(hay: &[u8], needle: &[u8]) -> Option<usize> {
    if needle.len() > hay.len() {
        return None;
    }
    hay.windows(needle.len()).position(|w| w == needle)
}

/// `utf8.FullRune`: whether `p` holds a complete encoding of one rune,
/// without judging validity. A structurally valid but truncated prefix
/// reports false so the parser waits for more bytes.
fn full_rune(p: &[u8]) -> bool {
    let Some(&first) = p.first() else {
        return false;
    };
    if first < 0x80 {
        return true; // ASCII (or invalid): one byte is complete.
    }
    let width = if (0xC2..=0xDF).contains(&first) {
        2
    } else if (0xE0..=0xEF).contains(&first) {
        3
    } else if (0xF0..=0xF7).contains(&first) {
        4
    } else {
        return true; // 0x80-0xC1, 0xF8-0xFF: invalid lead, one byte.
    };
    if p.len() >= width {
        return true;
    }
    // Short: an out-of-range second byte makes it complete-but-invalid.
    let (lo, hi) = match first {
        0xE0 => (0xA0u8, 0xBF),
        0xED => (0x80, 0x9F),
        0xF0 => (0x90, 0xBF),
        0xF4 => (0x80, 0x8F),
        _ => (0x80, 0xBF),
    };
    if p.len() > 1 && (p[1] < lo || p[1] > hi) {
        return true;
    }
    if p.len() > 2 && !(0x80..=0xBF).contains(&p[2]) {
        return true;
    }
    false
}

/// `utf8.DecodeRune` size: 1 for empty or invalid input (the caller sees
/// `RuneError`), otherwise the width of the encoded rune.
fn decode_rune_size(p: &[u8]) -> usize {
    let Some(&first) = p.first() else {
        return 1;
    };
    if first < 0x80 {
        return 1;
    }
    let (width, lo, hi) = match first {
        0xC2..=0xDF => (2usize, 0x80u8, 0xBF),
        0xE0 => (3, 0xA0, 0xBF),
        0xE1..=0xEC => (3, 0x80, 0xBF),
        0xED => (3, 0x80, 0x9F),
        0xEE..=0xEF => (3, 0x80, 0xBF),
        0xF0 => (4, 0x90, 0xBF),
        0xF1..=0xF3 => (4, 0x80, 0xBF),
        0xF4 => (4, 0x80, 0x8F),
        _ => return 1,
    };
    if p.len() < width || p[1] < lo || p[1] > hi {
        return 1;
    }
    if (2..width).any(|k| p[k] < 0x80 || p[k] > 0xBF) {
        return 1;
    }
    width
}

/// `parseChunk` decodes a run of bytes that contains no bracketed-paste
/// markers. Escape sequences are assumed to arrive atomically within a
/// single read, so a trailing lone ESC is reported as the Escape key.
fn parse_chunk(b: &[u8]) -> Vec<Key> {
    let mut out = Vec::new();
    let mut i = 0usize;
    while i < b.len() {
        let c = b[i];
        if c == 0x1b {
            if i == b.len() - 1 {
                out.push(Key::new(KeyType::Esc));
                i += 1;
                continue;
            }
            let (n, k) = parse_escape(&b[i..]);
            if k.typ != KeyType::None {
                out.push(k);
            }
            i += n;
        } else if c == b'\r' || c == b'\n' {
            out.push(Key::new(KeyType::Enter));
            i += 1;
        } else if c == b'\t' {
            out.push(Key::new(KeyType::Tab));
            i += 1;
        } else if c == 0x7f || c == 0x08 {
            out.push(Key::new(KeyType::Backspace));
            i += 1;
        } else if c == 0x03 {
            out.push(Key::new(KeyType::CtrlC));
            i += 1;
        } else if c == 0x04 {
            out.push(Key::new(KeyType::CtrlD));
            i += 1;
        } else if c == 0x01 {
            out.push(Key::new(KeyType::Home));
            i += 1;
        } else if c == 0x05 {
            out.push(Key::new(KeyType::End));
            i += 1;
        } else if c == 0x15 {
            out.push(Key::new(KeyType::CtrlU));
            i += 1;
        } else if c == 0x0b {
            out.push(Key::new(KeyType::CtrlK));
            i += 1;
        } else if c == 0x17 {
            out.push(Key::new(KeyType::CtrlW));
            i += 1;
        } else if c == 0x0f {
            out.push(Key::new(KeyType::CtrlO));
            i += 1;
        } else if c == 0x0c {
            out.push(Key::new(KeyType::CtrlL));
            i += 1;
        } else if c < 0x20 {
            i += 1; // other control bytes are ignored
        } else if c < 0x80 {
            out.push(Key {
                typ: KeyType::Rune,
                runes: vec![c as char],
            });
            i += 1;
        } else {
            let size = decode_rune_size(&b[i..]);
            if size == 1 {
                // utf8.RuneError with size <= 1: skip the invalid byte.
                i += 1;
                continue;
            }
            let r = std::str::from_utf8(&b[i..i + size])
                .ok()
                .and_then(|s| s.chars().next());
            match r {
                Some(r) => {
                    out.push(Key {
                        typ: KeyType::Rune,
                        runes: vec![r],
                    });
                    i += size;
                }
                None => {
                    i += 1;
                }
            }
        }
    }
    out
}

/// `parseEscape`: bytes consumed and the key decoded from an ESC-prefixed
/// sequence.
fn parse_escape(b: &[u8]) -> (usize, Key) {
    if b.len() < 2 {
        return (1, Key::new(KeyType::Esc));
    }
    match b[1] {
        b'[' => parse_csi(b),
        b'O' => {
            if b.len() >= 3 {
                match b[2] {
                    b'A' => return (3, Key::new(KeyType::Up)),
                    b'B' => return (3, Key::new(KeyType::Down)),
                    b'C' => return (3, Key::new(KeyType::Right)),
                    b'D' => return (3, Key::new(KeyType::Left)),
                    b'H' => return (3, Key::new(KeyType::Home)),
                    b'F' => return (3, Key::new(KeyType::End)),
                    _ => {}
                }
            }
            (2, Key::new(KeyType::Esc))
        }
        b'b' => (2, Key::new(KeyType::WordLeft)),
        b'f' => (2, Key::new(KeyType::WordRight)),
        // Alt+Backspace deletes a word.
        0x7f | 0x08 => (2, Key::new(KeyType::CtrlW)),
        b'\r' | b'\n' => (2, Key::new(KeyType::AltEnter)),
        _ => {
            // Unhandled Alt+<key> combinations are swallowed so they do not
            // insert stray characters into the input.
            let size = decode_first_rune_len(&b[1..]);
            (1 + size, Key::new(KeyType::None))
        }
    }
}

/// `utf8.DecodeRune` size for the default escape branch: 1 for empty or
/// invalid input, otherwise the rune width.
fn decode_first_rune_len(b: &[u8]) -> usize {
    decode_rune_size(b)
}

/// `parseCSI`: bytes consumed and the key decoded from a CSI sequence.
fn parse_csi(b: &[u8]) -> (usize, Key) {
    let mut j = 2;
    while j < b.len() && !(0x40..=0x7e).contains(&b[j]) {
        j += 1;
    }
    if j >= b.len() {
        return (b.len(), Key::new(KeyType::None)); // incomplete sequence
    }
    let final_byte = b[j];
    let params = String::from_utf8_lossy(&b[2..j]).into_owned();
    let consumed = j + 1;

    let modifier = || -> String {
        let parts: Vec<&str> = params.split(';').collect();
        if parts.len() >= 2 {
            parts[1].to_string()
        } else {
            String::new()
        }
    };
    let word_mod = || matches!(modifier().as_str(), "5" | "3" | "2"); // ctrl / alt / shift

    match final_byte {
        b'A' => {
            if modifier() == "3" {
                (consumed, Key::new(KeyType::AltUp))
            } else {
                (consumed, Key::new(KeyType::Up))
            }
        }
        b'B' => (consumed, Key::new(KeyType::Down)),
        b'C' => {
            if word_mod() {
                (consumed, Key::new(KeyType::WordRight))
            } else {
                (consumed, Key::new(KeyType::Right))
            }
        }
        b'D' => {
            if word_mod() {
                (consumed, Key::new(KeyType::WordLeft))
            } else {
                (consumed, Key::new(KeyType::Left))
            }
        }
        b'H' => (consumed, Key::new(KeyType::Home)),
        b'F' => (consumed, Key::new(KeyType::End)),
        b'Z' => (consumed, Key::new(KeyType::ShiftTab)),
        b'u' => {
            let parts: Vec<&str> = params.split(';').collect();
            let code = match atoi(parts[0].split(':').next().unwrap_or("")) {
                Some(code) => code,
                None => return (consumed, Key::new(KeyType::None)),
            };
            let mod_ = modifier();
            if (code == 127 || code == 8) && mod_ == "3" {
                return (consumed, Key::new(KeyType::CtrlW));
            }
            match code {
                9 => {
                    if mod_ == "2" {
                        (consumed, Key::new(KeyType::ShiftTab))
                    } else {
                        (consumed, Key::new(KeyType::Tab))
                    }
                }
                13 => match mod_.as_str() {
                    "2" => (consumed, Key::new(KeyType::ShiftEnter)),
                    "3" => (consumed, Key::new(KeyType::AltEnter)),
                    _ => (consumed, Key::new(KeyType::Enter)),
                },
                27 => (consumed, Key::new(KeyType::Esc)),
                _ => {
                    if mod_ == "5" {
                        match code {
                            97 | 65 => (consumed, Key::new(KeyType::Home)),
                            99 | 67 => (consumed, Key::new(KeyType::CtrlC)),
                            100 | 68 => (consumed, Key::new(KeyType::CtrlD)),
                            101 | 69 => (consumed, Key::new(KeyType::End)),
                            117 | 85 => (consumed, Key::new(KeyType::CtrlU)),
                            107 | 75 => (consumed, Key::new(KeyType::CtrlK)),
                            119 | 87 => (consumed, Key::new(KeyType::CtrlW)),
                            111 | 79 => (consumed, Key::new(KeyType::CtrlO)),
                            108 | 76 => (consumed, Key::new(KeyType::CtrlL)),
                            _ => (consumed, Key::new(KeyType::None)),
                        }
                    } else {
                        (consumed, Key::new(KeyType::None))
                    }
                }
            }
        }
        b'~' => {
            let n = atoi(params.split(';').next().unwrap_or("")).unwrap_or(0);
            match n {
                1 | 7 => (consumed, Key::new(KeyType::Home)),
                4 | 8 => (consumed, Key::new(KeyType::End)),
                3 => (consumed, Key::new(KeyType::Delete)),
                _ => (consumed, Key::new(KeyType::None)),
            }
        }
        _ => (consumed, Key::new(KeyType::None)),
    }
}

/// `strconv.Atoi`: the whole string must be a signed integer.
fn atoi(s: &str) -> Option<i64> {
    if s.is_empty() {
        return None;
    }
    let (neg, digits) = match s.strip_prefix('-') {
        Some(d) => (true, d),
        None => (false, s.strip_prefix('+').unwrap_or(s)),
    };
    if digits.is_empty() || !digits.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let n: i64 = digits.parse().ok()?;
    Some(if neg { -n } else { n })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `singleKey` helper from keys_test.go.
    fn single_key(b: &[u8]) -> Key {
        let mut p = InputParser::new();
        let keys = p.feed(b);
        assert_eq!(keys.len(), 1, "expected exactly one key for {b:?}");
        keys.into_iter().next().unwrap()
    }

    fn runes(s: &str) -> Vec<char> {
        s.chars().collect()
    }

    // TestParseSimplekeys
    #[test]
    fn parse_simplekeys() {
        assert_eq!(KeyType::Enter, single_key(b"\r").typ);
        assert_eq!(KeyType::Enter, single_key(b"\n").typ);
        assert_eq!(KeyType::Tab, single_key(b"\t").typ);
        assert_eq!(KeyType::Backspace, single_key(b"\x7f").typ);
        assert_eq!(KeyType::Backspace, single_key(b"\x08").typ);
        assert_eq!(KeyType::CtrlC, single_key(b"\x03").typ);
        assert_eq!(KeyType::CtrlD, single_key(b"\x04").typ);
        assert_eq!(KeyType::CtrlO, single_key(b"\x0f").typ);
        assert_eq!(KeyType::Home, single_key(b"\x01").typ);
        assert_eq!(KeyType::End, single_key(b"\x05").typ);
        assert_eq!(KeyType::CtrlW, single_key(b"\x17").typ);
    }

    // TestParseRunes
    #[test]
    fn parse_runes() {
        let k = single_key(b"a");
        assert_eq!(KeyType::Rune, k.typ);
        assert_eq!(runes("a"), k.runes);

        let k = single_key("é".as_bytes());
        assert_eq!(KeyType::Rune, k.typ);
        assert_eq!(runes("é"), k.runes);
    }

    // TestParseEscapeSequences
    #[test]
    fn parse_escape_sequences() {
        assert_eq!(KeyType::Up, single_key(b"\x1b[A").typ);
        assert_eq!(KeyType::AltUp, single_key(b"\x1b[1;3A").typ);
        assert_eq!(KeyType::Down, single_key(b"\x1b[B").typ);
        assert_eq!(KeyType::Right, single_key(b"\x1b[C").typ);
        assert_eq!(KeyType::Left, single_key(b"\x1b[D").typ);
        assert_eq!(KeyType::Up, single_key(b"\x1bOA").typ);
        assert_eq!(KeyType::WordRight, single_key(b"\x1b[1;5C").typ);
        assert_eq!(KeyType::WordLeft, single_key(b"\x1b[1;5D").typ);
        assert_eq!(KeyType::Delete, single_key(b"\x1b[3~").typ);
        assert_eq!(KeyType::Home, single_key(b"\x1b[H").typ);
        assert_eq!(KeyType::End, single_key(b"\x1b[F").typ);
        assert_eq!(KeyType::ShiftTab, single_key(b"\x1b[Z").typ);
        assert_eq!(KeyType::WordLeft, single_key(b"\x1bb").typ);
        assert_eq!(KeyType::WordRight, single_key(b"\x1bf").typ);
        assert_eq!(KeyType::AltEnter, single_key(b"\x1b\r").typ);
    }

    // TestParseKittyKeyboardSequences
    #[test]
    fn parse_kitty_keyboard_sequences() {
        let cases: &[(&[u8], KeyType)] = &[
            (b"\x1b[9;2u", KeyType::ShiftTab),
            (b"\x1b[13;2u", KeyType::ShiftEnter),
            (b"\x1b[13;3u", KeyType::AltEnter),
            (b"\x1b[1;3A", KeyType::AltUp),
            (b"\x1b[27u", KeyType::Esc),
            (b"\x1b[27;1u", KeyType::Esc),
            (b"\x1b[127;3u", KeyType::CtrlW),
            (b"\x1b[8;3u", KeyType::CtrlW),
            (b"\x1b[97;5u", KeyType::Home),
            (b"\x1b[65;5u", KeyType::Home),
            (b"\x1b[99;5u", KeyType::CtrlC),
            (b"\x1b[100;5u", KeyType::CtrlD),
            (b"\x1b[101;5u", KeyType::End),
            (b"\x1b[69;5u", KeyType::End),
            (b"\x1b[117;5u", KeyType::CtrlU),
            (b"\x1b[107;5u", KeyType::CtrlK),
            (b"\x1b[119;5u", KeyType::CtrlW),
            (b"\x1b[108;5u", KeyType::CtrlL),
            (b"\x1b[111;5u", KeyType::CtrlO),
            (b"\x1b[79;5u", KeyType::CtrlO),
        ];
        for (sequence, want) in cases {
            assert_eq!(*want, single_key(sequence).typ, "sequence {sequence:?}");
        }
    }

    // TestParseLoneEscape
    #[test]
    fn parse_lone_escape() {
        let mut p = InputParser::new();
        assert!(p.feed(b"\x1b").is_empty());
        assert_eq!(vec![Key::new(KeyType::Esc)], p.expire());
    }

    // TestParseBracketedPaste
    #[test]
    fn parse_bracketed_paste() {
        let k = single_key(b"\x1b[200~hello world\x1b[201~");
        assert_eq!(KeyType::Paste, k.typ);
        assert_eq!(runes("hello world"), k.runes);
    }

    // TestParseBracketedPasteAcrossReads
    #[test]
    fn parse_bracketed_paste_across_reads() {
        let mut p = InputParser::new();
        assert!(p.feed(b"\x1b[200~hel").is_empty());
        assert!(p.feed(b"lo").is_empty());
        let keys = p.feed(b" there\x1b[201~");
        assert_eq!(1, keys.len());
        assert_eq!(KeyType::Paste, keys[0].typ);
        assert_eq!(runes("hello there"), keys[0].runes);
    }

    // TestParseMixedRun
    #[test]
    fn parse_mixed_run() {
        let mut p = InputParser::new();
        let keys = p.feed(b"hi\r");
        assert_eq!(3, keys.len());
        assert_eq!(KeyType::Rune, keys[0].typ);
        assert_eq!(KeyType::Rune, keys[1].typ);
        assert_eq!(KeyType::Enter, keys[2].typ);
    }

    // TestInputParserSplitProbeHandoff
    #[test]
    fn input_parser_split_probe_handoff() {
        let cases: Vec<(Vec<&[u8]>, Key)> = vec![
            (
                vec![b"\xe7", b"\x95\x8c"],
                Key {
                    typ: KeyType::Rune,
                    runes: runes("界"),
                },
            ),
            (vec![b"\x1b[", b"A"], Key::new(KeyType::Up)),
            (
                vec![b"\x1b[20", b"0~hel", b"lo\x1b[201", b"~"],
                Key {
                    typ: KeyType::Paste,
                    runes: runes("hello"),
                },
            ),
            (
                vec![b"\x1b[200~\xe7", b"\x95\x8c\x1b[201~"],
                Key {
                    typ: KeyType::Paste,
                    runes: runes("界"),
                },
            ),
        ];
        for (parts, want) in cases {
            let mut p = InputParser::new();
            let mut keys = Vec::new();
            for part in parts {
                keys.extend(p.feed(part));
            }
            assert_eq!(vec![want], keys);
        }
    }

    // TestInputParserRecoversControlFromIncompleteCSI
    #[test]
    fn input_parser_recovers_control_from_incomplete_csi() {
        let mut p = InputParser::new();
        assert!(p.feed(b"\x1b[").is_empty());
        assert_eq!(vec![Key::new(KeyType::CtrlC)], p.feed(&[3]));
        let keys = p.feed(b"hello");
        assert_eq!(5, keys.len());
        assert_eq!(runes("h"), keys[0].runes);
        assert!(p.feed(b"\x1b[").is_empty());
        assert!(p.waiting());
        assert!(p.expire().is_empty());
        assert!(!p.waiting());
    }

    // TestInputParserProgramStatusReplies
    #[test]
    fn input_parser_program_status_replies() {
        let mut p = InputParser::new();
        assert!(p.feed(b"\x1b]7501;").is_empty());
        assert_eq!(vec![Key::new(KeyType::ProgramStatus)], p.feed(b"?\x1b\\"));
        let paste = "\x1b]7501;?\x07";
        let mut framed = Vec::new();
        framed.extend_from_slice(b"\x1b[200~");
        framed.extend_from_slice(paste.as_bytes());
        framed.extend_from_slice(b"\x1b[201~");
        assert_eq!(
            vec![Key { typ: KeyType::Paste, runes: runes(paste) }],
            p.feed(&framed)
        );
        assert!(p.feed(b"\x1b]7501;").is_empty());
        p.expire();
        assert!(
            p.feed(b"?\x1b\\").is_empty(),
            "late OSC reply is not text"
        );
        // Terminal response timeout must not replay a partial OSC body as text.
        assert!(!p.waiting());
    }

    // TestExpiredOSCResynchronizesAtKeyboardAndPaste
    #[test]
    fn expired_osc_resync_at_keyboard_and_paste() {
        for input in ["\x1b[99;5u", "\x1b[200~hello\rworld\r\x1b[201~"] {
            let mut p = InputParser::new();
            p.feed(b"\x1b]7501;");
            p.expire();
            let keys = p.feed(input.as_bytes());
            if input == "\x1b[99;5u" {
                assert_eq!(vec![Key::new(KeyType::CtrlC)], keys);
            } else {
                assert_eq!(
                    vec![Key { typ: KeyType::Paste, runes: runes("hello\rworld\r") }],
                    keys
                );
            }
        }
    }

    // TestExpiredOSCDoesNotSwallowEscape
    #[test]
    fn expired_osc_keeps_lone_escape() {
        for control in [false, true] {
            let mut p = InputParser::new();
            p.feed(b"\x1b]7501;");
            p.expire();
            if control {
                assert_eq!(vec![Key::new(KeyType::CtrlC)], p.feed(&[3]));
            }
            assert!(p.feed(b"\x1b").is_empty());
            assert!(p.waiting());
            assert_eq!(vec![Key::new(KeyType::Esc)], p.expire());
            assert!(!p.waiting());
        }
    }

    // TestExpiredOSCSplitTerminator
    #[test]
    fn expired_osc_split_terminator() {
        let mut p = InputParser::new();
        p.feed(b"\x1b]7501;");
        p.expire();
        assert!(p.feed(b"?\x1b").is_empty());
        assert!(p.waiting());
        assert!(
            p.feed(b"\\").is_empty(),
            "terminator arrives before escape timeout"
        );
        assert!(!p.waiting());
    }
}