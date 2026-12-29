//! Port of `clipboard.go`: border/affordance stripping and clipboard copy helpers.

use std::time::Duration;

use crate::ansi;
use crate::clipboard as system_clipboard;
use crate::components::markdown;
use crate::components::notification;
use crate::tea::{self, Cmd};
use crate::types;

use super::lineutil::line_graphemes;
use super::selection::DebouncedCopyMsg;
use super::Model;

#[cfg(test)]
pub(crate) fn set_clipboard_writer_for_test(
    f: impl Fn(&str) -> Result<(), String> + Send + Sync + 'static,
) -> system_clipboard::RestoreWriter {
    system_clipboard::set_writer_for_test(f)
}

pub(crate) fn box_drawing_char(r: char) -> bool {
    matches!(
        r,
        '┃' | '━'
            | '┏'
            | '┓'
            | '┗'
            | '┛'
            | '│'
            | '─'
            | '┌'
            | '┐'
            | '└'
            | '┘'
            | '║'
            | '═'
            | '╔'
            | '╗'
            | '╚'
            | '╝'
            | '╭'
            | '╮'
            | '╯'
            | '╰'
            | '█'
            | '▀'
            | '▄'
            | '┣'
            | '┫'
            | '┳'
            | '┻'
            | '╋'
            | '├'
            | '┤'
            | '┬'
            | '┴'
            | '┼'
            | '╠'
            | '╣'
            | '╦'
            | '╩'
            | '╬'
    )
}

pub(crate) fn strip_border_chars(s: &str) -> String {
    s.chars().filter(|&r| !box_drawing_char(r)).collect()
}

fn ui_affordance_lines() -> [&'static str; 6] {
    [
        types::MESSAGE_COPY_LABEL,
        markdown::CODE_BLOCK_COPY_ICON,
        types::USER_MESSAGE_EDIT_LABEL,
        // Editable user messages render both labels on one action row.
        "✎ edit  ⎘ copy",
        types::ERROR_RETRY_LABEL,
        "[-] collapse",
    ]
}

pub(crate) fn is_ui_affordance_line(trimmed: &str) -> bool {
    if trimmed.is_empty() {
        return false;
    }
    if ui_affordance_lines().contains(&trimmed) {
        return true;
    }
    trimmed.starts_with("[+] expand ") && trimmed.ends_with(" more lines")
}

impl Model {
    pub(crate) fn extract_selected_text(&mut self) -> String {
        if !self.selection.has_range() {
            return String::new();
        }
        self.update_scroll_state();
        let (start_line, start_col, mut end_line, end_col) = self.selection.normalized();
        if start_line >= self.total_height {
            return String::new();
        }
        if end_line >= self.total_height {
            end_line = self.total_height - 1;
        }
        let mut selected = Vec::new();
        for i in start_line..=end_line.min(self.total_height.saturating_sub(1)) {
            let plain_line = ansi::strip(&self.rendered_line(i as isize));
            let mut from = 0;
            let mut to = ansi::string_width(&plain_line);
            if i == start_line {
                from = start_col;
            }
            if i == end_line {
                to = end_col;
            }
            let mut text = String::new();
            for cluster in line_graphemes(&plain_line) {
                if cluster.end_col > from && cluster.start_col < to {
                    text.push_str(&cluster.text);
                }
            }
            let line_text = strip_border_chars(&text);
            let line_text = line_text.trim_end_matches([' ', '\t']).to_string();
            if is_ui_affordance_line(line_text.trim()) {
                continue;
            }
            selected.push(line_text);
        }
        clean_selected_lines(&selected)
    }

    pub(crate) fn copy_selection_to_clipboard(&mut self) -> Cmd {
        if !self.selection.active {
            return Cmd::none();
        }
        let selected_text = self.extract_selected_text();
        if selected_text.is_empty() {
            return Cmd::none();
        }
        copy_text_to_clipboard(&selected_text)
    }

    pub(crate) fn copy_selected_message_to_clipboard(&self) -> Cmd {
        if self.selected_message_index < 0
            || self.selected_message_index as usize >= self.messages.len()
        {
            return Cmd::none();
        }
        let content = super::common::lock_msg(&self.messages[self.selected_message_index as usize])
            .content
            .clone();
        if content.is_empty() {
            return Cmd::none();
        }
        copy_text_to_clipboard(&content)
    }

    pub(crate) fn schedule_debounced_copy(&mut self) -> Cmd {
        self.selection.pending_copy_id += 1;
        let copy_id = self.selection.pending_copy_id;
        tea::tick(Duration::from_millis(400), move |_| {
            tea::msg(DebouncedCopyMsg { click_id: copy_id })
        })
    }

    pub(crate) fn handle_debounced_copy(&mut self, msg: DebouncedCopyMsg) -> Cmd {
        if msg.click_id == self.selection.pending_copy_id {
            return self.copy_selection_to_clipboard();
        }
        Cmd::none()
    }
}

pub(crate) fn clean_selected_lines(lines: &[String]) -> String {
    let mut start = 0;
    let mut end = lines.len();
    while start < end && lines[start].is_empty() {
        start += 1;
    }
    while end > start && lines[end - 1].is_empty() {
        end -= 1;
    }
    let lines = &lines[start..end];
    if lines.is_empty() {
        return String::new();
    }
    let mut indent: Option<usize> = None;
    for line in lines {
        if line.is_empty() {
            continue;
        }
        let n = line.len() - line.trim_start_matches(' ').len();
        indent = Some(match indent {
            Some(cur) => cur.min(n),
            None => n,
        });
    }
    let indent = indent.unwrap_or(0);
    if indent == 0 {
        return lines.join("\n");
    }
    lines
        .iter()
        .map(|line| {
            if line.is_empty() {
                String::new()
            } else {
                line[indent..].to_string()
            }
        })
        .collect::<Vec<_>>()
        .join("\n")
}

pub fn copy_text_to_clipboard(text: &str) -> Cmd {
    tea::sequence(vec![
        copy_text_to_clipboard_silent(text),
        notification::success_cmd("Text copied to clipboard."),
    ])
}

pub(crate) fn copy_text_to_clipboard_silent(text: &str) -> Cmd {
    let text = text.to_string();
    Cmd::from_fn(move || {
        let _ = system_clipboard::write(&text);
        None
    })
}
