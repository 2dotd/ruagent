use std::time::Duration;

use regex::Regex;

use crate::ansi;
use crate::lipgloss::{self, color, new_style, Color, Position, Rect};
use crate::styles;

use super::render::{dust_position, row_colors, AGENT_START, SETTLED_AT};
use super::snow::{far_snow, near_snow, BRIDGE_SPAN, MAX_CAP, MAX_DRIFT};
use super::*;

fn hex(c: Color) -> String {
    let (r, g, b) = styles::color_to_rgb(c);
    styles::rgb_to_hex(r, g, b)
}

fn test_contrast(fg: Color, bg: Color) -> f64 {
    let luminance = |c: Color| {
        let (r, g, b) = styles::color_to_rgb(c);
        let linear = |v: f64| {
            if v <= 0.04045 {
                v / 12.92
            } else {
                ((v + 0.055) / 1.055).powf(2.4)
            }
        };
        0.2126 * linear(r) + 0.7152 * linear(g) + 0.0722 * linear(b)
    };
    let (a, b) = (luminance(fg), luminance(bg));
    (a.max(b) + 0.05) / (a.min(b) + 0.05)
}

#[test]
fn main_banner_artwork() {
    let want = [
        "      ⣿⡿               ⣸⣿⠁                                               ⣤⡶",
        " ⢠⣶⡿⢷⣶⣿⡇⢀⣴⣾⠿⢷⣦⡀ ⣠⣶⠿⢷⣦⡀⢀⣿⡟⣠⣶⠶⠂⢠⣶⡾⢿⣶⡄ ⣴⣶⣴⡿⠂   ⣠⣶⠿⢷⣦ ⢀⣴⣾⠿⣦⣶⡶ ⣠⣶⠿⢷⣦⡀ ⣶⣶⡶⢾⣷⡆⠠⢾⣿⡷⠆",
        "⢠⣿⡏  ⣿⣿ ⣾⣿⠁ ⢈⣿⡇⢸⣿⠃  ⠉⠁⢸⣿⣿⣿⡇ ⢠⣿⣯⣤⣤⣿⡷⢀⣿⡟⠁    ⢀⣤⣤⣶⣾⣿ ⣼⣿⠁ ⢸⣿⡇⢸⣿⣧⣤⣤⣿⡇⢰⣿⡏ ⢰⣿⡇ ⣾⣿",
        "⠘⣿⣧⣀⣴⣿⡏ ⢻⣿⣄⣠⣾⡿⠁⠸⣿⣄⣠⣾⡖ ⣿⡿⠁⢹⣿⡀⠈⢿⣧⣀⣴⣶⠄⣸⣿⠃     ⢺⣿⣄⣤⣿⡏ ⢻⣿⣤⣤⣾⣿ ⠘⣿⣦⣀⣴⡦ ⣼⣿  ⣼⣿ ⠠⣿⣇⡀",
        " ⠈⠉⠉⠉⠉⠁  ⠉⠉⠉⠉   ⠈⠉⠉⠁  ⠉⠁ ⠈⠉⠁  ⠉⠉⠉⠁ ⠉⠉       ⠉⠉⠁⠉⠁ ⣤⣍⣉⣡⣿⡇  ⠈⠉⠉⠉  ⠉⠉  ⠉⠉  ⠉⠉⠁",
        "                                                  ⠙⠛⠛⠛⠋",
    ];
    assert_eq!(want, LINES);
    assert_eq!(76, WIDTH);
    assert_eq!(6, HEIGHT);
    let mut width = 0usize;
    for line in LINES {
        width = width.max(ansi::string_width(line));
        assert_eq!(line.trim_end_matches(' '), line);
        for r in line.chars() {
            assert!(r == ' ' || ('\u{2800}'..='\u{28ff}').contains(&r));
        }
    }
    assert_eq!(WIDTH, width);
}

#[test]
fn braille_dot_mapping() {
    assert_eq!([[1, 2, 4, 64], [8, 16, 32, 128]], BRAILLE_BITS);
    for mask in 0u8..=255 {
        let mut assembled = 0u8;
        for col in BRAILLE_BITS {
            for bit in col {
                if mask & bit != 0 {
                    assembled |= bit;
                }
            }
        }
        assert_eq!(mask, assembled);
    }
}

#[test]
fn canvas_cover_joins_braille() {
    let white = color("#FFFFFF");
    let base = new_style().foreground(color("#FF0000")).render("⣀x ");
    let viewport = Rect::new(0, 0, 3, 1);

    let mut dot = Canvas::new(base.clone(), viewport, Vec::new());
    dot.dot(0, 0, white);
    dot.dot(2, 0, white);
    assert_eq!("⣀x ", ansi::strip(&dot.render()));

    let mut cover = Canvas::new(base, viewport, Vec::new());
    cover.dot(0, 1, color("#000000"));
    cover.cover(0, 0, white);
    cover.cover(2, 0, white);
    let got = cover.render();
    assert_eq!("⣃x ", ansi::strip(&got));
    assert!(got.contains("\x1b[38;2;255;255;255m⣃"));
}

#[test]
fn dust_frame_theme_contrast() {
    let _g = styles::test_lock();
    let original = styles::current_theme();
    let fg_re = Regex::new(r"\x1b\[38;2;(\d+);(\d+);(\d+)m").unwrap();

    for name in ["default-light", "gruvbox-light", "default", "solarized-dark"] {
        let theme = styles::load_theme(name).unwrap();
        let bg = color(&theme.colors.background);
        styles::apply_theme(Some(theme));
        let colors = row_colors(bg);
        for c in colors {
            assert!(test_contrast(c, bg) >= 4.45, "{name}");
        }
        for progress in [0.1, 0.3, 0.5, 0.7, 0.85] {
            let frame = render_frame(progress, 120).unwrap();
            assert_eq!(frame.len(), HEIGHT);
            for line in frame {
                for cap in fg_re.captures_iter(&line) {
                    let r: u8 = cap[1].parse().unwrap();
                    let g: u8 = cap[2].parse().unwrap();
                    let b: u8 = cap[3].parse().unwrap();
                    let fg = styles::rgb_to_color(r as f64 / 255.0, g as f64 / 255.0, b as f64 / 255.0);
                    assert!(test_contrast(fg, bg) >= 4.45, "{name}");
                }
            }
        }
    }

    styles::apply_theme(Some(original));
}

#[test]
fn light_banner_color_output() {
    let _g = styles::test_lock();
    let original = styles::current_theme();
    let theme = styles::load_theme("default-light").unwrap();
    styles::apply_theme(Some(theme));
    let fg_re = Regex::new(r"\x1b\[38;2;(\d+);(\d+);(\d+)m").unwrap();

    for lines in [
        render(),
        render_frame(0.3, 100).unwrap(),
        render_frame(0.7, 100).unwrap(),
        render_frame(SETTLED_AT, 100).unwrap(),
    ] {
        let mut colored_rows = 0;
        for line in lines {
            let mut had = false;
            for cap in fg_re.captures_iter(&line) {
                had = true;
                assert_eq!((&cap[1], &cap[2], &cap[3]), ("56", "56", "56"));
            }
            if had {
                colored_rows += 1;
            }
        }
        assert!(colored_rows > 0);
    }

    styles::apply_theme(Some(original));
}

#[test]
fn light_grey_on_chat_backgrounds() {
    for background in ["#fafafa", "#fbf1c7", "#828282", "#808080", "#ff8080"] {
        let bg = color(background);
        let colors = row_colors(bg);
        assert_eq!(colors.len(), HEIGHT);
        for c in colors {
            let (r, g, b) = styles::color_to_rgb(c);
            assert!((r - g).abs() < 1e-6);
            assert!((r - b).abs() < 1e-6);
            assert!(r <= 56.0 / 255.0 + 1e-6);
            assert_eq!(hex(colors[0]), hex(c));
            assert!(test_contrast(c, bg) >= 4.5);
        }
    }
}

#[test]
fn sunset_palette_on_chat_backgrounds() {
    let dark = ["#b28aff", "#d981d5", "#ff78aa", "#ff8c95", "#ffa080", "#ffb46b"];
    for name in ["default", "solarized-dark"] {
        let theme = styles::load_theme(name).unwrap();
        let bg = color(&theme.colors.background);
        let colors = row_colors(bg);
        for (i, &c) in colors.iter().enumerate() {
            assert_eq!(hex(styles::ensure_contrast(color(dark[i]), bg)), hex(c));
            assert!(test_contrast(c, bg) >= 4.5);
            if i > 0 {
                assert_ne!(hex(colors[i - 1]), hex(c));
            }
            if name == "default" {
                assert_eq!(dark[i], hex(c));
            }
        }
    }
}

#[test]
fn render_preserves_art() {
    let _g = styles::test_lock();
    let lines = render();
    assert_eq!(lines.len(), HEIGHT);
    for (i, line) in lines.iter().enumerate() {
        assert_eq!(LINES[i], ansi::strip(line).trim_end_matches(' '));
        assert_eq!(WIDTH, ansi::string_width(line));
    }
    assert_ne!(LINES.map(String::from).to_vec(), lines);
}

#[test]
fn render_keeps_rows_aligned_when_centered() {
    let _g = styles::test_lock();
    const VIEWPORT_WIDTH: usize = WIDTH + 20;
    let centered = lipgloss::place_horizontal(
        VIEWPORT_WIDTH,
        Position::Center,
        &render().join("\n"),
        " ",
        None,
    );
    let stripped = ansi::strip(&centered);
    let lines: Vec<&str> = stripped.split('\n').collect();
    assert_eq!(lines.len(), HEIGHT);
    for (y, line) in lines.iter().enumerate() {
        assert_eq!(format!("{}{}", " ".repeat(10), LINES[y]), line.trim_end_matches(' '));
    }
}

#[test]
fn settled_frame_matches_centered_static_banner() {
    let _g = styles::test_lock();
    for width in [WIDTH, WIDTH + 1, WIDTH + 20, WIDTH + 21, 240] {
        let static_view = lipgloss::place_horizontal(
            width,
            Position::Center,
            &render().join("\n"),
            " ",
            None,
        );
        for progress in [SETTLED_AT - 1e-6, SETTLED_AT, 1.0] {
            let frame = lipgloss::place_horizontal(
                width,
                Position::Center,
                &render_frame(progress, width).unwrap().join("\n"),
                " ",
                None,
            );
            if progress < SETTLED_AT {
                assert_eq!(ansi::strip(&static_view), ansi::strip(&frame));
            } else {
                assert_eq!(static_view, frame);
            }
        }
    }
}

#[test]
fn row_colors_stay_readable_on_themes() {
    for (name, light) in [
        ("default", false),
        ("solarized-dark", false),
        ("default-light", true),
        ("gruvbox-light", true),
    ] {
        let theme = styles::load_theme(name).unwrap();
        let bg = color(&theme.colors.background);
        let colors = row_colors(bg);
        assert_eq!(colors.len(), HEIGHT);
        let got: Vec<String> = colors
            .iter()
            .map(|&c| {
                let h = hex(c);
                assert_eq!(h, hex(styles::ensure_contrast(c, bg)));
                h
            })
            .collect();
        for y in 1..got.len() {
            if light {
                assert_eq!(got[0], got[y]);
            } else {
                assert_ne!(got[y - 1], got[y]);
            }
        }
    }
}

#[test]
fn windblown_determinism_clipping_and_hold() {
    let _g = styles::test_lock();
    for width in [WIDTH, WIDTH + 1, WIDTH + 44, 240] {
        assert!(render_frame(0.0, WIDTH - 1).is_none());
        for frame in 0..21 {
            let progress = frame as f64 / 20.3;
            let got = render_frame(progress, width).unwrap();
            assert_eq!(got, render_frame(progress, width).unwrap());
            assert_eq!(got.len(), HEIGHT);
            for line in &got {
                assert!(ansi::string_width(line) <= width);
            }
            if progress >= SETTLED_AT {
                assert_eq!(render(), got);
            }
        }
        let first = render_frame(0.0, width).unwrap();
        for line in first {
            assert!(ansi::strip(&line).trim().is_empty());
        }
        let mut entered = false;
        for frame in 1..=5 {
            for line in render_frame(frame as f64 / 20.3, width).unwrap() {
                let stripped = ansi::strip(&line);
                if !stripped.is_empty() && !stripped.starts_with(' ') {
                    entered = true;
                }
            }
        }
        assert!(entered);
        for p in [SETTLED_AT, 0.99, 1.0, 2.0] {
            assert_eq!(render(), render_frame(p, width).unwrap());
        }
    }
}

#[test]
fn particles_form_stream_then_settle_left_to_right() {
    for width in [WIDTH as i32, (WIDTH + 44) as i32, 240] {
        let mut early_visible = 0;
        let mut middle_docker = 0;
        let mut middle_agent = 0;
        let mut late_docker = 0;
        let mut late_agent = 0;
        let mut min_early_y = (HEIGHT * 4) as i32;
        let mut max_early_y = 0i32;

        for (y, line) in LINES.iter().enumerate() {
            for (x, r) in line.chars().enumerate() {
                if r == ' ' {
                    continue;
                }
                let bits = (r as u32 - 0x2800) as u8;
                for (dx, col) in BRAILLE_BITS.iter().enumerate() {
                    for (dy, &bit) in col.iter().enumerate() {
                        if bits & bit == 0 {
                            continue;
                        }
                        let x_pixel = (2 * x + dx) as i32;
                        let y_pixel = (4 * y + dy) as i32;
                        let (px, _, settled) = dust_position(x_pixel, y_pixel, width, 0.0);
                        assert!(px < 0);
                        assert!(!settled);

                        let (px, py, _) = dust_position(x_pixel, y_pixel, width, 0.08);
                        if px >= 0 && px < width * 2 && py >= 0 && py < (HEIGHT * 4) as i32 {
                            early_visible += 1;
                            min_early_y = min_early_y.min(py);
                            max_early_y = max_early_y.max(py);
                        }

                        for (p, is_middle) in [(0.5, true), (0.7, false)] {
                            let (px, py, done) = dust_position(x_pixel, y_pixel, width, p);
                            if done {
                                assert_eq!((width - WIDTH as i32) / 2 * 2 + x_pixel, px);
                                assert_eq!(y_pixel, py);
                                if x < AGENT_START {
                                    if is_middle {
                                        middle_docker += 1;
                                    } else {
                                        late_docker += 1;
                                    }
                                } else if is_middle {
                                    middle_agent += 1;
                                } else {
                                    late_agent += 1;
                                }
                            }
                        }

                        let (px, py, settled) = dust_position(x_pixel, y_pixel, width, SETTLED_AT);
                        assert!(settled);
                        assert_eq!((width - WIDTH as i32) / 2 * 2 + x_pixel, px);
                        assert_eq!(y_pixel, py);
                    }
                }
            }
        }

        assert!(early_visible > 0);
        assert!(max_early_y - min_early_y <= 8);
        assert!(middle_docker > 0);
        assert_eq!(middle_agent, 0);
        assert!(late_docker > middle_docker);
        assert!(late_agent > 0);
    }
}

fn paint_flock(f: &Flock) -> String {
    let mut c = Canvas::new("", Rect::new(0, 0, 100, HEIGHT as i32), Vec::new());
    f.paint(&mut c, 1.0, 100, Point::new(0, 0));
    c.render()
}

#[test]
fn flock_repels_and_returns() {
    let _g = styles::test_lock();
    const W: usize = 100;
    let mut hover = Flock::new();
    let mut click = Flock::new();
    hover.point(50.0, 2.0, false, 1.0, W);
    click.point(50.0, 2.0, true, 1.0, W);

    let displacement = |f: &Flock| -> f64 { f.dots.iter().map(|p| p.x.hypot(p.y)).sum() };

    let before = paint_flock(&hover);
    hover.step(Duration::from_millis(70), 1.0, W);
    click.step(Duration::from_millis(70), 1.0, W);
    assert!(displacement(&hover) > 0.0);
    assert!(displacement(&click) > displacement(&hover));
    assert_ne!(before, paint_flock(&hover));
    for p in &hover.dots {
        let (x, y, _) = dust_position(p.home_x, p.home_y, W as i32, 1.0);
        if p.x != 0.0 || p.y != 0.0 {
            assert!(
                p.x * (x as f64 - hover.pointer_x) + p.y * (y as f64 - hover.pointer_y) > 0.0
            );
        }
    }
    hover.leave();
    let mut active = true;
    for _ in 0..100 {
        (active, _) = hover.step(Duration::from_millis(70), 1.0, W);
    }
    assert!(!active);
    assert!(hover.dots.is_empty());
}

#[test]
fn flock_dots_follow_wordmark() {
    const W: usize = 100;
    let origin = Point::new(0, 3);
    let mut f = Flock::new();
    assert!(f.dots(0.0, W, origin).is_empty());

    let static_dots = f.dots(1.0, W, origin);
    assert_eq!(static_dots.len(), wordmark_dots().len());
    let left = ((W - WIDTH) / 2 * 2) as i32;
    let bounds = Rect::new(left, 12, left + (WIDTH * 2) as i32, 12 + (HEIGHT * 4) as i32);
    for dot in &static_dots {
        assert!(dot.in_rect(bounds), "dot {dot:?} outside wordmark");
    }

    f.point(50.0, 2.0, true, 1.0, W);
    f.step(Duration::from_millis(70), 1.0, W);
    assert_ne!(static_dots, f.dots(1.0, W, origin));
}

#[test]
fn season_cases() {
    for ((m, d), want) in [
        ((11, 30), false),
        ((12, 1), true),
        ((12, 25), true),
        ((12, 26), true),
        ((12, 27), false),
        ((1, 1), false),
    ] {
        assert_eq!(season(m, d), want, "{m}-{d}");
    }
}

fn blank_frame(width: i32, height: i32) -> String {
    let row = " ".repeat(width as usize);
    vec![row; height as usize].join("\n")
}

fn paint_snow(s: &Snow, base: &str, viewport: Rect, area: Rect, masks: Vec<Rect>) -> Vec<String> {
    let mut c = Canvas::new(base, viewport, masks);
    s.paint(&mut c, area, Rect::default());
    ansi::strip(&c.render())
        .split('\n')
        .map(String::from)
        .collect()
}

#[test]
fn snow_falls_within_area() {
    let _g = styles::test_lock();
    const W: i32 = 60;
    const H: i32 = 20;
    let viewport = Rect::new(0, 0, W, H);
    let area = Rect::new(10, 5, 50, 15);
    let mut s = Snow::new();
    let first = paint_snow(&s, &blank_frame(W, H), viewport, area, Vec::new());
    let mut flakes = 0;
    for (y, line) in first.iter().enumerate() {
        for (x, r) in line.chars().enumerate() {
            if r == ' ' {
                continue;
            }
            flakes += 1;
            assert!(area.contains(x as i32, y as i32));
        }
    }
    assert!(flakes > 0);
    s.advance(
        Duration::from_secs(1),
        Point::new(area.dx(), area.dy()),
        None,
    );
    assert_ne!(first, paint_snow(&s, &blank_frame(W, H), viewport, area, Vec::new()));
}

fn assert_far_snow_behind(c: &Canvas, behind: Rect) {
    let far = styles::ensure_contrast(far_snow(), styles::current().background);
    for (at, ink) in &c.cells {
        if at.in_rect(behind) {
            assert_ne!(Some(far), ink.fg, "far flake in front of wordmark at {at:?}");
        }
    }
}

#[test]
fn far_snow_passes_behind_wordmark() {
    let _g = styles::test_lock();
    const W: i32 = 60;
    const H: i32 = 20;
    let behind = Rect::new(10, 7, 50, 13);
    let mut s = Snow::new();
    for _ in 0..20 {
        let mut c = Canvas::new(blank_frame(W, H), Rect::new(0, 0, W, H), Vec::new());
        s.paint(&mut c, Rect::new(0, 0, W, H), behind);
        assert_far_snow_behind(&c, behind);
        s.advance(Duration::from_secs(1) / 14, Point::new(W, H), None);
    }
}

#[test]
fn snow_stays_behind_text_and_masks() {
    let _g = styles::test_lock();
    const W: i32 = 40;
    const H: i32 = 12;
    let text = "x".repeat(W as usize);
    let base = format!(
        "{}\n{}",
        vec![text; (H / 2) as usize].join("\n"),
        blank_frame(W, H / 2)
    );
    let mask = Rect::new(0, H / 2, W / 2, H);
    let mut s = Snow::new();
    for _ in 0..20 {
        let lines = paint_snow(&s, &base, Rect::new(0, 0, W, H), Rect::new(0, 0, W, H), vec![mask]);
        for (y, line) in lines.iter().enumerate() {
            for (x, r) in line.chars().enumerate() {
                if (y as i32) < H / 2 {
                    assert_eq!('x', r);
                } else if mask.contains(x as i32, y as i32) {
                    assert_eq!(' ', r);
                }
            }
        }
        s.advance(Duration::from_secs(1) / 14, Point::new(W, H), None);
    }
}

#[test]
fn snow_drifts_at_bottom() {
    let _g = styles::test_lock();
    let size = Point::new(40, 12);
    let mut s = Snow::new();
    s.advance(Duration::ZERO, size, None);
    let initial = s.ground.clone();
    for &depth in &initial {
        assert!(depth > 0);
    }
    for _ in 0..(14 * 600) {
        s.advance(Duration::from_secs(1) / 14, size, None);
    }
    let mut grown = false;
    for (x, &depth) in s.ground.iter().enumerate() {
        assert!(depth <= MAX_DRIFT);
        grown = grown || depth > initial[x];
    }
    assert!(grown);

    let rect = Rect::new(0, 0, size.x, size.y);
    let lines = paint_snow(&s, &blank_frame(size.x, size.y), rect, rect, Vec::new());
    assert!(!lines[(size.y - 1) as usize].contains(' '));

    s.advance(Duration::ZERO, size.add(Point::new(1, 0)), None);
    assert_eq!(s.ground.len(), ((size.x + 1) * 2) as usize);
}

#[test]
fn snow_flakes_are_single_dots() {
    let _g = styles::test_lock();
    let size = Point::new(80, 24);
    let s = Snow::new();
    let rect = Rect::new(0, 0, size.x, size.y);
    let mut c = Canvas::new(blank_frame(size.x, size.y), rect, Vec::new());
    s.paint(&mut c, rect, Rect::default());
    for line in ansi::strip(&c.render()).split('\n') {
        for r in line.chars() {
            if r == ' ' {
                continue;
            }
            let bits = (r as u32 - 0x2800) as u8;
            for (&b0, &b1) in BRAILLE_BITS[0].iter().zip(BRAILLE_BITS[1].iter()) {
                assert!(
                    !(bits & b0 != 0 && bits & b1 != 0),
                    "side-by-side dots"
                );
            }
        }
    }
}

#[test]
fn snow_parallax() {
    let _g = styles::test_lock();
    let size = Point::new(60, 20);
    let rect = Rect::new(0, 0, size.x, size.y);
    let behind = Rect::new(15, 7, 45, 13);

    let mut base = Snow::new();
    let mut parallax = Snow::new();
    parallax.point(0, 0, Point::new(0, 0));
    assert_eq!(parallax.target_x, 0.0);
    assert_eq!(parallax.target_y, 0.0);

    parallax.point(size.x - 1, size.y - 1, size);
    assert!(parallax.target_x > 0.9);
    assert!(parallax.target_y > 0.9);

    base.advance(Duration::from_secs(1) / 14, size, None);
    parallax.advance(Duration::from_secs(1) / 14, size, None);
    assert!(parallax.offset_x > 0.0);
    assert!(parallax.offset_x < parallax.target_x);

    for _ in 0..20 {
        base.advance(Duration::from_secs(1) / 14, size, None);
        parallax.advance(Duration::from_secs(1) / 14, size, None);
    }
    assert!((parallax.target_x - parallax.offset_x).abs() < 0.05);
    assert!((parallax.target_y - parallax.offset_y).abs() < 0.05);

    let mut c_base = Canvas::new(blank_frame(size.x, size.y), rect, Vec::new());
    base.paint(&mut c_base, rect, behind);
    let mut c_parallax = Canvas::new(blank_frame(size.x, size.y), rect, Vec::new());
    parallax.paint(&mut c_parallax, rect, behind);
    assert_ne!(ansi::strip(&c_base.render()), ansi::strip(&c_parallax.render()));
    assert_far_snow_behind(&c_parallax, behind);

    parallax.leave();
    for _ in 0..40 {
        base.advance(Duration::from_secs(1) / 14, size, None);
        parallax.advance(Duration::from_secs(1) / 14, size, None);
    }
    assert!(parallax.offset_x.abs() < 0.01);
    assert!(parallax.offset_y.abs() < 0.01);
}

fn bar(min_x: i32, max_x: i32, y: i32) -> Vec<Point> {
    (min_x..max_x).map(|x| Point::new(x, y)).collect()
}

#[test]
fn snow_caps_obstacles() {
    let _g = styles::test_lock();
    let size = Point::new(40, 12);
    const MIN_X: i32 = 20;
    const MAX_X: i32 = 60;
    const TOP: i32 = 24;
    let obs = bar(MIN_X, MAX_X, TOP);
    let mut s = Snow::new();
    for _ in 0..(14 * 120) {
        s.advance(Duration::from_secs(1) / 14, size, Some(&obs));
    }
    assert!(!s.grains.is_empty());
    let mut depth = std::collections::HashMap::<i32, usize>::new();
    for g in &s.grains {
        assert_eq!(g.vy, 0.0);
        assert!((g.y as i32) < TOP);
        assert!((g.y as i32) >= TOP - MAX_CAP as i32);
        assert!(g.x >= MIN_X && g.x < MAX_X);
        *depth.entry(g.x).or_default() += 1;
    }
    for (_, d) in depth {
        assert!(d <= MAX_CAP);
    }

    let near = styles::ensure_contrast(near_snow(), styles::current().background);
    let rect = Rect::new(0, 0, size.x, size.y);
    let mut c = Canvas::new(blank_frame(size.x, size.y), rect, Vec::new());
    s.paint(&mut c, rect, Rect::default());
    for (at, ink) in &c.cells {
        if at.x * 2 >= MIN_X + 2 && at.x * 2 + 1 < MAX_X - 2 && at.y > TOP / 4 && at.y < size.y - 2 {
            assert_ne!(Some(near), ink.fg);
        }
    }
}

fn letter_o(min_x: i32, max_x: i32, top: i32, bottom: i32) -> Vec<Point> {
    let mut pts = Vec::new();
    for y in top..=bottom {
        for x in min_x..max_x {
            if y == top || y == bottom || x == min_x || x == max_x - 1 {
                pts.push(Point::new(x, y));
            }
        }
    }
    pts
}

#[test]
fn snow_stays_on_top_of_obstacles() {
    let size = Point::new(40, 12);
    let shape = letter_o(20, 60, 26, 36);
    let mut s = Snow::new();
    for _ in 0..(14 * 120) {
        s.advance(Duration::from_secs(1) / 14, size, Some(&shape));
    }
    assert!(!s.grains.is_empty());
    for g in &s.grains {
        if g.behind {
            continue;
        }
        assert!((g.y as i32) < 26);
        assert!((g.y as i32) >= 26 - MAX_CAP as i32);
    }
}

#[test]
fn snow_bridges_narrow_gaps() {
    let letters = |gap: i32| -> Vec<Point> {
        let mut pts = bar(20, 38, 24);
        pts.extend(bar(38 + gap, 70, 24));
        pts
    };
    let size = Point::new(40, 12);
    let mut s = Snow::new();
    s.advance(Duration::ZERO, size, Some(&letters(BRIDGE_SPAN as i32)));
    for x in 38..(38 + BRIDGE_SPAN) {
        assert_eq!(s.surface[x], 24);
    }
    s.advance(Duration::ZERO, size, Some(&letters((BRIDGE_SPAN * 3) as i32)));
    assert_eq!(s.surface[38 + BRIDGE_SPAN * 3 / 2], size.y * 4);
}

#[test]
fn snow_reacts_to_moving_obstacle() {
    let size = Point::new(40, 12);
    const MIN_X: i32 = 20;
    const MAX_X: i32 = 60;
    const TOP: i32 = 24;
    let obs = bar(MIN_X, MAX_X, TOP);
    let mut s = Snow::new();
    for _ in 0..(14 * 60) {
        s.advance(Duration::from_secs(1) / 14, size, Some(&obs));
    }
    assert!(!s.grains.is_empty());
    let columns = |s: &Snow| -> Vec<i32> {
        let mut xs: Vec<i32> = s.grains.iter().map(|g| g.x).collect();
        xs.sort();
        xs
    };
    let before = columns(&s);

    let obs_up = bar(MIN_X, MAX_X, TOP - 1);
    s.advance(Duration::from_secs(1) / 14, size, Some(&obs_up));
    assert_eq!(before, columns(&s));
    for g in &s.grains {
        assert!((g.y as i32) < TOP - 1);
    }

    let settled = |s: &Snow| -> i32 { s.ground.iter().sum() };
    let ground = settled(&s);
    for _ in 0..(14 * 2) {
        s.advance(Duration::from_secs(1) / 14, size, None);
    }
    assert!(s.grains.is_empty());
    assert!(settled(&s) > ground);

    for _ in 0..(14 * 60) {
        s.advance(Duration::from_secs(1) / 14, size, Some(&obs));
    }
    assert!(!s.grains.is_empty());
    let mut ledge = bar(MIN_X, MAX_X, TOP + 8);
    ledge.extend(bar(MIN_X, MAX_X, TOP - 16));
    s.advance(Duration::from_secs(1) / 14, size, Some(&ledge));
    for g in &s.grains {
        assert!(g.behind);
    }
    for _ in 0..(14 * 2) {
        s.advance(Duration::from_secs(1) / 14, size, Some(&ledge));
    }
    for g in &s.grains {
        assert!((g.y as i32) < TOP - 16);
    }
}

#[test]
fn snow_drift_keeps_changing() {
    let size = Point::new(60, 12);
    let mut s = Snow::new();
    for _ in 0..(14 * 60 * 20) {
        s.advance(Duration::from_secs(1) / 14, size, None);
    }
    let early = s.ground.clone();
    for _ in 0..(14 * 60 * 5) {
        s.advance(Duration::from_secs(1) / 14, size, None);
    }
    let late = s.ground.clone();
    for ground in [early, late] {
        let max_d = *ground.iter().max().unwrap();
        let min_d = *ground.iter().min().unwrap();
        assert!(max_d - min_d >= 3);
    }
}
