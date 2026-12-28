//! Port of `docker-agent/pkg/tui/banner`:
//! static and animated wordmark (`banner.go`, `render.go`), braille canvas
//! (`canvas.go`), spring flock (`flock.go`), and seasonal snow (`snow.go`).

mod canvas;
mod flock;
mod render;
mod snow;
#[cfg(test)]
mod tests;

use std::sync::OnceLock;

pub use canvas::Canvas;
pub use flock::Flock;
pub use render::{render, render_frame};
pub use snow::{season, season_for_system_time, Snow};

pub const WIDTH: usize = 76;
pub const HEIGHT: usize = 6;

pub(crate) const BRAILLE_BITS: [[u8; 4]; 2] = [[1, 2, 4, 64], [8, 16, 32, 128]];

/// Italic wordmark in 2×4 braille cells.
pub const LINES: [&str; HEIGHT] = [
    "      ⣿⡿               ⣸⣿⠁                                               ⣤⡶",
    " ⢠⣶⡿⢷⣶⣿⡇⢀⣴⣾⠿⢷⣦⡀ ⣠⣶⠿⢷⣦⡀⢀⣿⡟⣠⣶⠶⠂⢠⣶⡾⢿⣶⡄ ⣴⣶⣴⡿⠂   ⣠⣶⠿⢷⣦ ⢀⣴⣾⠿⣦⣶⡶ ⣠⣶⠿⢷⣦⡀ ⣶⣶⡶⢾⣷⡆⠠⢾⣿⡷⠆",
    "⢠⣿⡏  ⣿⣿ ⣾⣿⠁ ⢈⣿⡇⢸⣿⠃  ⠉⠁⢸⣿⣿⣿⡇ ⢠⣿⣯⣤⣤⣿⡷⢀⣿⡟⠁    ⢀⣤⣤⣶⣾⣿ ⣼⣿⠁ ⢸⣿⡇⢸⣿⣧⣤⣤⣿⡇⢰⣿⡏ ⢰⣿⡇ ⣾⣿",
    "⠘⣿⣧⣀⣴⣿⡏ ⢻⣿⣄⣠⣾⡿⠁⠸⣿⣄⣠⣾⡖ ⣿⡿⠁⢹⣿⡀⠈⢿⣧⣀⣴⣶⠄⣸⣿⠃     ⢺⣿⣄⣤⣿⡏ ⢻⣿⣤⣤⣾⣿ ⠘⣿⣦⣀⣴⡦ ⣼⣿  ⣼⣿ ⠠⣿⣇⡀",
    " ⠈⠉⠉⠉⠉⠁  ⠉⠉⠉⠉   ⠈⠉⠉⠁  ⠉⠁ ⠈⠉⠁  ⠉⠉⠉⠁ ⠉⠉       ⠉⠉⠁⠉⠁ ⣤⣍⣉⣡⣿⡇  ⠈⠉⠉⠉  ⠉⠉  ⠉⠉  ⠉⠉⠁",
    "                                                  ⠙⠛⠛⠛⠋",
];

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub struct Point {
    pub x: i32,
    pub y: i32,
}

impl Point {
    pub const fn new(x: i32, y: i32) -> Self {
        Self { x, y }
    }

    pub const fn add(self, other: Self) -> Self {
        Self {
            x: self.x + other.x,
            y: self.y + other.y,
        }
    }

    pub fn in_rect(self, r: crate::lipgloss::Rect) -> bool {
        r.contains(self.x, self.y)
    }
}

pub(crate) fn wordmark_dots() -> &'static [Point] {
    static DOTS: OnceLock<Vec<Point>> = OnceLock::new();
    DOTS.get_or_init(|| {
        let mut dots = Vec::new();
        for (y, line) in LINES.iter().enumerate() {
            for (x, r) in line.chars().enumerate() {
                if !('\u{2800}'..='\u{28ff}').contains(&r) {
                    continue;
                }
                let bits = (r as u32 - 0x2800) as u8;
                for (dx, col_bits) in BRAILLE_BITS.iter().enumerate() {
                    for (dy, &bit) in col_bits.iter().enumerate() {
                        if bits & bit != 0 {
                            dots.push(Point::new((x * 2 + dx) as i32, (y * 4 + dy) as i32));
                        }
                    }
                }
            }
        }
        dots
    })
}
