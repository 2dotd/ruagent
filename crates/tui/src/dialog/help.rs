//! Port of `docker-agent/pkg/tui/dialog/help.go`.

use std::any::Any;

use crate::ansi;
use crate::bubbles::key::{self, Binding};
use crate::components::scrollview;
use crate::core::input::Text;
use crate::core::layout::{Model, Sizeable};
use crate::dialog::base::close_dialog_cmd;
use crate::dialog::command_palette::CommandPaletteDialog;
use crate::dialog::common::dialog::Dialog;
use crate::dialog::exit_confirmation::ExitConfirmationDialog;
use crate::dialog::file_picker::FilePickerDialog;
use crate::dialog::help_search::{match_shortcuts, HelpBindingMatch, HelpRank, HelpSpan};
use crate::dialog::model_picker::ModelPickerDialog;
use crate::dialog::picker::PickerKeyMap;
use crate::dialog::readonly_scroll_dialog::{ReadOnlyScrollDialog, ReadOnlyScrollDialogSize};
use crate::dialog::theme_picker::ThemePickerDialog;
use crate::lipgloss::{self, Style};
use crate::messages::ThemeChangedMsg;
use crate::styles;
use crate::tea::{Cmd, KeyPressMsg, Msg, PasteMsg};

/// Collects shortcuts for one context or task (`HelpSection`).
#[derive(Debug, Clone, Default)]
pub struct HelpSection {
    pub title: String,
    pub note: String,
    pub bindings: Vec<Binding>,
}

pub(crate) struct HelpDialog {
    pub(crate) scroll: ReadOnlyScrollDialog,
    sections: Vec<HelpSection>,
    pub(crate) input: Text,
}

/// Displays searchable shortcut groups, with the current context first
/// (`NewHelpDialog`).
pub fn new_help_dialog(sections: Vec<HelpSection>) -> Box<dyn Dialog> {
    Box::new(HelpDialog::new_inner(sections))
}

/// Reports whether a dialog is the contextual Help overlay (`IsHelpDialog`).
pub fn is_help_dialog(d: &mut dyn Dialog) -> bool {
    d.as_any_mut().is::<HelpDialog>()
}

impl HelpDialog {
    pub(crate) fn new_inner(sections: Vec<HelpSection>) -> Self {
        let st = styles::current();
        let mut search = Text::new_text();
        search.set_styles(st.dialog_input_style.clone());
        search.prompt = "> ".to_string();
        search.placeholder = "Search...".to_string();
        search.char_limit = 256;
        search.focus();

        let size = ReadOnlyScrollDialogSize {
            width_percent: 90,
            min_width: 60,
            max_width: 132,
            height_percent: 95,
            height_max: 48,
        };
        let mut scroll = ReadOnlyScrollDialog::new(size, Box::new(|_, _| Vec::new()));
        scroll.header_lines = 4;
        scroll.close_key.set_keys(&["esc", "enter"]);

        Self {
            scroll,
            sections,
            input: search,
        }
    }

    pub(crate) fn render_content(&mut self, content_width: i32, viewport: i32) -> Vec<String> {
        let width = content_width.max(1);
        let input_width = (width - lipgloss::width(&self.input.prompt) as i32 - 1).max(1) as usize;
        if self.input.width != input_width {
            self.input.set_width(input_width);
            let pos = self.input.position();
            self.input.set_cursor(pos);
        }

        let st = styles::current();
        let mut lines = vec![
            st.dialog_title_style
                .render(&ansi::truncate("Help", width as usize, "")),
            String::new(),
            ansi::truncate(&self.input.view(), width as usize, ""),
            st.dialog_separator_style
                .render(&"─".repeat(width as usize)),
        ];

        let mut catalog = HelpCatalog {
            width,
            compact: viewport < 7,
            lines: Vec::new(),
        };

        let terms: Vec<&str> = self.input.value().split_whitespace().collect();
        if !terms.is_empty() {
            self.render_matches(&mut catalog, &terms);
        } else {
            for section in &self.sections {
                catalog.section(section, &[], &[]);
                let mut first_binding = true;
                for binding in &section.bindings {
                    if !binding.enabled() {
                        continue;
                    }
                    if first_binding {
                        catalog.before_bindings();
                        first_binding = false;
                    }
                    catalog.binding(&HelpBindingMatch {
                        binding: binding.clone(),
                        rank: HelpRank::default(),
                        keys: Vec::new(),
                        desc: Vec::new(),
                    });
                }
            }
        }

        lines.extend(catalog.lines);
        lines
    }

    fn render_matches(&self, c: &mut HelpCatalog, terms: &[&str]) {
        let matches = match_shortcuts(&self.sections, terms);
        if matches.is_empty() {
            let st = styles::current();
            c.lines = render_help_text(
                "No matching shortcuts.",
                c.width,
                &st.dialog_help_style,
                &[],
            );
            return;
        }
        let mut prev_section: Option<usize> = None;
        for m in &matches {
            if prev_section != Some(m.section) {
                c.section(&self.sections[m.section], &m.title, &m.note);
                if !m.rows.is_empty() {
                    c.before_bindings();
                }
                prev_section = Some(m.section);
            }
            for row in &m.rows {
                c.binding(row);
            }
        }
    }

    fn update_input(&mut self, msg: &Msg) -> Cmd {
        let before = self.input.value().to_string();
        let cmd = self.input.update(msg);
        if self.input.value() != before {
            self.scroll.scrollview.scroll_to_top();
        }
        cmd
    }
}

struct HelpCatalog {
    width: i32,
    compact: bool,
    lines: Vec<String>,
}

impl HelpCatalog {
    fn section(&mut self, section: &HelpSection, title: &[HelpSpan], note: &[HelpSpan]) {
        if !self.lines.is_empty() {
            self.lines.push(String::new());
            if !self.compact {
                self.lines.push(String::new());
            }
        }
        let st = styles::current();
        let heading_style = st.bold_style.clone().foreground(st.accent).italic(true);
        self.lines.extend(render_help_text(
            &section.title,
            self.width,
            &heading_style,
            title,
        ));
        if !section.note.is_empty() {
            self.before_bindings();
            self.lines.extend(render_help_text(
                &section.note,
                self.width,
                &st.dialog_help_style,
                note,
            ));
        }
    }

    fn before_bindings(&mut self) {
        if !self.compact {
            self.lines.push(String::new());
        }
    }

    fn binding(&mut self, m: &HelpBindingMatch) {
        let indent = 2.min(self.width - 1).max(0) as usize;
        let pad = " ".repeat(indent);
        for line in render_help_row(self.width - indent as i32, m) {
            self.lines.push(format!("{pad}{line}"));
        }
    }
}

fn render_help_row(width: i32, m: &HelpBindingMatch) -> Vec<String> {
    const GAP: usize = 2;
    let label = m.binding.keys().join(", ");
    let description = m.description();
    let st = styles::current();
    let key_style = &st.highlight_white_style;
    let desc_style = &st.secondary_style;
    if width < 8 {
        let mut keys = render_help_text(&label, width, key_style, &m.keys);
        keys.extend(render_help_text(&description, width, desc_style, &m.desc));
        return keys;
    }
    let key_width = 19.min(width / 3);
    let keys = render_help_text(&label, key_width, key_style, &m.keys);
    let descriptions = render_help_text(
        &description,
        width - key_width - GAP as i32,
        desc_style,
        &m.desc,
    );
    let n = keys.len().max(descriptions.len());
    let mut lines = vec![String::new(); n];
    for (i, line) in lines.iter_mut().enumerate() {
        let mut padding = key_width as usize + GAP;
        if let Some(k) = keys.get(i) {
            *line = k.clone();
            padding = padding.saturating_sub(lipgloss::width(k));
        }
        if let Some(d) = descriptions.get(i) {
            line.push_str(&" ".repeat(padding));
            line.push_str(d);
        }
    }
    lines
}

pub(crate) fn render_help_text(
    text: &str,
    width: i32,
    style: &Style,
    spans: &[HelpSpan],
) -> Vec<String> {
    let wrapped = lipgloss::wrap(text, width.max(1) as usize, "");
    let mut lines: Vec<String> = wrapped.split('\n').map(String::from).collect();
    let mut offset = 0usize;
    for line in &mut lines {
        if !spans.is_empty() && !line.is_empty() {
            if let Some(start) = text[offset..].find(line.as_str()) {
                offset += start;
                let plain_len = line.len();
                *line = render_help_highlights(line, offset, style, spans);
                offset += plain_len;
                continue;
            }
        }
        *line = style.render(line);
    }
    lines
}

fn render_help_highlights(line: &str, offset: usize, style: &Style, spans: &[HelpSpan]) -> String {
    let st = styles::current();
    let highlight = style.clone().foreground(st.highlight).underline(true);
    let mut out = String::new();
    let mut pos = 0usize;
    for span in spans {
        let start = pos.max(span.start.saturating_sub(offset));
        let end = line.len().min(span.end.saturating_sub(offset));
        if start >= end {
            continue;
        }
        if pos < start {
            out.push_str(&style.render(&line[pos..start]));
        }
        out.push_str(&highlight.render(&line[start..end]));
        pos = end;
    }
    if pos < line.len() {
        out.push_str(&style.render(&line[pos..]));
    }
    out
}

impl Sizeable for HelpDialog {
    fn set_size(&mut self, width: usize, height: usize) -> Cmd {
        self.scroll.set_size(width, height)
    }
}

impl Model for HelpDialog {
    fn init(&mut self) -> Cmd {
        Cmd::none()
    }

    fn update(&mut self, msg: Msg) -> Cmd {
        if let Some(k) = msg.downcast_ref::<KeyPressMsg>() {
            if !k.0.text.is_empty() {
                return self.update_input(&msg);
            }
            let (handled, cmd) = self.scroll.scrollview.update(&msg);
            if handled {
                return cmd;
            }
            if key::matches(k, &[&self.scroll.close_key]) {
                return close_dialog_cmd();
            }
            return self.update_input(&msg);
        }
        if msg.is::<PasteMsg>() {
            return self.update_input(&msg);
        }
        if msg.is::<ThemeChangedMsg>() {
            self.input
                .set_styles(styles::current().dialog_input_style.clone());
        }
        self.scroll.update(msg)
    }

    fn view(&mut self) -> String {
        let (dialog_width, content_width) = self.scroll.dialog_width();
        let max_viewport = self.scroll.max_viewport();
        let all_lines = self.render_content(content_width, max_viewport);

        let header_end = self.scroll.header_lines.max(0) as usize;
        let content_lines = all_lines.get(header_end..).unwrap_or(&[]).to_vec();
        let viewport = content_lines.len().min(max_viewport.max(0) as usize);

        let region_width = content_width + self.scroll.scrollview.reserved_cols() as i32;
        self.scroll
            .scrollview
            .set_size(region_width.max(0) as usize, viewport);

        let (dialog_row, dialog_col) = self.scroll.position();
        self.scroll
            .scrollview
            .set_position(dialog_col + 3, dialog_row + 2 + self.scroll.header_lines);
        self.scroll
            .scrollview
            .set_content(content_lines.clone(), content_lines.len());

        let scroll_out = self.scroll.scrollview.view();
        let mut scroll_out_lines: Vec<String> =
            scroll_out.split('\n').map(str::to_string).collect();
        while scroll_out_lines.len() < viewport {
            scroll_out_lines.push(String::new());
        }
        scroll_out_lines.truncate(viewport);

        let mut parts: Vec<String> = Vec::with_capacity(header_end + viewport + 2);
        parts.extend(all_lines.iter().take(header_end).cloned());
        parts.extend(scroll_out_lines);
        parts.push(String::new());
        parts.push(crate::dialog::base::render_help_keys(
            region_width,
            &self.scroll.help_keys,
        ));

        let height = self.scroll.dialog_height(content_lines.len() as i32);
        let refs: Vec<&str> = parts.iter().map(String::as_str).collect();
        let content = lipgloss::join_vertical(lipgloss::Position::Left, &refs);
        let st = styles::current();
        let mut style = st
            .dialog_style
            .clone()
            .width(dialog_width.max(0) as usize)
            .padding(&[1, 2]);
        if height > 0 {
            style = style.height(height as usize).max_height(height as usize);
        }
        style.render(&content)
    }
}

impl Dialog for HelpDialog {
    fn position(&mut self) -> (i32, i32) {
        self.scroll.position()
    }

    fn as_any_mut(&mut self) -> &mut dyn Any {
        self
    }

    fn active_scrollview(&mut self) -> Option<&mut scrollview::Model> {
        Some(&mut self.scroll.scrollview)
    }
}

/// Describes common modal controls for the contextual Help overlay
/// (`ContextHelp`).
pub fn context_help(d: &mut dyn Dialog) -> HelpSection {
    let binding = |mut b: Binding, description: &str| -> Binding {
        b.set_help("", description);
        b
    };
    let picker = |title: &str, keys: &PickerKeyMap, action: &str| -> HelpSection {
        HelpSection {
            title: title.to_string(),
            note: "Type to filter; Ctrl+h or Backspace deletes text.".to_string(),
            bindings: vec![
                binding(keys.up.clone(), "Move up"),
                binding(keys.down.clone(), "Move down"),
                binding(keys.enter.clone(), action),
                binding(keys.escape.clone(), "Close"),
            ],
        }
    };

    let any = d.as_any_mut();
    if let Some(cp) = any.downcast_ref::<CommandPaletteDialog>() {
        return picker("Command palette", &cp.core.key_map, "Run selected command");
    }
    if let Some(mp) = any.downcast_ref::<ModelPickerDialog>() {
        let mut sec = picker("Model picker", &mp.core.key_map, "Choose selected model");
        sec.bindings.push(mp.refresh.clone());
        return sec;
    }
    if let Some(tp) = any.downcast_ref::<ThemePickerDialog>() {
        return picker("Theme picker", &tp.core.key_map, "Apply selected theme");
    }
    if let Some(fp) = any.downcast_ref::<FilePickerDialog>() {
        return picker(
            "File picker",
            &fp.core.key_map,
            "Open selected file or directory",
        );
    }
    if let Some(ec) = any.downcast_ref::<ExitConfirmationDialog>() {
        return HelpSection {
            title: "Exit confirmation".to_string(),
            note: String::new(),
            bindings: vec![
                binding(ec.key_map.yes.clone(), "Confirm exit"),
                binding(ec.key_map.no.clone(), "Keep session open"),
                binding(ec.key_map.esc.clone(), "Cancel"),
            ],
        };
    }

    HelpSection {
        title: "Open dialog".to_string(),
        note: "Use the controls shown in the underlying dialog. Chat shortcuts do not replace dialog keys.".to_string(),
        bindings: Vec::new(),
    }
}

#[cfg(test)]
#[path = "help_test.rs"]
mod help_test;
