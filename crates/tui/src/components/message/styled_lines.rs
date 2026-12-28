//! Port of `docker-agent/pkg/tui/components/message/styled_lines.go`.

use crate::ansi;
use crate::lipgloss::{self, Color, Position, Style};

pub(crate) fn styled_assistant_lines(style: &Style, width: usize, content: &str) -> Vec<String> {
    if content.is_empty() {
        return Vec::new();
    }
    if width < 4 || content.contains('\t') || !plain_assistant_frame(style) {
        let rendered = style.clone().width(width).render(content);
        return rendered
            .strip_suffix('\n')
            .unwrap_or(&rendered)
            .split('\n')
            .map(String::from)
            .collect();
    }

    let text_style = match style.get_foreground() {
        Color::NoColor => lipgloss::new_style(),
        fg => lipgloss::new_style().foreground(fg),
    };
    let border_style = match style.get_border_foreground() {
        Color::NoColor => lipgloss::new_style(),
        fg => lipgloss::new_style().foreground(fg),
    };
    let border_char = border_style.render(" ");

    let normalized = content.replace("\r\n", "\n");
    let wrapped = lipgloss::wrap(&normalized, width - 3, "");
    let mut lines: Vec<String> = wrapped.split('\n').map(String::from).collect();
    let mut widths = vec![0usize; lines.len()];
    let mut widest = width - 1;
    for (i, line) in lines.iter_mut().enumerate() {
        let styled = if matches!(style.get_foreground(), Color::NoColor) {
            format!(" {line} ")
        } else {
            format!(" {} ", text_style.render(line))
        };
        widths[i] = ansi::string_width(&styled);
        widest = widest.max(widths[i]);
        *line = styled;
    }
    let padding = " ".repeat(widest);
    for (i, line) in lines.iter_mut().enumerate() {
        let pad = &padding[..widest - widths[i]];
        *line = format!("{border_char}{line}{pad}");
    }
    lines
}

pub(crate) fn plain_assistant_frame(s: &Style) -> bool {
    let pad = s.get_padding();
    let margin = s.get_margin();
    let border_style_ok = s
        .get_border_style()
        .map(|b| *b == lipgloss::hidden_border())
        .unwrap_or(false);
    matches!(s.get_background(), Color::NoColor)
        && matches!(s.get_align_horizontal(), Position::Left)
        && pad[0] == 0
        && pad[2] == 0
        && pad[3] == 1
        && pad[1] == 1
        && margin == [0, 0, 0, 0]
        && border_style_ok
        && s.get_border_left_size() == 1
        && s.get_border_top_size() == 0
        && s.get_border_bottom_size() == 0
        && s.get_border_right_size() == 0
}
