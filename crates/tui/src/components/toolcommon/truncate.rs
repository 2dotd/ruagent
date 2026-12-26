//! Port of `pkg/tui/components/toolcommon/truncate.go`.

use crate::ansi;
use crate::lipgloss;
use crate::styles;

use super::runewidth::rune_width;

/// Go's `TruncateText`: truncates text to fit within `max_width`, adding
/// an ellipsis if needed. Uses a forward-scanning approach for O(n)
/// complexity instead of O(n²). Note: `lipgloss::width` returns the
/// maximum line width for multi-line strings.
pub fn truncate_text(text: &str, max_width: isize) -> String {
    if max_width <= 0 {
        return String::new();
    }

    // Fast path: check if text fits without truncation.
    if lipgloss::width(text) <= max_width as usize {
        return text.to_string();
    }

    if max_width == 1 {
        return "…".to_string();
    }

    let runes: Vec<char> = text.chars().collect();
    let end = take_runes_that_fit(&runes, 0, max_width - 1);
    let mut out: String = runes[..end].iter().collect();
    out.push('…');
    out
}

/// Go's `TruncateTextLeft`: truncates text from the left to fit within
/// `max_width`, keeping the tail and prepending an ellipsis when
/// truncation occurs. It mirrors [`truncate_text`]'s edge cases but is
/// the keep-the-tail counterpart: useful for model identifiers where the
/// informative suffix (e.g. "…sonnet-4-6") should survive. Wraps
/// [`ansi::truncate_left`] so ANSI escape sequences and wide characters
/// are handled correctly.
pub fn truncate_text_left(text: &str, max_width: isize) -> String {
    if max_width <= 0 {
        return String::new();
    }

    // Fast path: check if text fits without truncation.
    if lipgloss::width(text) <= max_width as usize {
        return text.to_string();
    }

    if max_width == 1 {
        return "…".to_string();
    }

    // Remove enough leading cells to leave room for the ellipsis prefix.
    // `max_width >= 2` and `lipgloss::width(text) > max_width` here, so
    // the subtraction cannot underflow.
    let mut cut = lipgloss::width(text) - max_width as usize + 1;
    let mut out = ansi::truncate_left(text, cut, "…");

    // Wide characters cannot be split, so cutting on a wide-char boundary
    // can leave the result one cell too wide; drop further graphemes
    // until it fits.
    while lipgloss::width(&out) > max_width as usize {
        cut += 1;
        out = ansi::truncate_left(text, cut, "…");
    }

    out
}

/// Go's `takeRunesThatFit`.
pub(crate) fn take_runes_that_fit(runes: &[char], start: usize, width: isize) -> usize {
    if width <= 0 {
        if start < runes.len() {
            return start + 1;
        }
        return start;
    }

    let width = width as usize;
    let mut end = start;
    let mut current_width = 0usize;
    while end < runes.len() {
        let w = rune_width(runes[end]);
        if current_width + w as usize > width {
            break;
        }
        current_width += w as usize;
        end += 1;
    }

    // Ensure progress.
    if end == start && start < runes.len() {
        end = start + 1;
    }

    end
}

/// Go's `wrapTextWithIndent`: wraps text where the first line has a
/// different available width. Subsequent lines are indented to align with
/// the tool name badge. If text starts with a newline, it's considered
/// pre-formatted and no indent is added. On wrapped lines, each visible
/// fragment of a URL is emitted inside an OSC 8 hyperlink to the full
/// URL, so a URL split across lines stays clickable everywhere.
pub(crate) fn wrap_text_with_indent(
    text: &str,
    first_line_width: isize,
    subsequent_line_width: isize,
) -> String {
    if first_line_width <= 0 || subsequent_line_width <= 0 {
        return text.to_string();
    }

    // Pre-formatted text (starts with newline) doesn't need additional
    // indentation.
    if text.starts_with('\n') {
        return text.to_string();
    }

    // Fast path: single line that fits in first line width
    if !text.contains('\n') && lipgloss::width(text) <= first_line_width as usize {
        return text.to_string();
    }

    let indent = " ".repeat(styles::current().tool_completed_icon.get_margin_left());
    let mut result = String::new();
    let mut is_first_line = true;

    for input_line in text.split('\n') {
        // Determine width and prefix for current line
        let mut width = subsequent_line_width;
        let mut prefix = indent.clone();
        if is_first_line {
            width = first_line_width;
            prefix = String::new();
            is_first_line = false;
        }

        // Empty line - just add newline + indent
        if input_line.is_empty() {
            if !result.is_empty() {
                result.push('\n');
            }
            result.push_str(&indent);
            continue;
        }

        // Line fits without wrapping
        if lipgloss::width(input_line) <= width as usize {
            if !result.is_empty() {
                result.push('\n');
            }
            result.push_str(&prefix);
            result.push_str(input_line);
            continue;
        }

        // Need to wrap this line
        let runes: Vec<char> = input_line.chars().collect();
        let url_spans = super::hyperlink::find_url_rune_spans(&runes);
        let mut start = 0;
        while start < runes.len() {
            // After first chunk, use subsequent width/indent
            if start > 0 {
                width = subsequent_line_width;
                prefix = indent.clone();
            }

            let end = take_runes_that_fit(&runes, start, width);

            if !result.is_empty() {
                result.push('\n');
            }
            result.push_str(&prefix);
            super::hyperlink::write_chunk_with_hyperlinks(&mut result, &runes, start, end, &url_spans);
            start = end;
        }
    }

    result
}

/// Go's `WrapLinesWords`: wraps text to fit within the given width,
/// preferring to break at word boundaries (spaces). If a single word
/// exceeds the width, it falls back to splitting at rune boundaries.
pub fn wrap_lines_words(text: &str, width: isize) -> Vec<String> {
    if width <= 0 {
        return text.split('\n').map(String::from).collect();
    }

    let width = width as usize;
    let mut lines: Vec<String> = Vec::new();
    for input_line in text.split('\n') {
        if lipgloss::width(input_line) <= width {
            lines.push(input_line.to_string());
            continue;
        }

        let mut current = String::new();
        let mut current_width = 0usize;
        let mut seen_word = false;

        for word in input_line.split_whitespace() {
            seen_word = true;
            let w_width = lipgloss::width(word);

            // Word itself exceeds width — split it at rune boundaries
            if w_width > width {
                if current_width > 0 {
                    lines.push(std::mem::take(&mut current));
                    current_width = 0;
                }
                let runes: Vec<char> = word.chars().collect();
                let mut start = 0;
                while start < runes.len() {
                    let end = take_runes_that_fit(&runes, start, width as isize);
                    lines.push(runes[start..end].iter().collect());
                    start = end;
                }
                continue;
            }

            let mut needed = w_width;
            if current_width > 0 {
                needed += 1; // space separator
            }

            if current_width + needed > width {
                lines.push(std::mem::take(&mut current));
                current_width = 0;
            }

            if current_width > 0 {
                current.push(' ');
                current_width += 1;
            }
            current.push_str(word);
            current_width += w_width;
        }

        if !seen_word {
            lines.push(input_line.to_string());
            continue;
        }
        if !current.is_empty() {
            lines.push(current);
        }
    }
    lines
}

/// Go's `WrapLines`: wraps text to fit within the given width. Each line
/// that exceeds the width is split at rune boundaries.
pub fn wrap_lines(text: &str, width: isize) -> Vec<String> {
    if width <= 0 {
        return text.split('\n').map(String::from).collect();
    }

    let width = width as usize;
    let mut lines: Vec<String> = Vec::new();
    for input_line in text.split('\n') {
        // Fast path: if line fits, add directly without rune conversion
        if lipgloss::width(input_line) <= width {
            lines.push(input_line.to_string());
            continue;
        }

        // Convert to runes once for the entire line.
        let runes: Vec<char> = input_line.chars().collect();
        let mut start = 0;

        while start < runes.len() {
            let end = take_runes_that_fit(&runes, start, width as isize);
            lines.push(runes[start..end].iter().collect());
            start = end;
        }
    }
    lines
}