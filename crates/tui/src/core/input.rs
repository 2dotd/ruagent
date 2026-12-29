//! Port of `docker-agent/pkg/tui/core/input/input.go` (subset needed by
//! `sidebar`'s inline title editor).

use std::sync::Arc;

use unicode_segmentation::UnicodeSegmentation;
use unicode_width::{UnicodeWidthChar, UnicodeWidthStr};

use crate::styles::{self, InputStyles};
use crate::tea::{
    Cmd, KeyMod, KeyPressMsg, Msg, PasteMsg, KEY_BACKSPACE, KEY_DELETE, KEY_DOWN, KEY_END,
    KEY_ENTER, KEY_HOME, KEY_LEFT, KEY_RIGHT, KEY_UP,
};

/// How `Text` echoes its value (`textinput.EchoMode`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum EchoMode {
    #[default]
    Normal,
    Password,
    None,
}

/// Single-line text input (`input.Text`).
#[derive(Clone, Default)]
pub struct Text {
    value: String,
    cursor: usize,
    pub placeholder: String,
    pub char_limit: usize,
    pub prompt: String,
    pub width: usize,
    pub echo_mode: EchoMode,
    focused: bool,
    virtual_cursor: bool,
    on_change: Option<Arc<dyn Fn() + Send + Sync>>,
    styles: InputStyles,
    styles_configured: bool,
}

impl std::fmt::Debug for Text {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Text")
            .field("value", &self.value)
            .field("cursor", &self.cursor)
            .field("focused", &self.focused)
            .finish()
    }
}

impl Text {
    pub fn new_text() -> Self {
        Self::default()
    }

    pub fn value(&self) -> &str {
        &self.value
    }

    pub fn set_value(&mut self, value: impl Into<String>) {
        let mut s = value.into();
        if self.char_limit > 0 && s.chars().count() > self.char_limit {
            s = s.chars().take(self.char_limit).collect();
        }
        self.value = s;
        self.cursor = self.value.chars().count();
        self.notify_change();
    }

    pub fn cursor_end(&mut self) {
        self.cursor = self.value.chars().count();
    }

    pub fn position(&self) -> usize {
        self.cursor
    }

    pub fn set_cursor(&mut self, pos: usize) {
        self.cursor = pos.min(self.value.chars().count());
    }

    pub fn focus(&mut self) -> Cmd {
        self.focused = true;
        self.virtual_cursor = true;
        Cmd::none()
    }

    pub fn blur(&mut self) {
        self.focused = false;
        self.virtual_cursor = false;
    }

    pub fn focused(&self) -> bool {
        self.focused
    }

    pub fn virtual_cursor(&self) -> bool {
        self.virtual_cursor
    }

    pub fn set_virtual_cursor(&mut self, enabled: bool) {
        if self.virtual_cursor != enabled {
            self.virtual_cursor = enabled;
            self.notify_change();
        }
    }

    pub fn set_styles(&mut self, styles: InputStyles) {
        self.styles = styles;
        self.styles_configured = true;
    }

    pub fn styles(&self) -> InputStyles {
        self.styles.clone()
    }

    pub fn set_width(&mut self, width: usize) {
        self.width = width;
    }

    pub fn on_cursor_change<F>(&mut self, f: F)
    where
        F: Fn() + Send + Sync + 'static,
    {
        self.on_change = Some(Arc::new(f));
    }

    fn notify_change(&self) {
        if let Some(cb) = &self.on_change {
            cb();
        }
    }

    pub fn update(&mut self, msg: &Msg) -> Cmd {
        if !self.focused {
            return Cmd::none();
        }
        if let Some(paste) = msg.downcast_ref::<PasteMsg>() {
            self.insert_str(&paste.content);
            return Cmd::none();
        }
        let Some(k) = msg.downcast_ref::<KeyPressMsg>() else {
            return Cmd::none();
        };
        let code = k.0.code;
        if code == KEY_BACKSPACE || (code == 'h' as u32 && k.0.modifiers.contains(KeyMod::CTRL)) {
            if self.cursor > 0 {
                let mut chars: Vec<char> = self.value.chars().collect();
                chars.remove(self.cursor - 1);
                self.value = chars.into_iter().collect();
                self.cursor -= 1;
            }
        } else if code == 'u' as u32 && k.0.modifiers.contains(KeyMod::CTRL) {
            if self.cursor > 0 {
                let chars: Vec<char> = self.value.chars().collect();
                self.value = chars[self.cursor..].iter().collect();
                self.cursor = 0;
            }
        } else if code == KEY_DELETE {
            let mut chars: Vec<char> = self.value.chars().collect();
            if self.cursor < chars.len() {
                chars.remove(self.cursor);
                self.value = chars.into_iter().collect();
            }
        } else if code == KEY_LEFT {
            self.cursor = self.cursor.saturating_sub(1);
        } else if code == KEY_RIGHT {
            let len = self.value.chars().count();
            if self.cursor < len {
                self.cursor += 1;
            }
        } else if code == KEY_HOME {
            self.cursor = 0;
        } else if code == KEY_END {
            self.cursor = self.value.chars().count();
        } else if !k.0.text.is_empty() {
            self.insert_str(&k.0.text);
        }
        Cmd::none()
    }

    fn insert_str(&mut self, text: &str) {
        let mut chars: Vec<char> = self.value.chars().collect();
        for ch in text.chars() {
            if self.char_limit > 0 && chars.len() >= self.char_limit {
                break;
            }
            chars.insert(self.cursor, ch);
            self.cursor += 1;
        }
        self.value = chars.into_iter().collect();
    }

    fn echo_transform(&self, value: &str) -> String {
        match self.echo_mode {
            EchoMode::Normal => value.to_string(),
            EchoMode::Password => "*".repeat(UnicodeWidthStr::width(value)),
            EchoMode::None => String::new(),
        }
    }

    pub fn view(&self) -> String {
        if self.styles_configured {
            return self.view_styled();
        }
        if self.value.is_empty() && !self.focused {
            return format!("{}{}", self.prompt, self.placeholder);
        }
        if !self.focused || !self.virtual_cursor {
            return format!("{}{}", self.prompt, self.echo_transform(&self.value));
        }
        let chars: Vec<char> = self.value.chars().collect();
        let cursor = self.cursor.min(chars.len());
        let before: String = self.echo_transform(&chars[..cursor].iter().collect::<String>());
        let (cur, after) = if cursor < chars.len() {
            (
                self.echo_transform(&chars[cursor].to_string()),
                self.echo_transform(&chars[cursor + 1..].iter().collect::<String>()),
            )
        } else {
            (" ".to_string(), String::new())
        };
        format!("{}{before}\x1b[7m{cur}\x1b[0m{after}", self.prompt)
    }

    fn view_styled(&self) -> String {
        let state = if self.focused {
            &self.styles.focused
        } else {
            &self.styles.blurred
        };
        let prompt = if self.prompt.is_empty() {
            String::new()
        } else {
            state.base.render(&self.prompt)
        };
        let raw_chars: Vec<char> = self.value.chars().collect();
        let chars: Vec<String> = raw_chars
            .iter()
            .map(|ch| match self.echo_mode {
                EchoMode::Normal => ch.to_string(),
                EchoMode::Password => "*".repeat(UnicodeWidthChar::width(*ch).unwrap_or(0)),
                EchoMode::None => String::new(),
            })
            .collect();
        let cursor = self.cursor.min(raw_chars.len());
        let show_cursor = self.focused && self.virtual_cursor;
        let limit = self.width;

        if raw_chars.is_empty() {
            if !self.focused {
                return format!("{prompt}{}", state.placeholder.render(&self.placeholder));
            }
            if self.placeholder.is_empty() {
                if show_cursor {
                    return format!(
                        "{prompt}{}",
                        self.cursor_style(state.base.clone()).render(" ")
                    );
                }
                return prompt;
            }
            if !show_cursor {
                return format!("{prompt}{}", state.placeholder.render(&self.placeholder));
            }
            let mut iter = self.placeholder.chars();
            let first = iter.next().unwrap_or(' ');
            let rest: String = iter.collect();
            let cur = self
                .cursor_style(state.base.clone())
                .render(&first.to_string());
            let tail = if rest.is_empty() {
                String::new()
            } else {
                state.placeholder.render(&rest)
            };
            return format!("{prompt}{cur}{tail}");
        }

        let widths: Vec<usize> = chars
            .iter()
            .map(|s| UnicodeWidthStr::width(s.as_str()))
            .collect();
        let cursor_width = if show_cursor {
            widths.get(cursor).copied().unwrap_or(1).max(1)
        } else {
            0
        };

        let mut start = 0;
        if limit > 0 && show_cursor {
            while start < cursor {
                let before: usize = widths[start..cursor].iter().sum();
                if before + cursor_width <= limit {
                    break;
                }
                start += 1;
            }
        }

        let mut remaining = if limit > 0 { limit } else { usize::MAX };
        let mut before = String::new();
        for (i, ch) in chars.iter().enumerate().take(cursor).skip(start) {
            if widths[i] > remaining {
                break;
            }
            before.push_str(ch);
            remaining -= widths[i];
        }

        if !show_cursor {
            let mut rendered = state.base.render(&before);
            for (i, ch) in chars.iter().enumerate().skip(cursor) {
                if widths[i] > remaining {
                    break;
                }
                remaining -= widths[i];
                rendered.push_str(&state.base.render(ch));
            }
            if start > 0 && before.is_empty() {
                rendered = String::new();
            }
            return format!("{prompt}{rendered}");
        }

        if cursor_width > remaining {
            return format!("{prompt}{}", state.base.render(&before));
        }
        remaining = remaining.saturating_sub(cursor_width);
        let cursor_char = chars
            .get(cursor)
            .cloned()
            .unwrap_or_else(|| " ".to_string());
        let cur = self.cursor_style(state.base.clone()).render(&cursor_char);
        let mut after = String::new();
        for (i, ch) in chars.iter().enumerate().skip(cursor + 1) {
            if widths[i] > remaining {
                break;
            }
            remaining -= widths[i];
            after.push_str(ch);
        }
        let before_rendered = if before.is_empty() {
            String::new()
        } else {
            state.base.render(&before)
        };
        let after_rendered = if after.is_empty() {
            String::new()
        } else {
            state.base.render(&after)
        };
        format!("{prompt}{before_rendered}{cur}{after_rendered}")
    }

    fn cursor_style(&self, base: crate::lipgloss::Style) -> crate::lipgloss::Style {
        base.reverse(true).foreground(self.styles.cursor_color)
    }
}

/// Logical cursor position in [`Area`] (`textarea.Position`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Position {
    pub row: usize,
    pub col: usize,
}

/// Soft-wrapped line metadata for [`Area`] (`textarea.LineInfo`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct LineInfo {
    pub row_offset: usize,
    pub column_offset: usize,
    pub start_column: usize,
    pub char_offset: usize,
}

/// Multi-line text input (`input.Area` wrapping `bubbles/textarea`).
#[derive(Clone)]
pub struct Area {
    lines: Vec<String>,
    row: usize,
    col: usize,
    scroll_y_offset: usize,
    width: usize,
    height: usize,
    pub max_width: usize,
    pub max_height: usize,
    pub dynamic_height: bool,
    pub prompt: String,
    pub placeholder: String,
    pub char_limit: isize,
    pub show_line_numbers: bool,
    pub insert_newline_enabled: bool,
    pub styles: InputStyles,
    focused: bool,
    virtual_cursor: bool,
    selection: Option<(Position, Position)>,
    on_change: Option<Arc<dyn Fn() + Send + Sync>>,
}

impl Default for Area {
    fn default() -> Self {
        Self::new_area()
    }
}

impl std::fmt::Debug for Area {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Area")
            .field("lines", &self.lines)
            .field("row", &self.row)
            .field("col", &self.col)
            .field("width", &self.width)
            .field("height", &self.height)
            .field("focused", &self.focused)
            .finish()
    }
}

impl Area {
    pub fn new_area() -> Self {
        Self {
            lines: vec![String::new()],
            row: 0,
            col: 0,
            scroll_y_offset: 0,
            width: 50,
            height: 6,
            max_width: 0,
            max_height: 0,
            dynamic_height: false,
            prompt: String::new(),
            placeholder: String::new(),
            char_limit: -1,
            show_line_numbers: false,
            insert_newline_enabled: true,
            styles: styles::current().input_style.clone(),
            focused: false,
            virtual_cursor: false,
            selection: None,
            on_change: None,
        }
    }

    pub fn value(&self) -> String {
        self.lines.join("\n")
    }

    pub fn set_value(&mut self, value: &str) {
        let normalized = value.replace("\r\n", "\n").replace('\r', "\n");
        let mut lines: Vec<String> = normalized.split('\n').map(String::from).collect();
        if lines.is_empty() {
            lines.push(String::new());
        }
        self.lines = lines;
        self.row = self.lines.len().saturating_sub(1);
        self.col = self.lines[self.row].chars().count();
        self.selection = None;
        self.ensure_cursor_visible();
        self.notify_change();
    }

    pub fn reset(&mut self) {
        self.lines = vec![String::new()];
        self.row = 0;
        self.col = 0;
        self.scroll_y_offset = 0;
        self.selection = None;
        self.notify_change();
    }

    pub fn insert_string(&mut self, s: &str) {
        if s.is_empty() {
            return;
        }
        self.delete_selection();
        let normalized = s.replace("\r\n", "\n").replace('\r', "\n");
        let parts: Vec<&str> = normalized.split('\n').collect();
        let cur = &self.lines[self.row];
        let chars: Vec<char> = cur.chars().collect();
        let before: String = chars[..self.col.min(chars.len())].iter().collect();
        let after: String = chars[self.col.min(chars.len())..].iter().collect();

        if parts.len() == 1 {
            self.lines[self.row] = format!("{before}{}{after}", parts[0]);
            self.col += parts[0].chars().count();
        } else {
            let mut new_lines = Vec::with_capacity(self.lines.len() + parts.len() - 1);
            new_lines.extend_from_slice(&self.lines[..self.row]);
            new_lines.push(format!("{before}{}", parts[0]));
            for mid in &parts[1..parts.len() - 1] {
                new_lines.push((*mid).to_string());
            }
            let last_part = parts[parts.len() - 1];
            new_lines.push(format!("{last_part}{after}"));
            new_lines.extend_from_slice(&self.lines[self.row + 1..]);
            self.lines = new_lines;
            self.row += parts.len() - 1;
            self.col = last_part.chars().count();
        }
        self.ensure_cursor_visible();
        self.notify_change();
    }

    pub fn line(&self) -> usize {
        self.row
    }

    pub fn column(&self) -> usize {
        self.col
    }

    pub fn line_count(&self) -> usize {
        self.lines.len()
    }

    pub fn scroll_y_offset(&self) -> usize {
        self.scroll_y_offset
    }

    pub fn width(&self) -> usize {
        self.width
    }

    pub fn set_width(&mut self, width: usize) {
        self.width = width;
        self.ensure_cursor_visible();
    }

    pub fn height(&self) -> usize {
        if self.dynamic_height {
            self.wrapped_rows().len().max(1)
        } else {
            self.height
        }
    }

    pub fn set_height(&mut self, height: usize) {
        self.height = height.max(1);
        self.ensure_cursor_visible();
    }

    pub fn focus(&mut self) -> Cmd {
        self.focused = true;
        self.virtual_cursor = true;
        Cmd::none()
    }

    pub fn blur(&mut self) {
        self.focused = false;
        self.virtual_cursor = false;
    }

    pub fn focused(&self) -> bool {
        self.focused
    }

    pub fn virtual_cursor(&self) -> bool {
        self.virtual_cursor
    }

    pub fn set_virtual_cursor(&mut self, enabled: bool) {
        if self.virtual_cursor != enabled {
            self.virtual_cursor = enabled;
            self.notify_change();
        }
    }

    pub fn wake_cursor(&mut self) {
        if self.focused {
            self.set_virtual_cursor(true);
        }
    }

    pub fn on_cursor_change<F>(&mut self, f: F)
    where
        F: Fn() + Send + Sync + 'static,
    {
        self.on_change = Some(Arc::new(f));
    }

    pub fn set_styles(&mut self, styles: InputStyles) {
        self.styles = styles;
    }

    pub fn has_selection(&self) -> bool {
        self.selection.is_some()
    }

    pub fn selection(&self) -> Option<(Position, Position)> {
        self.selection
    }

    /// Returns the whitespace-delimited word containing/preceding the cursor (`textarea.Word`).
    pub fn word(&self) -> String {
        let line = &self.lines[self.row];
        let chars: Vec<char> = line.chars().collect();
        let pos = self.col.min(chars.len());
        let mut start = pos;
        while start > 0 && !chars[start - 1].is_whitespace() {
            start -= 1;
        }
        let mut end = pos;
        while end < chars.len() && !chars[end].is_whitespace() {
            end += 1;
        }
        chars[start..end].iter().collect()
    }

    /// Returns soft-wrapped line metadata at the cursor (`textarea.LineInfo`).
    pub fn line_info(&self) -> LineInfo {
        let rows = self.wrapped_rows();
        let mut row_offset = 0usize;
        let mut start_column = 0usize;
        let mut column_offset = 0usize;
        let mut seen_for_line = 0usize;
        for (line_idx, start_char, text) in &rows {
            if *line_idx != self.row {
                continue;
            }
            if *start_char <= self.col {
                row_offset = seen_for_line;
                start_column = *start_char;
                let local_chars: String = text
                    .chars()
                    .take(self.col.saturating_sub(*start_char))
                    .collect();
                column_offset = local_chars.width();
            }
            seen_for_line += 1;
        }
        LineInfo {
            row_offset,
            column_offset,
            start_column,
            char_offset: self.col.saturating_sub(start_column),
        }
    }

    pub fn clear_selection(&mut self) {
        self.selection = None;
    }

    pub fn delete_selection(&mut self) {
        let Some((a, b)) = self.selection.take() else {
            return;
        };
        let (start, end) = if (a.row, a.col) <= (b.row, b.col) {
            (a, b)
        } else {
            (b, a)
        };
        if start == end {
            return;
        }
        let start_chars: Vec<char> = self.lines[start.row].chars().collect();
        let end_chars: Vec<char> = self.lines[end.row].chars().collect();
        let before: String = start_chars[..start.col.min(start_chars.len())]
            .iter()
            .collect();
        let after: String = end_chars[end.col.min(end_chars.len())..].iter().collect();
        let mut new_lines = Vec::new();
        new_lines.extend_from_slice(&self.lines[..start.row]);
        new_lines.push(format!("{before}{after}"));
        new_lines.extend_from_slice(&self.lines[end.row + 1..]);
        self.lines = new_lines;
        self.row = start.row;
        self.col = start.col;
        self.ensure_cursor_visible();
    }

    pub fn move_to_begin(&mut self) {
        self.row = 0;
        self.col = 0;
        self.selection = None;
        self.ensure_cursor_visible();
    }

    pub fn move_to_end(&mut self) {
        self.row = self.lines.len().saturating_sub(1);
        self.col = self.lines[self.row].chars().count();
        self.selection = None;
        self.ensure_cursor_visible();
    }

    pub fn cursor_start(&mut self) {
        self.col = 0;
        self.selection = None;
    }

    pub fn cursor_end(&mut self) {
        self.col = self.lines[self.row].chars().count();
        self.selection = None;
    }

    pub fn cursor_up(&mut self) {
        if self.row > 0 {
            self.row -= 1;
            self.col = self.col.min(self.lines[self.row].chars().count());
            self.ensure_cursor_visible();
        }
    }

    pub fn cursor_down(&mut self) {
        if self.row + 1 < self.lines.len() {
            self.row += 1;
            self.col = self.col.min(self.lines[self.row].chars().count());
            self.ensure_cursor_visible();
        }
    }

    pub fn set_cursor_column(&mut self, col: usize) {
        self.col = col.min(self.lines[self.row].chars().count());
    }

    fn notify_change(&self) {
        if let Some(cb) = &self.on_change {
            cb();
        }
    }

    fn wrapped_rows(&self) -> Vec<(usize, usize, String)> {
        let w = self.width.max(1);
        let mut out = Vec::new();
        for (line_idx, line) in self.lines.iter().enumerate() {
            if line.is_empty() {
                out.push((line_idx, 0, String::new()));
                continue;
            }
            let mut cur = String::new();
            let mut cur_w = 0usize;
            let mut start_char = 0usize;
            let mut char_pos = 0usize;
            for g in line.graphemes(true) {
                let gw = g.width();
                if cur_w + gw > w && !cur.is_empty() {
                    out.push((line_idx, start_char, std::mem::take(&mut cur)));
                    start_char = char_pos;
                    cur_w = 0;
                }
                cur.push_str(g);
                cur_w += gw;
                char_pos += g.chars().count();
            }
            out.push((line_idx, start_char, cur));
        }
        out
    }

    fn cursor_visual_row(&self, rows: &[(usize, usize, String)]) -> usize {
        let mut match_row = 0;
        for (idx, (line_idx, start_char, _)) in rows.iter().enumerate() {
            if *line_idx == self.row && *start_char <= self.col {
                match_row = idx;
            }
        }
        match_row
    }

    fn ensure_cursor_visible(&mut self) {
        if self.dynamic_height || self.height == 0 {
            self.scroll_y_offset = 0;
            return;
        }
        let rows = self.wrapped_rows();
        let vis_row = self.cursor_visual_row(&rows);
        if vis_row < self.scroll_y_offset {
            self.scroll_y_offset = vis_row;
        } else if vis_row >= self.scroll_y_offset + self.height {
            self.scroll_y_offset = vis_row + 1 - self.height;
        }
    }

    pub fn update(&mut self, msg: &Msg) -> Cmd {
        if !self.focused {
            return Cmd::none();
        }
        if let Some(paste) = msg.downcast_ref::<PasteMsg>() {
            self.insert_string(&paste.content);
            return Cmd::none();
        }
        let Some(k) = msg.downcast_ref::<KeyPressMsg>() else {
            return Cmd::none();
        };
        let code = k.0.code;
        let shift = k.0.modifiers.contains(KeyMod::SHIFT);
        let anchor = Position {
            row: self.row,
            col: self.col,
        };

        if code == KEY_BACKSPACE {
            if self.selection.is_some() {
                self.delete_selection();
            } else if self.col > 0 {
                let mut chars: Vec<char> = self.lines[self.row].chars().collect();
                chars.remove(self.col - 1);
                self.lines[self.row] = chars.into_iter().collect();
                self.col -= 1;
            } else if self.row > 0 {
                let cur = self.lines.remove(self.row);
                self.row -= 1;
                self.col = self.lines[self.row].chars().count();
                self.lines[self.row].push_str(&cur);
            }
        } else if code == KEY_DELETE {
            if self.selection.is_some() {
                self.delete_selection();
            } else {
                let len = self.lines[self.row].chars().count();
                if self.col < len {
                    let mut chars: Vec<char> = self.lines[self.row].chars().collect();
                    chars.remove(self.col);
                    self.lines[self.row] = chars.into_iter().collect();
                } else if self.row + 1 < self.lines.len() {
                    let next = self.lines.remove(self.row + 1);
                    self.lines[self.row].push_str(&next);
                }
            }
        } else if code == KEY_ENTER && self.insert_newline_enabled {
            self.insert_string("\n");
        } else if code == KEY_LEFT {
            if self.col > 0 {
                self.col -= 1;
            } else if self.row > 0 {
                self.row -= 1;
                self.col = self.lines[self.row].chars().count();
            }
            if shift {
                let head = Position {
                    row: self.row,
                    col: self.col,
                };
                let start = self.selection.map_or(anchor, |(a, _)| a);
                self.selection = Some((start, head));
            } else {
                self.selection = None;
            }
        } else if code == KEY_RIGHT {
            let len = self.lines[self.row].chars().count();
            if self.col < len {
                self.col += 1;
            } else if self.row + 1 < self.lines.len() {
                self.row += 1;
                self.col = 0;
            }
            if shift {
                let head = Position {
                    row: self.row,
                    col: self.col,
                };
                let start = self.selection.map_or(anchor, |(a, _)| a);
                self.selection = Some((start, head));
            } else {
                self.selection = None;
            }
        } else if code == KEY_UP {
            self.cursor_up();
            self.selection = None;
        } else if code == KEY_DOWN {
            self.cursor_down();
            self.selection = None;
        } else if code == KEY_HOME {
            self.cursor_start();
        } else if code == KEY_END {
            self.cursor_end();
        } else if !k.0.text.is_empty() {
            self.insert_string(&k.0.text);
        }
        self.ensure_cursor_visible();
        self.wake_cursor();
        Cmd::none()
    }

    pub fn view(&self) -> String {
        let rows = self.wrapped_rows();
        let h = self.height();
        let start = self.scroll_y_offset.min(rows.len().saturating_sub(1));
        let end = (start + h).min(rows.len());
        let is_empty = self.lines.len() == 1 && self.lines[0].is_empty();
        let vis_row = self.cursor_visual_row(&rows);

        let mut rendered = Vec::with_capacity(h);
        for (idx, (_, start_char, text)) in rows[start..end].iter().enumerate() {
            let abs_idx = start + idx;
            let mut line = String::new();
            if !self.prompt.is_empty() {
                line.push_str(&self.prompt);
            }
            if is_empty && abs_idx == 0 && !self.placeholder.is_empty() {
                line.push_str(&self.placeholder);
            } else if self.focused && self.virtual_cursor && abs_idx == vis_row {
                let local_col = self.col.saturating_sub(*start_char);
                let chars: Vec<char> = text.chars().collect();
                let before: String = chars[..local_col.min(chars.len())].iter().collect();
                let (cur, after) = if local_col < chars.len() {
                    let mut s = String::new();
                    s.push(chars[local_col]);
                    let rest: String = chars[local_col + 1..].iter().collect();
                    (s, rest)
                } else {
                    (" ".to_string(), String::new())
                };
                line.push_str(&format!("{before}\x1b[7m{cur}\x1b[0m{after}"));
            } else {
                line.push_str(text);
            }
            rendered.push(line);
        }
        while rendered.len() < h {
            rendered.push(self.prompt.clone());
        }
        rendered.join("\n")
    }
}
