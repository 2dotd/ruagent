//! Port of `docker-agent/pkg/tui/components/tab/tab.go`:
//! titled section with horizontal rule header.

use crate::lipgloss::{self, Position};
use crate::styles;

/// Renders a titled section flush: the blank space that separates consecutive
/// sections is owned by the caller (see sidebar section spacing).
pub fn render(title: &str, content: &str, width: usize) -> String {
    let st = styles::current();
    let style_title = &st.tab_title_style;
    let style_body = st.tab_style.clone();

    let header = lipgloss::place_horizontal(
        width,
        Position::Left,
        &style_title.clone().padding(&[0, 1, 0, 0]).render(title),
        "─",
        Some(style_title),
    );
    let body = styles::render_composite(
        &style_body.width(width).padding(&[0, 0, 0, 0]),
        content,
    );
    lipgloss::join_vertical(Position::TOP, &[&header, &body])
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ansi;

    #[test]
    fn render_includes_title_rule_and_content() {
        let _g = styles::test_lock();
        let out = ansi::strip(&render("Section", "body", 20));
        let lines: Vec<&str> = out.split('\n').collect();
        assert!(lines[0].starts_with("Section "));
        assert!(lines[0].contains('─'));
        assert!(lines[1..].iter().any(|l| l.contains("body")));
    }
}
