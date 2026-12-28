//! Port of `docker-agent/pkg/tui/banner/render.go`.

use crate::lipgloss::{self, color, Color};
use crate::styles;

use super::{wordmark_dots, BRAILLE_BITS, HEIGHT, LINES, WIDTH};

#[cfg(test)]
pub(crate) const AGENT_START: usize = 43;
pub(crate) const SETTLED_AT: f64 = 0.90;

fn sunset_rows() -> [Color; HEIGHT] {
    [
        color("#B28AFF"),
        color("#D981D5"),
        color("#FF78AA"),
        color("#FF8C95"),
        color("#FFA080"),
        color("#FFB46B"),
    ]
}

/// Returns the static, theme-adjusted wordmark.
pub fn render() -> Vec<String> {
    let st = styles::current();
    let colors = row_colors(st.background);
    LINES
        .iter()
        .enumerate()
        .map(|(y, line)| {
            lipgloss::new_style()
                .width(WIDTH)
                .foreground(colors[y])
                .render(line)
        })
        .collect()
}

/// Renders a pane-width particle frame. The settled hold uses `render()` exactly.
pub fn render_frame(progress: f64, pane_width: usize) -> Option<Vec<String>> {
    if pane_width < WIDTH {
        return None;
    }
    if progress >= SETTLED_AT {
        return Some(render());
    }
    Some(render_particles(progress, pane_width))
}

fn render_particles(progress: f64, pane_width: usize) -> Vec<String> {
    let st = styles::current();
    let colors = row_colors(st.background);
    let mut cells = vec![vec![0u8; pane_width]; HEIGHT];
    for dot in wordmark_dots() {
        let (px, py, _) = dust_position(dot.x, dot.y, pane_width as i32, progress);
        if px < 0 || px >= (pane_width * 2) as i32 || py < 0 || py >= (HEIGHT * 4) as i32 {
            continue;
        }
        cells[(py / 4) as usize][(px / 2) as usize] |=
            BRAILLE_BITS[(px % 2) as usize][(py % 4) as usize];
    }

    let mut lines = Vec::with_capacity(HEIGHT);
    for (y, row) in cells.iter().enumerate() {
        let mut line = String::new();
        let mut x = 0;
        while x < row.len() {
            if row[x] == 0 {
                line.push(' ');
                x += 1;
                continue;
            }
            let mut run = String::new();
            while x < row.len() && row[x] != 0 {
                let ch = char::from_u32(0x2800 + row[x] as u32).unwrap();
                run.push(ch);
                x += 1;
            }
            line.push_str(
                &lipgloss::new_style()
                    .foreground(colors[y])
                    .render(&run),
            );
        }
        lines.push(line);
    }
    lines
}

pub(crate) fn dust_hash(x: i32, y: i32) -> u32 {
    let mut h = (x as u32).wrapping_mul(0x8da6_b343) ^ (y as u32).wrapping_mul(0xd816_3841);
    h ^= h >> 16;
    h = h.wrapping_mul(0x7feb_352d);
    h ^ (h >> 15)
}

/// Advances a narrow stream into a cloud that leaves settled pixels behind.
pub(crate) fn dust_position(x: i32, y: i32, pane_width: i32, progress: f64) -> (i32, i32, bool) {
    let h = dust_hash(x, y);
    let target = (pane_width - WIDTH as i32) / 2 * 2 + x;
    let end = 0.28 + 0.60 * (x as f64) / ((WIDTH * 2) as f64);
    if progress >= end {
        return (target, y, true);
    }
    let start = (h % 100) as f64 / 430.0;
    if progress <= start {
        return (-1, (HEIGHT * 2) as i32, false);
    }
    let left = ((pane_width - WIDTH as i32) / 2 * 2) as f64;
    let front = ((left + (WIDTH * 2) as f64) * progress / 0.88).max(0.0);
    let spread = (progress / 0.32).min(1.0);
    let cloud_x = front - ((h >> 8) % 36) as f64 * spread;
    let cloud_y = (HEIGHT * 2) as f64
        + 3.0 * (cloud_x / 8.0 - progress * 15.0).sin()
        + (((h >> 16) % 3) as i32 - 1) as f64 * 3.0 * spread;
    let arrival = ((progress - start) / 0.12).min(1.0);
    let cloud_x = -2.0 + (cloud_x + 2.0) * arrival;
    let blend = ((progress - (end - 0.12)) / 0.12).clamp(0.0, 1.0);
    let blend = blend * blend * (3.0 - 2.0 * blend);
    (
        (cloud_x + (target as f64 - cloud_x) * blend).round() as i32,
        (cloud_y + (y as f64 - cloud_y) * blend).round() as i32,
        false,
    )
}

pub(crate) fn row_colors(bg: Color) -> [Color; HEIGHT] {
    let (r, g, b) = styles::color_to_rgb(bg);
    if 0.2126 * r + 0.7152 * g + 0.0722 * b > 0.5 {
        let mut grey = styles::ensure_contrast(color("#383838"), bg);
        let (grey_r, _, _) = styles::color_to_rgb(grey);
        if grey_r > 56.0 / 255.0 {
            grey = color("#151515");
        }
        return [grey; HEIGHT];
    }
    let mut colors = sunset_rows();
    for c in &mut colors {
        *c = styles::ensure_contrast(*c, bg);
    }
    colors
}
