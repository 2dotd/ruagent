//! `lipgloss.Color` and the `x/ansi` color types it produces.

/// A terminal color as produced by `lipgloss.Color(s)`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum Color {
    /// `lipgloss.NoColor`: the absence of color (renders nothing).
    #[default]
    NoColor,
    /// `ansi.BasicColor` 0-15.
    Basic(u8),
    /// `ansi.IndexedColor` 16-255 (`lipgloss.ANSIColor`).
    Indexed(u8),
    /// `color.RGBA` from a hex string or a 24-bit number.
    Rgb(u8, u8, u8),
}

/// `lipgloss.Color`: parses "#RGB", "#RRGGBB" or an ANSI number.
pub fn color(s: &str) -> Color {
    if s.starts_with('#') {
        return parse_hex(s).unwrap_or(Color::NoColor);
    }
    let Ok(i) = s.parse::<i64>() else {
        return Color::NoColor;
    };
    let i = i.unsigned_abs();
    if i < 16 {
        Color::Basic(i as u8)
    } else if i < 256 {
        Color::Indexed(i as u8)
    } else {
        Color::Rgb((i >> 16) as u8, (i >> 8) as u8, i as u8)
    }
}

fn parse_hex(s: &str) -> Option<Color> {
    let b = s.as_bytes();
    let nib = |c: u8| -> Option<u8> {
        match c {
            b'0'..=b'9' => Some(c - b'0'),
            b'a'..=b'f' => Some(c - b'a' + 10),
            b'A'..=b'F' => Some(c - b'A' + 10),
            _ => None,
        }
    };
    match b.len() {
        7 => Some(Color::Rgb(
            nib(b[1])? << 4 | nib(b[2])?,
            nib(b[3])? << 4 | nib(b[4])?,
            nib(b[5])? << 4 | nib(b[6])?,
        )),
        4 => Some(Color::Rgb(nib(b[1])? * 17, nib(b[2])? * 17, nib(b[3])? * 17)),
        _ => None,
    }
}

impl Color {
    /// 8-bit RGB as returned by Go's `color.Color.RGBA() >> 8`. `NoColor`
    /// reports opaque black, like lipgloss.
    pub fn rgb(self) -> (u8, u8, u8) {
        match self {
            Color::NoColor => (0, 0, 0),
            Color::Rgb(r, g, b) => (r, g, b),
            Color::Basic(i) | Color::Indexed(i) => ansi_to_rgb(i),
        }
    }

    pub fn is_none(self) -> bool {
        self == Color::NoColor
    }

    pub(crate) fn sgr(self, base: u8) -> Option<String> {
        match self {
            Color::NoColor => None,
            Color::Basic(i) => Some(match (base, i) {
                // Underline colors have no 3/4-bit form.
                (58, _) => format!("58;5;{i}"),
                (_, 0..=7) => format!("{}", base - 8 + i),
                (38, _) => format!("{}", 90 + i - 8),
                _ => format!("{}", 100 + i - 8),
            }),
            Color::Indexed(i) => Some(format!("{base};5;{i}")),
            Color::Rgb(r, g, b) => Some(format!("{base};2;{r};{g};{b}")),
        }
    }
}

/// xterm 256-color palette (`x/ansi` `ansiHex`).
pub fn ansi_to_rgb(i: u8) -> (u8, u8, u8) {
    const BASIC: [(u8, u8, u8); 16] = [
        (0x00, 0x00, 0x00),
        (0x80, 0x00, 0x00),
        (0x00, 0x80, 0x00),
        (0x80, 0x80, 0x00),
        (0x00, 0x00, 0x80),
        (0x80, 0x00, 0x80),
        (0x00, 0x80, 0x80),
        (0xc0, 0xc0, 0xc0),
        (0x80, 0x80, 0x80),
        (0xff, 0x00, 0x00),
        (0x00, 0xff, 0x00),
        (0xff, 0xff, 0x00),
        (0x00, 0x00, 0xff),
        (0xff, 0x00, 0xff),
        (0x00, 0xff, 0xff),
        (0xff, 0xff, 0xff),
    ];
    const LEVELS: [u8; 6] = [0x00, 0x5f, 0x87, 0xaf, 0xd7, 0xff];
    match i {
        0..=15 => BASIC[i as usize],
        16..=231 => {
            let n = i - 16;
            (
                LEVELS[(n / 36) as usize],
                LEVELS[((n / 6) % 6) as usize],
                LEVELS[(n % 6) as usize],
            )
        }
        _ => {
            let v = 8 + (i - 232) * 10;
            (v, v, v)
        }
    }
}
