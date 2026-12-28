//! Port of `pkg/leantui/ui/elicitation.go`: MCP server elicitation prompts
//! (schema forms, free-form questions, URLs, and OAuth consent).

use std::collections::{BTreeMap, HashMap};

use ruagent_core::elicitation::ElicitationAction;
use ruagent_tui::lipgloss::Style;
use serde_json::Value;

use ruagent_tui::elicitform::{
    collect, default_answer, free_form, parse_schema, Answer, Field, FieldType,
};

use super::editor::Editor;
use super::keys::{Key, KeyType};
use super::render::{render_assistant_lines, render_notice_lines};
use super::style::{st_accent, st_bold, st_error, st_muted, st_primary, st_secondary, st_warning};
use super::text::{display_width, truncate};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ElicitationKind {
    Form,
    URL,
    OAuth,
}

/// `ElicitationResult`: what a key press asks the caller to do.
/// `action: None` keeps the prompt open.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct ElicitationResult {
    pub action: Option<ElicitationAction>,
    pub content: BTreeMap<String, Value>,
    pub open_url: bool,
}

impl ElicitationResult {
    pub fn done(&self) -> bool {
        self.action.is_some()
    }
}

/// `ElicitationModel`: an MCP server prompt shown in place of the editor.
pub struct ElicitationModel {
    pub kind: ElicitationKind,
    pub title: String,
    pub message: String,
    pub url: String,

    fields: Vec<Field>,
    answers: Vec<Answer>,
    inputs: Vec<Option<Editor>>,
    options: Vec<usize>,
    errs: HashMap<usize, String>,
    focus: usize,
}

impl ElicitationModel {
    pub fn new_form(title: &str, message: &str, schema: Option<&Value>) -> Self {
        let fields = parse_schema(schema);
        let title = if title.is_empty() {
            "Question".to_string()
        } else {
            title.to_string()
        };
        if fields.is_empty() {
            return Self {
                kind: ElicitationKind::Form,
                title,
                message: message.to_string(),
                url: String::new(),
                fields,
                answers: Vec::new(),
                inputs: vec![Some(Editor::new("Type your response"))],
                options: Vec::new(),
                errs: HashMap::new(),
                focus: 0,
            };
        }

        let mut answers = Vec::with_capacity(fields.len());
        let mut inputs = Vec::with_capacity(fields.len());
        let options = vec![0; fields.len()];

        for f in &fields {
            let ans = default_answer(f);
            if f.is_text() {
                let placeholder = match f.field_type {
                    FieldType::Number | FieldType::Integer => "Enter a number",
                    _ => "Enter value",
                };
                let ph = if f.description.is_empty() {
                    placeholder
                } else {
                    &f.description
                };
                let mut ed = Editor::new(ph);
                if f.is_secret() {
                    ed.set_mask(Some('•'));
                }
                ed.set_text(&ans.text);
                inputs.push(Some(ed));
            } else {
                inputs.push(None);
            }
            answers.push(ans);
        }

        Self {
            kind: ElicitationKind::Form,
            title,
            message: message.to_string(),
            url: String::new(),
            fields,
            answers,
            inputs,
            options,
            errs: HashMap::new(),
            focus: 0,
        }
    }

    pub fn new_url(message: &str, url: &str) -> Self {
        Self {
            kind: ElicitationKind::URL,
            title: "MCP server request".to_string(),
            message: message.to_string(),
            url: url.to_string(),
            fields: Vec::new(),
            answers: Vec::new(),
            inputs: Vec::new(),
            options: Vec::new(),
            errs: HashMap::new(),
            focus: 0,
        }
    }

    pub fn new_oauth(server_url: &str) -> Self {
        Self {
            kind: ElicitationKind::OAuth,
            title: "OAuth authorization required".to_string(),
            message: String::new(),
            url: server_url.to_string(),
            fields: Vec::new(),
            answers: Vec::new(),
            inputs: Vec::new(),
            options: Vec::new(),
            errs: HashMap::new(),
            focus: 0,
        }
    }

    /// `HandleKey`: applies `k` to the prompt.
    pub fn handle_key(&mut self, k: &Key) -> ElicitationResult {
        if k.typ == KeyType::Esc {
            let action = if self.kind == ElicitationKind::OAuth {
                ElicitationAction::Decline
            } else {
                ElicitationAction::Cancel
            };
            return ElicitationResult {
                action: Some(action),
                ..Default::default()
            };
        }
        if self.kind != ElicitationKind::Form {
            return self.handle_confirm_key(k);
        }
        if k.typ == KeyType::Enter {
            return self.submit();
        }
        if self.fields.is_empty() {
            if let Some(Some(ed)) = self.inputs.get_mut(0) {
                edit_line(ed, k);
            }
            return ElicitationResult::default();
        }

        match k.typ {
            KeyType::Tab => self.move_focus(1),
            KeyType::ShiftTab => self.move_focus(-1),
            KeyType::Up => self.move_vertical(-1),
            KeyType::Down => self.move_vertical(1),
            _ => {
                if let Some(Some(ed)) = self.inputs.get_mut(self.focus) {
                    if edit_line(ed, k) {
                        self.errs.remove(&self.focus);
                    }
                } else if k.typ == KeyType::Rune && k.runes == [' '] {
                    self.toggle();
                }
            }
        }
        ElicitationResult::default()
    }

    fn handle_confirm_key(&self, k: &Key) -> ElicitationResult {
        if k.typ == KeyType::Enter {
            return ElicitationResult {
                action: Some(ElicitationAction::Accept),
                ..Default::default()
            };
        }
        if k.typ != KeyType::Rune || k.runes.len() != 1 {
            return ElicitationResult::default();
        }
        match k.runes[0] {
            'y' | 'Y' => ElicitationResult {
                action: Some(ElicitationAction::Accept),
                ..Default::default()
            },
            'n' | 'N' => ElicitationResult {
                action: Some(ElicitationAction::Decline),
                ..Default::default()
            },
            'o' | 'O' => ElicitationResult {
                open_url: self.kind == ElicitationKind::URL && !self.url.is_empty(),
                ..Default::default()
            },
            _ => ElicitationResult::default(),
        }
    }

    fn submit(&mut self) -> ElicitationResult {
        if self.fields.is_empty() {
            let text = self
                .inputs
                .first()
                .and_then(|ed| ed.as_ref())
                .map(|ed| ed.text())
                .unwrap_or_default();
            return ElicitationResult {
                action: Some(ElicitationAction::Accept),
                content: free_form(&text).unwrap_or_default(),
                open_url: false,
            };
        }
        let (content, errs, first) = collect(&self.fields, |i| {
            let mut a = self.answers[i].clone();
            if let Some(Some(ed)) = self.inputs.get(i) {
                a.text = ed.text();
            }
            a
        });
        self.errs = errs;
        if let Some(idx) = first {
            self.focus = idx;
            return ElicitationResult::default();
        }
        ElicitationResult {
            action: Some(ElicitationAction::Accept),
            content,
            open_url: false,
        }
    }

    fn move_focus(&mut self, delta: isize) {
        let n = self.fields.len() as isize;
        if n > 0 {
            self.focus = ((self.focus as isize + delta).rem_euclid(n)) as usize;
        }
    }

    fn move_vertical(&mut self, delta: isize) {
        let f = &self.fields[self.focus];
        match f.field_type {
            FieldType::Boolean => self.toggle(),
            FieldType::Enum => {
                let n = f.enum_values.len() as isize;
                if n > 0 {
                    let cur = self.answers[self.focus].choice as isize;
                    self.answers[self.focus].choice = ((cur + delta).rem_euclid(n)) as usize;
                    self.errs.remove(&self.focus);
                }
            }
            FieldType::MultiSelect => {
                let n = f.enum_values.len() as isize;
                if n > 0 {
                    let cur = self.options[self.focus] as isize;
                    self.options[self.focus] = ((cur + delta).rem_euclid(n)) as usize;
                }
            }
            _ => self.move_focus(delta),
        }
    }

    fn toggle(&mut self) {
        let field_type = self.fields[self.focus].field_type.clone();
        match field_type {
            FieldType::Boolean => {
                self.answers[self.focus].bool_val = !self.answers[self.focus].bool_val;
            }
            FieldType::Enum => {
                self.move_vertical(1);
                return;
            }
            FieldType::MultiSelect => {
                let j = self.options[self.focus];
                if let Some(checked) = self.answers[self.focus].checked.get_mut(j) {
                    *checked = !*checked;
                }
            }
            _ => {}
        }
        self.errs.remove(&self.focus);
    }

    /// `Render`: lays out the prompt and returns `(lines, cursor_row, cursor_col)`.
    pub fn render(&self, width: usize) -> (Vec<String>, usize, usize) {
        let mut lines = Vec::new();
        let mut cursor_row: Option<usize> = None;
        let mut cursor_col: usize = 0;

        lines.push(truncate(&st_warning().render(&format!("● {}", self.title)), width));
        if !self.message.trim().is_empty() {
            lines.extend(render_assistant_lines(&self.message, width));
        }

        match self.kind {
            ElicitationKind::URL => {
                if !self.url.is_empty() {
                    let s = format!("{}{}", st_muted().render("Visit: "), st_accent().render(&self.url));
                    lines.push(truncate(&s, width));
                }
                lines.push(truncate(
                    &st_muted().render("[y] done   [n] decline   [o] open in browser   [esc] cancel"),
                    width,
                ));
            }
            ElicitationKind::OAuth => {
                lines.extend(render_notice_lines(
                    "",
                    &format!(
                        "{} requires OAuth. Your browser will open to complete authorization.",
                        self.url
                    ),
                    width,
                    st_primary(),
                ));
                lines.push(truncate(&st_muted().render("[y] authorize   [n] decline"), width));
            }
            ElicitationKind::Form => {
                if self.fields.is_empty() {
                    if let Some(Some(ed)) = self.inputs.first() {
                        let (ed_lines, row, col) = ed.layout(width);
                        cursor_row = Some(lines.len() + row);
                        cursor_col = col;
                        lines.extend(ed_lines);
                    }
                    lines.push(truncate(&st_muted().render("Enter submit · Esc cancel"), width));
                } else {
                    for i in 0..self.fields.len() {
                        let start = lines.len();
                        let (field_lines, row, col) = self.render_field(i, width);
                        lines.extend(field_lines);
                        if i == self.focus {
                            if let Some(r) = row {
                                cursor_row = Some(start + r);
                                cursor_col = col;
                            }
                        }
                    }
                    lines.push(truncate(&st_muted().render(&self.help_text()), width));
                }
            }
        }

        let final_row = match cursor_row {
            Some(r) => r,
            None => {
                let r = lines.len().saturating_sub(1);
                cursor_col = display_width(&lines[r]).min(width.saturating_sub(1));
                r
            }
        };
        (lines, final_row, cursor_col)
    }

    fn render_field(&self, i: usize, width: usize) -> (Vec<String>, Option<usize>, usize) {
        const INDENT: &str = "  ";
        let f = &self.fields[i];
        let focused = i == self.focus;
        let mut cursor_row: Option<usize> = None;
        let mut cursor_col: usize = 0;

        let mut label = if f.title.is_empty() {
            f.name.clone()
        } else {
            f.title.clone()
        };
        if f.required {
            label.push_str(" *");
        }
        let (marker, label_style) = if focused {
            ("› ", st_bold())
        } else {
            ("  ", st_secondary())
        };
        let mut lines = vec![truncate(&label_style.render(&format!("{marker}{label}")), width)];
        if !f.description.is_empty() && !f.is_text() {
            lines.extend(render_notice_lines(INDENT, &f.description, width, st_muted()));
        }

        let a = &self.answers[i];
        match f.field_type {
            FieldType::Boolean => {
                let (yes, no) = if a.bool_val {
                    ("● Yes", "○ No")
                } else {
                    ("○ Yes", "● No")
                };
                lines.push(truncate(
                    &format!("{INDENT}{}", highlight(focused).render(&format!("{yes}   {no}"))),
                    width,
                ));
            }
            FieldType::Enum => {
                for (j, opt) in f.option_labels().iter().enumerate() {
                    let bullet = if j == a.choice { "● " } else { "○ " };
                    let text = format!(
                        "{INDENT}{}{}",
                        highlight(focused && j == a.choice).render(&format!("{bullet}{opt}")),
                        option_description(f, j)
                    );
                    lines.push(truncate(&text, width));
                }
            }
            FieldType::MultiSelect => {
                let cur_opt = self.options[i];
                for (j, opt) in f.option_labels().iter().enumerate() {
                    let box_str = if a.checked.get(j).copied().unwrap_or(false) {
                        "[x] "
                    } else {
                        "[ ] "
                    };
                    let text = format!(
                        "{INDENT}{}{}",
                        highlight(focused && j == cur_opt).render(&format!("{box_str}{opt}")),
                        option_description(f, j)
                    );
                    lines.push(truncate(&text, width));
                }
            }
            _ => {
                if let Some(Some(ed)) = self.inputs.get(i) {
                    let (ed_lines, row, col) = ed.layout(width.saturating_sub(INDENT.len()));
                    if focused {
                        cursor_row = Some(lines.len() + row);
                        cursor_col = col + INDENT.len();
                    }
                    for l in ed_lines {
                        lines.push(format!("{INDENT}{l}"));
                    }
                }
            }
        }

        if let Some(msg) = self.errs.get(&i) {
            if !msg.is_empty() {
                lines.push(truncate(
                    &format!("{INDENT}{}", st_error().render(&format!("✗ {msg}"))),
                    width,
                ));
            }
        }
        (lines, cursor_row, cursor_col)
    }

    fn help_text(&self) -> String {
        let mut parts = Vec::new();
        if self.fields.len() > 1 {
            parts.push("Tab next field");
        }
        let f = &self.fields[self.focus];
        if !f.is_text() {
            parts.push("↑/↓ choose");
            if f.field_type != FieldType::Enum {
                parts.push("Space toggle");
            }
        }
        parts.push("Enter submit");
        parts.push("Esc cancel");
        parts.join(" · ")
    }
}

fn edit_line(ed: &mut Editor, k: &Key) -> bool {
    match k.typ {
        KeyType::Rune | KeyType::Paste => {
            let s: String = k.runes.iter().collect();
            let cleaned = s.replace("\r\n", " ").replace(['\n', '\r'], " ");
            let runes: Vec<char> = cleaned.chars().collect();
            ed.insert(&runes);
        }
        KeyType::Backspace => ed.backspace(),
        KeyType::Delete => ed.delete_forward(),
        KeyType::Left => ed.move_left(),
        KeyType::Right => ed.move_right(),
        KeyType::WordLeft => ed.move_word_left(),
        KeyType::WordRight => ed.move_word_right(),
        KeyType::Home => ed.move_line_start(),
        KeyType::End => ed.move_line_end(),
        KeyType::CtrlU => ed.delete_to_line_start(),
        KeyType::CtrlK => ed.delete_to_line_end(),
        KeyType::CtrlW => ed.delete_word_back(),
        _ => return false,
    }
    true
}

fn highlight(highlighted: bool) -> Style {
    if highlighted {
        st_accent()
    } else {
        st_primary()
    }
}

fn option_description(f: &Field, j: usize) -> String {
    match f.enum_descriptions.get(j) {
        Some(desc) if !desc.is_empty() => st_muted().render(&format!(" — {desc}")),
        _ => String::new(),
    }
}

#[cfg(test)]
mod tests {
    use ruagent_tui::ansi::strip;
    use serde_json::json;

    use super::*;
    use crate::ui::style::PROMPT_WIDTH;

    fn type_text(e: &mut ElicitationModel, s: &str) {
        for r in s.chars() {
            e.handle_key(&Key {
                typ: KeyType::Rune,
                runes: vec![r],
            });
        }
    }

    fn plain_lines(e: &ElicitationModel) -> Vec<String> {
        let (lines, _, _) = e.render(80);
        lines.into_iter().map(|l| strip(&l)).collect()
    }

    fn key(typ: KeyType) -> Key {
        Key { typ, runes: vec![] }
    }

    fn rune_key(c: char) -> Key {
        Key {
            typ: KeyType::Rune,
            runes: vec![c],
        }
    }

    // TestFormElicitationSubmitsValidatedContent
    #[test]
    fn form_elicitation_submits_validated_content() {
        let schema = json!({
            "type": "object",
            "required": ["name"],
            "properties": {
                "name": {"type": "string", "title": "Name"},
                "color": {"type": "string", "enum": ["red", "blue"]},
                "agree": {"type": "boolean"}
            }
        });
        let mut e = ElicitationModel::new_form("", "Tell me", Some(&schema));

        let res = e.handle_key(&key(KeyType::Enter));
        assert!(!res.done());
        assert!(plain_lines(&e).join("\n").contains("This field is required"));

        type_text(&mut e, "Ada");
        e.handle_key(&key(KeyType::Tab));
        e.handle_key(&rune_key(' '));
        e.handle_key(&key(KeyType::Tab));
        e.handle_key(&key(KeyType::Down));

        let res = e.handle_key(&key(KeyType::Enter));
        assert!(res.done());
        assert_eq!(res.action, Some(ElicitationAction::Accept));
        let mut expected = BTreeMap::new();
        expected.insert("name".to_string(), json!("Ada"));
        expected.insert("agree".to_string(), json!(true));
        expected.insert("color".to_string(), json!("blue"));
        assert_eq!(res.content, expected);
    }

    // TestFormElicitationRejectsOverlongText
    #[test]
    fn form_elicitation_rejects_overlong_text() {
        let schema = json!({
            "type": "object",
            "properties": {
                "code": {"type": "string", "maxLength": 3}
            }
        });
        let mut e = ElicitationModel::new_form("", "Code", Some(&schema));
        e.handle_key(&Key {
            typ: KeyType::Paste,
            runes: "abcd".chars().collect(),
        });

        assert!(!e.handle_key(&key(KeyType::Enter)).done());
        assert!(plain_lines(&e)
            .join("\n")
            .contains("Must be at most 3 characters"));
    }

    // TestFormElicitationMultiSelect
    #[test]
    fn form_elicitation_multi_select() {
        let schema = json!({
            "type": "object",
            "properties": {
                "pets": {"type": "array", "items": {"enum": ["cat", "dog"]}}
            }
        });
        let mut e = ElicitationModel::new_form("", "Pick", Some(&schema));
        e.handle_key(&key(KeyType::Down));
        e.handle_key(&rune_key(' '));

        assert!(plain_lines(&e).contains(&"  [x] dog".to_string()));
        let res = e.handle_key(&key(KeyType::Enter));
        let mut expected = BTreeMap::new();
        expected.insert("pets".to_string(), json!(["dog"]));
        assert_eq!(res.content, expected);
    }

    // TestFormElicitationMasksSecrets
    #[test]
    fn form_elicitation_masks_secrets() {
        let schema = json!({
            "type": "object",
            "properties": {
                "password": {"type": "string", "format": "password"}
            }
        });
        let mut e = ElicitationModel::new_form("", "Password", Some(&schema));
        type_text(&mut e, "hunter2");

        let rendered = plain_lines(&e).join("\n");
        assert!(!rendered.contains("hunter2"));
        assert!(rendered.contains("•••••••"));
        let mut expected = BTreeMap::new();
        expected.insert("password".to_string(), json!("hunter2"));
        assert_eq!(e.handle_key(&key(KeyType::Enter)).content, expected);
    }

    // TestFreeFormElicitation
    #[test]
    fn free_form_elicitation() {
        let mut e = ElicitationModel::new_form("", "Anything?", None);
        e.handle_key(&Key {
            typ: KeyType::Paste,
            runes: "a\nb".chars().collect(),
        });

        let (lines, row, col) = e.render(80);
        assert_eq!(strip(&lines[row]), "❯ a b");
        assert_eq!(col, PROMPT_WIDTH + 3);
        let mut expected = BTreeMap::new();
        expected.insert("response".to_string(), json!("a b"));
        assert_eq!(e.handle_key(&key(KeyType::Enter)).content, expected);
    }

    // TestFormElicitationEscCancels
    #[test]
    fn form_elicitation_esc_cancels() {
        let mut e = ElicitationModel::new_form("", "?", None);
        assert_eq!(
            e.handle_key(&key(KeyType::Esc)).action,
            Some(ElicitationAction::Cancel)
        );
    }

    // TestURLElicitationKeys
    #[test]
    fn url_elicitation_keys() {
        let mut e = ElicitationModel::new_url("Sign in", "https://example.com/login");

        assert!(plain_lines(&e)
            .join("\n")
            .contains("https://example.com/login"));
        assert!(e.handle_key(&rune_key('o')).open_url);
        assert_eq!(
            e.handle_key(&rune_key('y')).action,
            Some(ElicitationAction::Accept)
        );
        assert_eq!(
            e.handle_key(&rune_key('n')).action,
            Some(ElicitationAction::Decline)
        );
        assert_eq!(
            e.handle_key(&key(KeyType::Esc)).action,
            Some(ElicitationAction::Cancel)
        );
    }

    // TestOAuthElicitationKeys
    #[test]
    fn oauth_elicitation_keys() {
        let mut e = ElicitationModel::new_oauth("https://mcp.example.com");

        assert!(plain_lines(&e)
            .join("\n")
            .contains("https://mcp.example.com requires OAuth"));
        assert!(!e.handle_key(&rune_key('o')).open_url);
        assert_eq!(
            e.handle_key(&rune_key('y')).action,
            Some(ElicitationAction::Accept)
        );
        assert_eq!(
            e.handle_key(&key(KeyType::Esc)).action,
            Some(ElicitationAction::Decline)
        );
    }

    // TestElicitationRenderFitsWidth
    #[test]
    fn elicitation_render_fits_width() {
        let schema = json!({
            "type": "object",
            "properties": {
                "choice": {
                    "type": "string",
                    "oneOf": [{
                        "const": "a",
                        "title": "long title ".repeat(10),
                        "description": "desc"
                    }]
                }
            }
        });
        let e = ElicitationModel::new_form(
            "A very long title for the prompt",
            &"message ".repeat(20),
            Some(&schema),
        );
        let (lines, row, col) = e.render(30);
        for l in &lines {
            assert!(display_width(l) <= 30);
        }
        assert_eq!(row, lines.len() - 1);
        assert!(col <= 29);
    }
}
