//! Port of `pkg/leantui/ui/settings.go`: the inline settings panel shown in
//! place of the editor.
//!
//! Deviation: Go's `Selected` is an `int` (negative only before the first
//! navigation); the Rust port uses `usize`. `ConfirmYOLO` is stored for the
//! root controller / screen assembly (both blocked) and unused here, as in
//! Go.

use ruagent_tui::lipgloss::Style;

use super::style::{st_bold, st_muted, st_primary};
use super::text::truncate;

pub struct SettingRow {
    pub label: String,
    pub value: String,
}

pub struct SettingsModel {
    pub rows: Vec<SettingRow>,
    pub selected: usize,
    pub confirm_yolo: bool,
}

impl SettingsModel {
    /// `Render`: one styled string per row — header, each setting, and the
    /// key hints — all truncated to `width` cells.
    pub fn render(&self, width: usize) -> Vec<String> {
        let mut lines = vec![truncate(&st_bold().render("Settings"), width)];
        for (i, row) in self.rows.iter().enumerate() {
            let (prefix, style): (&str, Style) = if i == self.selected {
                ("› ", st_primary())
            } else {
                ("  ", st_muted())
            };
            lines.push(truncate(
                &style.render(&format!("{prefix}{}: {}", row.label, row.value)),
                width,
            ));
        }

        lines.push(truncate(
            &st_muted().render("↑/↓ navigate · ←/→/space change · Enter save · Esc cancel"),
            width,
        ));
        lines
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ruagent_tui::ansi;

    // No Go test file exists for settings.go; this covers the edge paths
    // (row count, selection marker, truncation).
    #[test]
    fn settings_render_marks_selection_and_truncates() {
        let model = SettingsModel {
            rows: vec![
                SettingRow {
                    label: "Theme".into(),
                    value: "dark".into(),
                },
                SettingRow {
                    label: "YOLO".into(),
                    value: "off".into(),
                },
            ],
            selected: 1,
            confirm_yolo: false,
        };
        let lines = model.render(40);
        // header + 2 rows + hint
        assert_eq!(3 + 1, lines.len());
        assert!(ansi::strip(&lines[0]).contains("Settings"));

        let selected = ansi::strip(&lines[2]);
        assert!(selected.starts_with('›'));
        assert!(selected.contains("YOLO: off"));
        let other = ansi::strip(&lines[1]);
        assert!(other.starts_with("  Theme: dark"));

        for line in &lines {
            assert!(super::super::text::display_width(line) <= 40);
        }

        // Narrow width truncates every row.
        for line in &model.render(10) {
            assert!(super::super::text::display_width(line) <= 10);
        }
    }
}