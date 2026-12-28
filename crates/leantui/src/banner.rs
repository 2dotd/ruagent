//! Port of `docker-agent/pkg/leantui/banner.go` (plus a local shim for
//! `pkg/tui/banner`, which is not yet ported in `ruagent-tui`).

use ruagent_tui::lipgloss::{self, new_style, Color};
use ruagent_tui::styles;

use crate::ui::style::st_accent;

pub const BANNER_TOP_PADDING: usize = 1;
pub const BANNER_LEFT_PADDING: usize = 2;

const BANNER_WIDTH: usize = 76;
const BANNER_HEIGHT: usize = 6;

/// `tuibanner.Lines`: the italic wordmark in 2x4 braille cells.
pub const BANNER_LINES: [&str; BANNER_HEIGHT] = [
    "      ⣿⡿               ⣸⣿⠁                                               ⣤⡶",
    " ⢠⣶⡿⢷⣶⣿⡇⢀⣴⣾⠿⢷⣦⡀ ⣠⣶⠿⢷⣦⡀⢀⣿⡟⣠⣶⠶⠂⢠⣶⡾⢿⣶⡄ ⣴⣶⣴⡿⠂   ⣠⣶⠿⢷⣦ ⢀⣴⣾⠿⣦⣶⡶ ⣠⣶⠿⢷⣦⡀ ⣶⣶⡶⢾⣷⡆⠠⢾⣿⡷⠆",
    "⢠⣿⡏  ⣿⣿ ⣾⣿⠁ ⢈⣿⡇⢸⣿⠃  ⠉⠁⢸⣿⣿⣿⡇ ⢠⣿⣯⣤⣤⣿⡷⢀⣿⡟⠁    ⢀⣤⣤⣶⣾⣿ ⣼⣿⠁ ⢸⣿⡇⢸⣿⣧⣤⣤⣿⡇⢰⣿⡏ ⢰⣿⡇ ⣾⣿",
    "⠘⣿⣧⣀⣴⣿⡏ ⢻⣿⣄⣠⣾⡿⠁⠸⣿⣄⣠⣾⡖ ⣿⡿⠁⢹⣿⡀⠈⢿⣧⣀⣴⣶⠄⣸⣿⠃     ⢺⣿⣄⣤⣿⡏ ⢻⣿⣤⣤⣾⣿ ⠘⣿⣦⣀⣴⡦ ⣼⣿  ⣼⣿ ⠠⣿⣇⡀",
    " ⠈⠉⠉⠉⠉⠁  ⠉⠉⠉⠉   ⠈⠉⠉⠁  ⠉⠁ ⠈⠉⠁  ⠉⠉⠉⠁ ⠉⠉       ⠉⠉⠁⠉⠁ ⣤⣍⣉⣡⣿⡇  ⠈⠉⠉⠉  ⠉⠉  ⠉⠉  ⠉⠉⠁",
    "                                                  ⠙⠛⠛⠛⠋",
];

const SUNSET_HEX: [&str; BANNER_HEIGHT] = [
    "#B28AFF", "#D981D5", "#FF78AA", "#FF8C95", "#FFA080", "#FFB46B",
];

fn row_colors(bg: Color) -> [Color; BANNER_HEIGHT] {
    let (r, g, b) = styles::color_to_rgb(bg);
    if 0.2126 * r + 0.7152 * g + 0.0722 * b > 0.5 {
        let mut grey = styles::ensure_contrast(lipgloss::color("#383838"), bg);
        let (grey_r, _, _) = styles::color_to_rgb(grey);
        // EnsureContrast can brighten against mid-tone backgrounds; keep the banner dark.
        if grey_r > 56.0 / 255.0 {
            grey = lipgloss::color("#151515");
        }
        return [grey; BANNER_HEIGHT];
    }
    let mut out = [Color::NoColor; BANNER_HEIGHT];
    for (y, hex) in SUNSET_HEX.iter().enumerate() {
        out[y] = styles::ensure_contrast(lipgloss::color(hex), bg);
    }
    out
}

/// Local shim for `tuibanner.Render()` (`pkg/tui/banner/render.go`).
pub fn render_default_banner() -> Vec<String> {
    let bg = styles::current().background;
    let colors = row_colors(bg);
    BANNER_LINES
        .iter()
        .zip(colors)
        .map(|(line, fg)| new_style().width(BANNER_WIDTH).foreground(fg).render(line))
        .collect()
}

/// `renderBanner` (`pkg/leantui/banner.go`).
pub fn render_banner(custom: Option<&[String]>) -> Vec<String> {
    match custom {
        None | Some([]) => render_default_banner(),
        Some(lines) => {
            let accent = st_accent();
            lines.iter().map(|line| accent.render(line)).collect()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::leantui::Model;
    use ruagent_tui::ansi::strip as strip_ansi;

    // TestDefaultBannerMatchesFullTUIStaticBanner
    #[test]
    fn default_banner_matches_full_tui_static_banner() {
        assert_eq!(render_default_banner(), render_banner(None));
        assert_eq!(render_default_banner(), render_banner(Some(&[])));
    }

    // TestCommitWelcomePadsBanner
    #[test]
    fn commit_welcome_pads_banner() {
        let mut m = Model::bare(80);
        m.commit_welcome();

        assert_eq!(m.screen.transcript.block_count(), 1);
        let lines = m.screen.transcript.block_lines(0, 80);
        assert!(lines.len() >= BANNER_TOP_PADDING + BANNER_LINES.len());

        for line in &lines[..BANNER_TOP_PADDING] {
            assert!(strip_ansi(line).is_empty());
        }

        let left_pad = " ".repeat(BANNER_LEFT_PADDING);
        let first_banner_line = strip_ansi(&lines[BANNER_TOP_PADDING]);
        assert!(first_banner_line.starts_with(&left_pad));
        assert_eq!(
            first_banner_line.trim_end_matches(' '),
            format!("{left_pad}{}", BANNER_LINES[0])
        );

        let help_line = strip_ansi(lines.last().unwrap());
        assert!(help_line.starts_with(&left_pad));
    }

    // TestCommitWelcomeSkipsHiddenBanner
    #[test]
    fn commit_welcome_skips_hidden_banner() {
        let mut m = Model::bare(80);
        m.hide_banner = true;
        m.commit_welcome();

        assert_eq!(m.screen.transcript.block_count(), 1);
        let lines = m.screen.transcript.block_lines(0, 80);
        for line in &lines {
            assert!(!strip_ansi(line).contains(BANNER_LINES[0]));
        }

        let help_line = strip_ansi(lines.last().unwrap());
        assert!(
            help_line.starts_with(&" ".repeat(BANNER_LEFT_PADDING)),
            "the help hint survives a hidden banner"
        );
    }

    // TestCommitWelcomeUsesConfiguredBanner
    #[test]
    fn commit_welcome_uses_configured_banner() {
        let custom = vec![
            "custom banner line one".to_string(),
            "custom banner line two".to_string(),
        ];
        let mut m = Model::bare(80);
        m.banner = Some(custom.clone());
        m.commit_welcome();

        assert_eq!(m.screen.transcript.block_count(), 1);
        let lines = m.screen.transcript.block_lines(0, 80);
        assert!(lines.len() >= BANNER_TOP_PADDING + custom.len());

        let left_pad = " ".repeat(BANNER_LEFT_PADDING);
        for (i, want) in custom.iter().enumerate() {
            assert_eq!(
                strip_ansi(&lines[BANNER_TOP_PADDING + i]),
                format!("{left_pad}{want}")
            );
        }
        assert_ne!(
            strip_ansi(&lines[BANNER_TOP_PADDING]),
            format!("{left_pad}{}", BANNER_LINES[0])
        );
    }
}
