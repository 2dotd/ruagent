//! Port of `pkg/leantui/ui/render.go`: committed-scrollback line renderers.

use ruagent_tui::components::markdown::{new_renderer_without_copy_icon, FastRenderer, Renderer};
use ruagent_tui::lipgloss::{new_style, Style};
use ruagent_tui::styles;

use super::style::{st_reasoning, st_user_box, PROMPT_TEXT, PROMPT_WIDTH};
use super::text::{display_width, wrap_ansi};

pub(crate) const SEQ_PROMPT_START: &str = "\x1b]133;A;redraw=0\x07";
pub(crate) const SEQ_OUTPUT_START: &str = "\x1b]133;C\x07";

/// `RenderUserLines`: renders a submitted user message as committed
/// scrollback, echoing it with the same prompt marker used by the input box.
pub fn render_user_lines(text: &str, width: usize) -> Vec<String> {
    let width = width.max(1);
    let box_style = st_user_box(width);
    let inner_width = width.saturating_sub(box_style.get_horizontal_frame_size()).max(1);
    let text_style = new_style().foreground(styles::current().agent_badge_fg);
    let content = render_user_lines_with(
        text,
        inner_width,
        text_style.clone().bold(true),
        text_style,
    )
    .join("\n");
    let mut lines = split_rendered_lines(&styles::render_composite(&box_style, &content), width);
    if let Some(first) = lines.first_mut() {
        *first = format!("{SEQ_PROMPT_START}{first}{SEQ_OUTPUT_START}");
    }
    lines
}

/// `RenderUserLinesWith`: the shared prompt-marker + wrapped-text renderer
/// behind user messages, steering and follow-up echoes.
pub fn render_user_lines_with(
    text: &str,
    width: usize,
    prompt_style: Style,
    text_style: Style,
) -> Vec<String> {
    let text = text.trim_end_matches('\n');
    let wrapped = wrap_ansi(text, width.saturating_sub(PROMPT_WIDTH));
    let mut out = Vec::with_capacity(wrapped.len());
    for (i, line) in wrapped.iter().enumerate() {
        let prefix = if i > 0 {
            super::style::CONTINUATION.to_string()
        } else {
            prompt_style.render(PROMPT_TEXT)
        };
        out.push(format!("{prefix}{}", text_style.render(line)));
    }
    out
}

/// `RenderReasoningLines`: renders agent reasoning as dimmed italic text.
pub fn render_reasoning_lines(text: &str, width: usize) -> Vec<String> {
    let text = text.trim();
    if text.is_empty() {
        return Vec::new();
    }
    let style = st_reasoning();
    let mut out = Vec::new();
    for line in wrap_ansi(text, width.saturating_sub(2)) {
        out.push(format!("  {}", style.render(&line)));
    }
    out
}

/// `RenderAssistantLines`: renders an assistant message as markdown. Each
/// returned line is guaranteed to fit within `width` so the differential
/// renderer's row accounting stays correct.
pub fn render_assistant_lines(text: &str, width: usize) -> Vec<String> {
    let renderer = new_renderer_without_copy_icon(width);
    render_with(&renderer, text, width)
}

/// `renderTransformedLines`: renders display-transformer output, keeping
/// the transformer's SGR styling. Used by the transcript (blocked pending
/// the `pkg/tools` port); kept `pub(crate)` for that landing.
#[allow(dead_code)]
pub(crate) fn render_transformed_lines(text: &str, width: usize) -> Vec<String> {
    let renderer = FastRenderer::new(width).hide_copy_icon().allow_sgr();
    render_with(&renderer, text, width)
}

/// `renderAssistantLines`: the shared body behind the two public entry
/// points.
///
/// Deviation: Go checks the renderer error and falls back to `WrapANSI`;
/// the Rust markdown renderer is infallible (`Renderer::render` returns
/// `String`), so the fallback path does not exist here.
fn render_with(renderer: &dyn Renderer, text: &str, width: usize) -> Vec<String> {
    let text = text.trim_end_matches('\n');
    if text.trim().is_empty() {
        return Vec::new();
    }

    // No copy icon: leantui does not hit-test clicks on code blocks.
    let rendered = renderer.render(text);

    let mut out = Vec::new();
    for line in rendered.trim_matches('\n').split('\n') {
        if display_width(line) > width {
            out.extend(wrap_ansi(line, width));
        } else {
            out.push(line.to_string());
        }
    }
    out
}

/// `RenderNoticeLines`: renders a prefixed notice, wrapping the text under
/// the prefix and indenting continuation rows to the prefix width.
pub fn render_notice_lines(prefix: &str, text: &str, width: usize, style: Style) -> Vec<String> {
    let wrapped = wrap_ansi(text, width.saturating_sub(display_width(prefix)));
    let mut out = Vec::with_capacity(wrapped.len());
    for (i, line) in wrapped.iter().enumerate() {
        let p = if i > 0 {
            " ".repeat(display_width(prefix))
        } else {
            prefix.to_string()
        };
        out.push(style.render(&format!("{p}{line}")));
    }
    out
}

/// `splitRenderedLines` (defined in `tool.go`, which is blocked pending the
/// `pkg/tools` port): splits rendered output into rows no wider than
/// `width`, hard-wrapping the over-wide ones. Private here until `tool.go`
/// lands, then this collapses to a call into that module.
fn split_rendered_lines(rendered: &str, width: usize) -> Vec<String> {
    let width = width.max(1);
    let rendered = rendered.trim_end_matches('\n');
    if rendered.is_empty() {
        return Vec::new();
    }

    let mut out = Vec::new();
    for line in rendered.split('\n') {
        if display_width(line) > width {
            out.extend(wrap_ansi(line, width));
        } else {
            out.push(line.to_string());
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::style::st_tool_box;
    use ruagent_tui::ansi;

    // TestRenderUserLinesMarksPromptStart
    #[test]
    fn render_user_lines_marks_prompt_start() {
        let lines = render_user_lines("jump back here", 24);
        assert!(!lines.is_empty());
        assert!(lines[0].starts_with(SEQ_PROMPT_START));
        assert!(lines[0].ends_with(SEQ_OUTPUT_START));
        let joined = lines.concat();
        assert_eq!(1, joined.matches(SEQ_PROMPT_START).count());
        assert_eq!(1, joined.matches(SEQ_OUTPUT_START).count());
        assert_eq!(24, display_width(&lines[0]));
    }

    // TestRenderUserLinesUsesDistinctFullWidthBackground
    #[test]
    fn render_user_lines_uses_distinct_full_width_background() {
        const WIDTH: usize = 24;
        let lines = render_user_lines("make this visible", WIDTH);
        assert!(!lines.is_empty());
        for line in &lines {
            assert_eq!(WIDTH, display_width(line));
        }

        let style = st_user_box(WIDTH);
        assert_eq!(styles::current().moby_blue, style.get_background());
        assert_ne!(st_tool_box(WIDTH).get_background(), style.get_background());
    }

    // TestRenderUserLinesWrapsInsideBackgroundPadding
    #[test]
    fn render_user_lines_wraps_inside_background_padding() {
        const WIDTH: usize = 12;
        let lines = render_user_lines("a user message that wraps", WIDTH);
        assert!(lines.len() > 1);
        for line in &lines {
            assert!(display_width(line) <= WIDTH);
        }
    }

    // TestRenderAssistantLinesRendersMermaidInline (mermaid_test.go)
    #[test]
    fn render_assistant_lines_renders_mermaid_inline() {
        let lines = render_assistant_lines(
            "Before\n\n```mermaid\nflowchart LR\nA[Plan] --> B[Execute]\n```\n\nAfter",
            48,
        );
        let plain = ansi::strip(&lines.join("\n"));
        assert!(plain.contains("Plan"));
        assert!(plain.contains("Execute"));
        assert!(plain.contains('▶'));
        assert!(!plain.contains("flowchart LR"));
        assert!(plain.contains("Before"));
        assert!(plain.contains("After"));
    }
}
