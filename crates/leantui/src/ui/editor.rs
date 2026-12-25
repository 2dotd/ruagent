//! Port of `pkg/leantui/ui/editor.go`: the multi-line text input.
//!
//! The buffer is a flat rune slice with the cursor expressed as an index
//! into it; newlines are stored literally so the same structure handles
//! single-line prompts and pasted multi-line text. All visual wrapping is
//! derived on demand from a given content width.
//!
//! Deviation: Go stores the mask as a `rune` (zero = none) and takes an
//! optional `*history.History` via variadic; here the mask is an
//! `Option<char>` and the persistent store is supplied through
//! [`Editor::new_with_history`].

use crate::shims::history::History;

use super::style::{st_accent, st_placeholder, PROMPT_TEXT, PROMPT_WIDTH, CONTINUATION};
use super::text::{rune_width, truncate};

/// `rowSpan`: the slice of the editor buffer `[start, end)` shown on a
/// single visual row.
struct RowSpan {
    start: usize,
    end: usize,
}

pub struct Editor {
    value: Vec<char>,
    cursor: usize,

    placeholder: String,
    /// When set, shown in place of every non-newline rune.
    mask: Option<char>,

    history_store: Option<History>,
    history: Vec<String>,
    hist_index: usize,
    draft: String,
}

impl Editor {
    /// `NewEditor` without a persistent store.
    pub fn new(placeholder: &str) -> Self {
        let mut e = Self {
            value: Vec::new(),
            cursor: 0,
            placeholder: placeholder.to_string(),
            mask: None,
            history_store: None,
            history: Vec::new(),
            hist_index: 0,
            draft: String::new(),
        };
        e.hist_index = e.history_messages().len();
        e
    }

    /// `NewEditor` with a persistent history store.
    pub fn new_with_history(placeholder: &str, history_store: History) -> Self {
        let mut e = Self::new(placeholder);
        e.history_store = Some(history_store);
        e.hist_index = e.history_messages().len();
        e
    }

    /// `SetMask`: hides typed text behind `r`; `None` shows it verbatim.
    pub fn set_mask(&mut self, r: Option<char>) {
        self.mask = r;
    }

    pub fn text(&self) -> String {
        self.value.iter().collect()
    }

    pub fn is_empty(&self) -> bool {
        self.value.is_empty()
    }

    pub fn reset(&mut self) {
        self.value = Vec::new();
        self.cursor = 0;
        self.hist_index = self.history_messages().len();
        self.draft = String::new();
    }

    pub fn set_text(&mut self, s: &str) {
        self.value = s.chars().collect();
        self.cursor = self.value.len();
    }

    pub fn insert(&mut self, runes: &[char]) {
        if runes.is_empty() {
            return;
        }
        // Normalise newlines so pasted CRLF/CR content stays single-newline.
        let cleaned: Vec<char> = runes.iter().copied().filter(|&r| r != '\r').collect();
        let mut next = self.value[..self.cursor].to_vec();
        next.extend_from_slice(&cleaned);
        next.extend_from_slice(&self.value[self.cursor..]);
        self.value = next;
        self.cursor += cleaned.len();
    }

    pub fn insert_newline(&mut self) {
        self.insert(&['\n']);
    }

    pub fn replace_current_word(&mut self, s: &str) {
        let mut start = self.cursor;
        while start > 0 && is_word_rune(self.value[start - 1]) {
            start -= 1;
        }
        let mut end = self.cursor;
        while end < self.value.len() && is_word_rune(self.value[end]) {
            end += 1;
        }

        let replacement: Vec<char> = s.chars().collect();
        let mut next = self.value[..start].to_vec();
        next.extend_from_slice(&replacement);
        next.extend_from_slice(&self.value[end..]);
        self.value = next;
        self.cursor = start + replacement.len();
    }

    pub fn backspace(&mut self) {
        if self.cursor == 0 {
            return;
        }
        let mut next = self.value[..self.cursor - 1].to_vec();
        next.extend_from_slice(&self.value[self.cursor..]);
        self.value = next;
        self.cursor -= 1;
    }

    pub fn delete_forward(&mut self) {
        if self.cursor >= self.value.len() {
            return;
        }
        let mut next = self.value[..self.cursor].to_vec();
        next.extend_from_slice(&self.value[self.cursor + 1..]);
        self.value = next;
    }

    pub fn delete_word_back(&mut self) {
        if self.cursor == 0 {
            return;
        }
        let start = word_start(&self.value, self.cursor);
        let mut next = self.value[..start].to_vec();
        next.extend_from_slice(&self.value[self.cursor..]);
        self.value = next;
        self.cursor = start;
    }

    pub fn delete_to_line_start(&mut self) {
        let start = line_start(&self.value, self.cursor);
        let mut next = self.value[..start].to_vec();
        next.extend_from_slice(&self.value[self.cursor..]);
        self.value = next;
        self.cursor = start;
    }

    pub fn delete_to_line_end(&mut self) {
        let end = line_end(&self.value, self.cursor);
        let mut next = self.value[..self.cursor].to_vec();
        next.extend_from_slice(&self.value[end..]);
        self.value = next;
    }

    pub fn move_left(&mut self) {
        if self.cursor > 0 {
            self.cursor -= 1;
        }
    }

    pub fn move_right(&mut self) {
        if self.cursor < self.value.len() {
            self.cursor += 1;
        }
    }

    pub fn move_word_left(&mut self) {
        self.cursor = word_start(&self.value, self.cursor);
    }

    pub fn move_word_right(&mut self) {
        self.cursor = word_end(&self.value, self.cursor);
    }

    pub fn move_line_start(&mut self) {
        self.cursor = line_start(&self.value, self.cursor);
    }

    pub fn move_line_end(&mut self) {
        self.cursor = line_end(&self.value, self.cursor);
    }

    /// `Up`: moves the cursor one visual row up, preserving the column.
    /// Returns `false` when the cursor is already on the first row, letting
    /// the caller fall back to history navigation.
    pub fn up(&mut self, term_width: usize) -> bool {
        let width = content_width(term_width);
        let rows = self.wrap_rows(width);
        let (row, col) = self.cursor_pos(&rows);
        if row == 0 {
            return false;
        }
        self.cursor = self.index_at(&rows, row - 1, col);
        true
    }

    /// `Down`: the mirror of [`Editor::up`].
    pub fn down(&mut self, term_width: usize) -> bool {
        let width = content_width(term_width);
        let rows = self.wrap_rows(width);
        let (row, col) = self.cursor_pos(&rows);
        if row + 1 >= rows.len() {
            return false;
        }
        self.cursor = self.index_at(&rows, row + 1, col);
        true
    }

    /// `RememberHistory`: records a submitted entry and resets the history
    /// cursor.
    pub fn remember_history(&mut self, s: &str) -> anyhow::Result<()> {
        let s = s.trim_end_matches('\n');
        if s.is_empty() {
            return Ok(());
        }
        if let Some(store) = &mut self.history_store {
            if let Err(err) = store.add(s) {
                self.hist_index = store.messages().len();
                self.draft = String::new();
                return Err(err);
            }
        } else {
            let dedup = match self.history.last() {
                Some(last) => last != s,
                None => true,
            };
            if dedup {
                self.history.push(s.to_string());
            }
        }
        self.hist_index = self.history_messages().len();
        self.draft = String::new();
        Ok(())
    }

    /// `historyMessages`: the store's messages (loading on demand) or the
    /// in-memory list. Copied out to keep the borrow simple.
    fn history_messages(&mut self) -> Vec<String> {
        if let Some(store) = &mut self.history_store {
            let _ = store.load();
            return store.messages().to_vec();
        }
        self.history.clone()
    }

    pub fn history_prev(&mut self) {
        let history_messages = self.history_messages();
        if self.hist_index == 0 {
            return;
        }
        if self.hist_index == history_messages.len() {
            self.draft = self.text();
        }
        self.hist_index -= 1;
        let text = history_messages[self.hist_index].clone();
        self.set_text(&text);
    }

    pub fn history_next(&mut self) {
        let history_messages = self.history_messages();
        if self.hist_index >= history_messages.len() {
            return;
        }
        self.hist_index += 1;
        if self.hist_index == history_messages.len() {
            let draft = self.draft.clone();
            self.set_text(&draft);
            return;
        }
        let text = history_messages[self.hist_index].clone();
        self.set_text(&text);
    }

    /// `Layout`: renders the editor for the given terminal width, returning
    /// one styled string per physical row along with the hardware cursor
    /// position (row within the returned slice, column in terminal cells).
    pub fn layout(&self, term_width: usize) -> (Vec<String>, usize, usize) {
        let width = content_width(term_width);
        let rows = self.wrap_rows(width);

        if self.value.is_empty() {
            let mut line = st_accent().render(PROMPT_TEXT);
            if !self.placeholder.is_empty() {
                line += &st_placeholder().render(&truncate(&self.placeholder, width));
            }
            return (vec![line], 0, PROMPT_WIDTH);
        }

        let mut lines = Vec::with_capacity(rows.len());
        for (i, rs) in rows.iter().enumerate() {
            let content = self.display(rs.start, rs.end);
            if i == 0 {
                lines.push(format!("{}{}", st_accent().render(PROMPT_TEXT), content));
            } else {
                lines.push(format!("{CONTINUATION}{content}"));
            }
        }

        let (row, col) = self.cursor_pos(&rows);
        (lines, row, col + PROMPT_WIDTH)
    }

    fn wrap_rows(&self, width: usize) -> Vec<RowSpan> {
        let width = width.max(1);
        let mut rows = Vec::new();
        let mut start = 0;
        let mut cur_width = 0;
        let mut i = 0;
        while i < self.value.len() {
            let r = self.cell(i);
            if r == '\n' {
                rows.push(RowSpan { start, end: i });
                i += 1;
                start = i;
                cur_width = 0;
                continue;
            }
            let w = rune_width(r);
            if cur_width + w > width && cur_width > 0 {
                rows.push(RowSpan { start, end: i });
                start = i;
                cur_width = 0;
                continue;
            }
            cur_width += w;
            i += 1;
        }
        rows.push(RowSpan {
            start,
            end: self.value.len(),
        });
        rows
    }

    fn cursor_pos(&self, rows: &[RowSpan]) -> (usize, usize) {
        let mut row = 0;
        for (i, rs) in rows.iter().enumerate() {
            if rs.start <= self.cursor {
                row = i;
            }
        }
        let rs = &rows[row];
        let mut col = 0;
        let limit = self.cursor.min(self.value.len());
        for i in rs.start..limit {
            col += rune_width(self.cell(i));
        }
        (row, col)
    }

    fn index_at(&self, rows: &[RowSpan], row: usize, col: usize) -> usize {
        let row = row.min(rows.len() - 1);
        let rs = &rows[row];
        let mut w = 0;
        for i in rs.start..rs.end {
            let rw = rune_width(self.cell(i));
            if w + rw > col {
                return i;
            }
            w += rw;
        }
        rs.end
    }

    fn cell(&self, i: usize) -> char {
        if let Some(mask) = self.mask {
            if self.value[i] != '\n' {
                return mask;
            }
        }
        self.value[i]
    }

    fn display(&self, start: usize, end: usize) -> String {
        if self.mask.is_none() {
            return self.value[start..end].iter().collect();
        }
        (start..end).map(|i| self.cell(i)).collect()
    }
}

fn content_width(term_width: usize) -> usize {
    term_width.saturating_sub(PROMPT_WIDTH).max(1)
}

fn is_word_rune(r: char) -> bool {
    r != ' ' && r != '\t' && r != '\n'
}

fn word_start(v: &[char], from: usize) -> usize {
    let mut i = from;
    while i > 0 && !is_word_rune(v[i - 1]) {
        i -= 1;
    }
    while i > 0 && is_word_rune(v[i - 1]) {
        i -= 1;
    }
    i
}

fn word_end(v: &[char], from: usize) -> usize {
    let mut i = from;
    while i < v.len() && !is_word_rune(v[i]) {
        i += 1;
    }
    while i < v.len() && is_word_rune(v[i]) {
        i += 1;
    }
    i
}

fn line_start(v: &[char], from: usize) -> usize {
    let mut i = from;
    while i > 0 && v[i - 1] != '\n' {
        i -= 1;
    }
    i
}

fn line_end(v: &[char], from: usize) -> usize {
    let mut i = from;
    while i < v.len() && v[i] != '\n' {
        i += 1;
    }
    i
}

#[cfg(test)]
mod tests {
    use crate::ui::text::display_width;
    use super::*;

    // TestEditorInsertAndText
    #[test]
    fn editor_insert_and_text() {
        let mut e = Editor::new("");
        e.insert(&"hello".chars().collect::<Vec<char>>()[..]);
        assert_eq!("hello", e.text());
        assert_eq!(5, e.cursor);

        e.move_left();
        e.insert(&['X']);
        assert_eq!("hellXo", e.text());
    }

    // TestEditorInsertStripsCarriageReturns
    #[test]
    fn editor_insert_strips_carriage_returns() {
        let mut e = Editor::new("");
        let input: Vec<char> = "a\r\nb".chars().collect();
        e.insert(&input);
        assert_eq!("a\nb", e.text());
    }

    // TestEditorInsertCopiesInputs: Insert must not alias the caller's
    // backing array (Go shares one via slices.Concat on the input slice).
    #[test]
    fn editor_insert_copies_inputs() {
        let mut e = Editor::new("");
        e.value = "abcd".chars().collect();
        e.cursor = 2;
        let original: Vec<char> = e.value.clone();
        e.insert(&original[..2]);
        assert_eq!("ababcd", e.text());
        assert_eq!(4, e.cursor);
        e.value[0] = 'X';
        assert_eq!("abcd", original.iter().collect::<String>());
    }

    // TestEditorEmptyConcatenation
    #[test]
    fn editor_empty_concatenation() {
        let mut e = Editor::new("");
        e.insert(&['\r']);
        assert!(e.is_empty());
        assert_eq!(0, e.cursor);
        e.set_text("word");
        e.replace_current_word("");
        assert!(e.is_empty());
        assert_eq!(0, e.cursor);
        e.insert(&"next".chars().collect::<Vec<char>>()[..]);
        assert_eq!("next", e.text());
    }

    // TestEditorBackspaceAndDelete
    #[test]
    fn editor_backspace_and_delete() {
        let mut e = Editor::new("");
        e.set_text("abc");
        e.backspace();
        assert_eq!("ab", e.text());

        e.move_line_start();
        e.delete_forward();
        assert_eq!("b", e.text());
    }

    // TestEditorWordOps
    #[test]
    fn editor_word_ops() {
        let mut e = Editor::new("");
        e.set_text("foo bar baz");
        e.move_word_left();
        assert_eq!(8, e.cursor);
        e.move_word_left();
        assert_eq!(4, e.cursor);

        e.move_line_start();
        e.move_word_right();
        assert_eq!(3, e.cursor);

        e.move_line_end();
        e.delete_word_back();
        assert_eq!("foo bar ", e.text());
    }

    // TestEditorLayoutSingleLine
    #[test]
    fn editor_layout_single_line() {
        let mut e = Editor::new("");
        e.set_text("hello");
        let (lines, row, col) = e.layout(20);
        assert_eq!(1, lines.len());
        assert_eq!(0, row);
        assert_eq!(PROMPT_WIDTH + 5, col);
        assert!(display_width(&lines[0]) <= 20);
    }

    // TestEditorLayoutWrapping
    #[test]
    fn editor_layout_wrapping() {
        let mut e = Editor::new("");
        e.set_text(&"a".repeat(25));
        let (lines, row, col) = e.layout(12); // content width 10
        assert_eq!(3, lines.len());
        assert_eq!(2, row);
        assert_eq!(PROMPT_WIDTH + 5, col);
        for l in &lines {
            assert!(display_width(l) <= 12);
        }
    }

    // TestEditorLayoutPlaceholder
    #[test]
    fn editor_layout_placeholder() {
        let e = Editor::new("type here");
        let (lines, row, col) = e.layout(40);
        assert_eq!(1, lines.len());
        assert_eq!(0, row);
        assert_eq!(PROMPT_WIDTH, col);
        assert!(lines[0].contains("type here"));
    }

    // TestEditorVerticalMovement
    #[test]
    fn editor_vertical_movement() {
        let mut e = Editor::new("");
        e.set_text("line1\nline2\nline3");
        // cursor at end (line3)
        assert!(e.up(40));
        let (_, _, col) = e.layout(40);
        assert_eq!(PROMPT_WIDTH + 5, col); // preserved column on "line2"

        assert!(e.up(40));
        // now on the first row; up should fail and let history take over
        assert!(!e.up(40));
    }

    // TestEditorHistory
    #[test]
    fn editor_history() {
        let mut e = Editor::new("");
        e.remember_history("first").unwrap();
        e.remember_history("second").unwrap();

        e.set_text("draft");
        e.history_prev();
        assert_eq!("second", e.text());
        e.history_prev();
        assert_eq!("first", e.text());
        e.history_prev();
        assert_eq!("first", e.text()); // clamped

        e.history_next();
        assert_eq!("second", e.text());
        e.history_next();
        assert_eq!("draft", e.text()); // restored draft
    }

    // TestEditorPersistentHistory
    #[test]
    fn editor_persistent_history() {
        let dir = tempfile::tempdir().unwrap();
        let dir_str = dir.path().to_str().unwrap();
        let mut store = History::new(dir_str).unwrap();
        store.add("from full tui").unwrap();

        let store = History::new(dir_str).unwrap();
        assert!(store.messages().is_empty(), "history must still be unloaded");
        let mut e = Editor::new_with_history("", store);
        e.history_prev();
        assert_eq!("from full tui", e.text());

        e.remember_history("from lean tui").unwrap();
        let mut reloaded = History::new(dir_str).unwrap();
        reloaded.load().unwrap();
        assert_eq!(["from full tui", "from lean tui"], reloaded.messages());
    }

    // TestEditorHistoryDeduplicates
    #[test]
    fn editor_history_deduplicates() {
        let mut e = Editor::new("");
        e.remember_history("same").unwrap();
        e.remember_history("same").unwrap();
        assert_eq!(1, e.history.len());
    }
}