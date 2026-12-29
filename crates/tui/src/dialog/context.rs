//! Port of `docker-agent/pkg/tui/dialog/context.go`.

use std::any::Any;
use std::path::Path;

use ruagent_support::path::shorten_home;

use crate::bubbles::key::{self, Binding};
use crate::clipboard;
use crate::components::notification;
use crate::components::scrollview;
use crate::components::toolcommon::format_token_count;
use crate::core::cmd_handler;
use crate::core::layout::{Model, Sizeable};
use crate::dialog::base::{
    center_position, close_dialog_cmd, render_help_keys, render_separator, render_title, BaseDialog,
};
use crate::dialog::common::dialog::Dialog;
use crate::dialog::cost::{accent_style, label_style, pad_right, section_style, value_style};
use crate::dialog::working_dir_picker::truncate_path;
use crate::lipgloss::{self, Color, Position, Style};
use crate::messages::{CompactSessionMsg, DropAttachedFileMsg};
use crate::styles;
use crate::tea::{self, Cmd, KeyPressMsg, Msg, WindowSizeMsg};

/// Aggregates the estimated token footprint of one slice of the context window
/// (`runtime.ContextCategory`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ContextCategory {
    pub tokens: i64,
    pub items: usize,
}

/// Describes one file contributing to the context window (`runtime.ContextFile`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ContextFile {
    pub path: String,
    pub tokens: i64,
    pub missing: bool,
}

/// Estimated composition of the prompt (`runtime.ContextBreakdown`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ContextBreakdown {
    pub system_prompt: ContextCategory,
    pub tool_definitions: ContextCategory,
    pub prompt_files: ContextCategory,
    pub messages: ContextCategory,
    pub tool_results: ContextCategory,
    pub compaction_summary: ContextCategory,
    pub prompt_file_items: Vec<ContextFile>,
    pub attached_files: Vec<ContextFile>,
    pub latest_compaction_summary: String,
    pub context_limit: i64,
    pub model: String,
    pub compaction_model: String,
    pub compaction_context_limit: i64,
    pub primary_context_limit: i64,
}

impl ContextBreakdown {
    pub fn total_tokens(&self) -> i64 {
        self.system_prompt.tokens
            + self.tool_definitions.tokens
            + self.prompt_files.tokens
            + self.messages.tokens
            + self.tool_results.tokens
            + self.compaction_summary.tokens
    }
}

/// One row of the `/context` team view (`runtime.LiveSession`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct LiveSession {
    pub session_id: String,
    pub agent_name: String,
    pub input_tokens: i64,
    pub output_tokens: i64,
    pub context_limit: i64,
    pub current: bool,
    pub compaction_model: String,
    pub primary_context_limit: i64,
}

impl LiveSession {
    pub fn used_tokens(&self) -> i64 {
        self.input_tokens + self.output_tokens
    }

    pub fn short_id(&self) -> &str {
        if self.session_id.len() <= 8 {
            &self.session_id
        } else {
            &self.session_id[..8]
        }
    }
}

#[derive(Debug, Clone)]
struct ContextDialogKeyMap {
    close: Binding,
    copy: Binding,
    up: Binding,
    down: Binding,
    drop: Binding,
    compact: Binding,
}

/// TUI dialog displaying the context-window composition (`contextDialog`).
pub(crate) struct ContextDialog {
    base: BaseDialog,
    pub(crate) breakdown: ContextBreakdown,
    live_sessions: Vec<LiveSession>,
    key_map: ContextDialogKeyMap,
    scrollview: scrollview::Model,
    pub(crate) selected: isize,
    pub(crate) row_lines: Vec<usize>,
}

/// Creates the `/context` dialog (`NewContextDialog`).
pub fn new_context_dialog(
    breakdown: Option<ContextBreakdown>,
    live_sessions: Vec<LiveSession>,
) -> Box<dyn Dialog> {
    let breakdown = breakdown.unwrap_or_default();
    let mut d = ContextDialog {
        base: BaseDialog::new(),
        breakdown,
        live_sessions,
        key_map: ContextDialogKeyMap {
            close: Binding::new()
                .with_keys(&["esc", "q"])
                .with_help("Esc", "close"),
            copy: Binding::new().with_keys(&["c"]).with_help("c", "copy"),
            up: Binding::new()
                .with_keys(&["up", "k"])
                .with_help("↑", "select"),
            down: Binding::new()
                .with_keys(&["down", "j"])
                .with_help("↓", "select"),
            drop: Binding::new()
                .with_keys(&["d", "x", "backspace", "delete"])
                .with_help("d", "drop"),
            compact: Binding::new()
                .with_keys(&["enter"])
                .with_help("Enter", "compact"),
        },
        scrollview: scrollview::Model::new()
            .with_key_map(Some(scrollview::read_only_scroll_key_map()))
            .with_reserve_scrollbar_space(true),
        selected: -1,
        row_lines: Vec::new(),
    };
    if d.selectable_count() > 0 {
        d.selected = 0;
    }
    Box::new(d)
}

impl ContextDialog {
    pub(crate) fn selectable_count(&self) -> usize {
        self.live_sessions.len() + self.breakdown.attached_files.len()
    }

    fn selected_live_session(&self) -> Option<&LiveSession> {
        if self.selected >= 0 && (self.selected as usize) < self.live_sessions.len() {
            self.live_sessions.get(self.selected as usize)
        } else {
            None
        }
    }

    pub(crate) fn selected_attached_index(&self) -> Option<usize> {
        if self.selected < self.live_sessions.len() as isize {
            return None;
        }
        let idx = (self.selected as usize) - self.live_sessions.len();
        if idx < self.breakdown.attached_files.len() {
            Some(idx)
        } else {
            None
        }
    }

    fn handle_key(&mut self, msg: &KeyPressMsg) -> Option<Cmd> {
        let selectable = self.selectable_count() > 0;
        if key::matches(msg, &[&self.key_map.close]) {
            return Some(close_dialog_cmd());
        }
        if key::matches(msg, &[&self.key_map.copy]) {
            let _ = clipboard::write(&self.render_plain_text());
            return Some(notification::success_cmd(
                "Context breakdown copied to clipboard.",
            ));
        }
        if key::matches(msg, &[&self.key_map.up]) && selectable {
            self.move_selection(-1);
            return Some(Cmd::none());
        }
        if key::matches(msg, &[&self.key_map.down]) && selectable {
            self.move_selection(1);
            return Some(Cmd::none());
        }
        if key::matches(msg, &[&self.key_map.compact]) && !self.live_sessions.is_empty() {
            return Some(self.compact_selected());
        }
        if key::matches(msg, &[&self.key_map.drop]) {
            if let Some(idx) = self.selected_attached_index() {
                return Some(self.drop_selected(idx));
            }
        }
        None
    }

    fn move_selection(&mut self, delta: isize) {
        let n = self.selectable_count() as isize;
        if n == 0 {
            return;
        }
        self.selected = (self.selected + delta).clamp(0, n - 1);
        let idx = self.selected as usize;
        if idx < self.row_lines.len() {
            self.scrollview.ensure_line_visible(self.row_lines[idx]);
        }
    }

    fn compact_selected(&self) -> Cmd {
        let Some(row) = self.selected_live_session() else {
            return Cmd::none();
        };
        tea::sequence(vec![
            close_dialog_cmd(),
            cmd_handler(CompactSessionMsg {
                additional_prompt: String::new(),
                session_id: row.session_id.clone(),
                agent_name: row.agent_name.clone(),
            }),
        ])
    }

    fn drop_selected(&mut self, idx: usize) -> Cmd {
        let path = self.breakdown.attached_files.remove(idx).path;
        let n = self.selectable_count() as isize;
        if self.selected >= n {
            self.selected = n - 1;
        }
        cmd_handler(DropAttachedFileMsg { path })
    }

    fn dialog_size(&self) -> (i32, i32, i32) {
        let dialog_width = self.base.compute_dialog_width(70, 50, 100);
        let max_height = (self.base.height() * 70 / 100).min(30);
        let content_width =
            self.base.content_width(dialog_width, 2) - self.scrollview.reserved_cols() as i32;
        (dialog_width, max_height, content_width)
    }

    fn render_content(&mut self, content_width: i32, max_height: i32) -> String {
        let st = styles::current();
        let rows = context_rows(&self.breakdown);
        let scale = scale_tokens(&self.breakdown);

        let mut header = render_title(
            "Context Window",
            content_width,
            st.dialog_title_style.clone(),
        );
        let meta = context_header_meta(&self.breakdown);
        if !meta.is_empty() {
            header.push('\n');
            header.push_str(
                &st.dialog_options_style
                    .clone()
                    .width(content_width.max(0) as usize)
                    .render(&meta),
            );
        }
        let compaction_meta = context_compaction_meta(&self.breakdown);
        if !compaction_meta.is_empty() {
            header.push('\n');
            header.push_str(
                &st.warning_style
                    .clone()
                    .width(content_width.max(0) as usize)
                    .render(&compaction_meta),
            );
        }

        let mut lines = vec![
            header,
            render_separator(content_width),
            String::new(),
            render_context_bar(&rows, scale, content_width),
            st.muted_style.render(&usage_summary(&self.breakdown)),
            String::new(),
        ];

        let label_width = context_label_width(&rows);
        let colors = category_colors();
        for (i, row) in rows.iter().enumerate() {
            lines.push(render_context_row(
                row,
                scale,
                label_width,
                marker_color(i, row, &colors),
            ));
        }

        self.row_lines.clear();
        self.append_live_sessions(&mut lines);
        self.append_inventory(&mut lines, scale, content_width);
        self.append_compaction_summary(&mut lines, content_width);

        lines.push(String::new());
        lines.extend(wrap_muted_lines(CONTEXT_ESTIMATE_NOTE, content_width));
        if !self.live_sessions.is_empty() {
            lines.extend(wrap_muted_lines(CONTEXT_COMPACT_NOTE, content_width));
        }
        if !self.breakdown.attached_files.is_empty() {
            lines.extend(wrap_muted_lines(CONTEXT_DROP_NOTE, content_width));
        }

        self.apply_scrolling(&lines, content_width, max_height)
    }

    fn append_live_sessions(&mut self, lines: &mut Vec<String>) {
        if self.live_sessions.is_empty() {
            return;
        }
        lines.push(String::new());
        lines.push(section_style().render("Live sessions"));
        let label_width = live_agent_label_width(&self.live_sessions);
        for (i, sess) in self.live_sessions.iter().enumerate() {
            self.row_lines.push(lines.len() - CONTEXT_HEADER_LINES);
            lines.push(render_live_session_row(
                sess,
                label_width,
                i as isize == self.selected,
            ));
        }
    }

    fn append_inventory(&mut self, lines: &mut Vec<String>, scale: i64, content_width: i32) {
        let label_width = file_label_width(&self.breakdown);

        if !self.breakdown.attached_files.is_empty() {
            lines.push(String::new());
            lines.push(section_style().render("Attached files"));
            for (i, file) in self.breakdown.attached_files.iter().enumerate() {
                self.row_lines.push(lines.len() - CONTEXT_HEADER_LINES);
                let selected = (self.live_sessions.len() + i) as isize == self.selected;
                lines.push(render_context_file_row(
                    file,
                    scale,
                    label_width,
                    content_width,
                    selected,
                ));
            }
        }
        if !self.breakdown.prompt_file_items.is_empty() {
            lines.push(String::new());
            lines.push(section_style().render("Prompt files"));
            for file in &self.breakdown.prompt_file_items {
                lines.push(render_context_file_row(
                    file,
                    scale,
                    label_width,
                    content_width,
                    false,
                ));
            }
        }
    }

    pub(crate) fn append_compaction_summary(&self, lines: &mut Vec<String>, content_width: i32) {
        let summary = &self.breakdown.latest_compaction_summary;
        if summary.is_empty() {
            return;
        }
        lines.push(String::new());
        lines.push(section_style().render(CONTEXT_SUMMARY_SECTION));
        lines.extend(wrap_text_lines(summary, content_width));
    }

    fn apply_scrolling(
        &mut self,
        all_lines: &[String],
        content_width: i32,
        max_height: i32,
    ) -> String {
        const FOOTER_LINES: i32 = 2;

        let header_rows =
            lipgloss::height(&all_lines[0]) as i32 + (CONTEXT_HEADER_LINES as i32 - 1);
        let visible_lines = (max_height - header_rows - FOOTER_LINES - 4).max(1) as usize;
        let content_lines = all_lines[CONTEXT_HEADER_LINES..].to_vec();

        let region_width = content_width + self.scrollview.reserved_cols() as i32;
        self.scrollview
            .set_size(region_width.max(0) as usize, visible_lines);

        let (dialog_row, dialog_col) = self.position();
        self.scrollview
            .set_position(dialog_col + 3, dialog_row + 2 + header_rows);
        let len = content_lines.len();
        self.scrollview.set_content(content_lines, len);

        let help = self.help_keys();
        let mut parts: Vec<String> = Vec::with_capacity(CONTEXT_HEADER_LINES + 3);
        parts.extend_from_slice(&all_lines[..CONTEXT_HEADER_LINES]);
        parts.push(self.scrollview.view());
        parts.push(String::new());
        parts.push(render_help_keys(region_width, &help));
        let refs: Vec<&str> = parts.iter().map(String::as_str).collect();
        lipgloss::join_vertical(Position::Left, &refs)
    }

    fn help_keys(&self) -> Vec<String> {
        let mut keys = if self.selectable_count() > 0 {
            vec!["↑↓", "select"]
        } else {
            vec!["↑↓", "scroll"]
        };
        if !self.live_sessions.is_empty() {
            keys.extend_from_slice(&["Enter", "compact"]);
        }
        if !self.breakdown.attached_files.is_empty() {
            keys.extend_from_slice(&["d", "drop"]);
        }
        keys.extend_from_slice(&["c", "copy", "Esc", "close"]);
        keys.into_iter().map(String::from).collect()
    }

    pub(crate) fn render_plain_text(&self) -> String {
        let b = &self.breakdown;
        let rows = context_rows(b);
        let scale = scale_tokens(b);
        let label_width = context_label_width(&rows);

        let mut lines = vec!["Context Window".to_string()];
        let meta = context_header_meta(b);
        if !meta.is_empty() {
            lines.push(meta);
        }
        let compaction_meta = context_compaction_meta(b);
        if !compaction_meta.is_empty() {
            lines.push(compaction_meta);
        }
        lines.push(String::new());
        lines.push(usage_summary(b));
        lines.push(String::new());

        for row in &rows {
            let padded_label = format!(
                "{}{}",
                row.label,
                " ".repeat(label_width.saturating_sub(row.label.len()))
            );
            let mut line = format!(
                "{}  {:<8} {:>4}",
                padded_label,
                format_token_count(row.tokens),
                percent_label(row.tokens, scale)
            );
            let suffix = row.items_suffix();
            if !suffix.is_empty() {
                line.push_str("  ");
                line.push_str(&suffix);
            }
            lines.push(line);
        }

        if !self.live_sessions.is_empty() {
            lines.push(String::new());
            lines.push("Live sessions".to_string());
            for sess in &self.live_sessions {
                lines.push(plain_live_session_line(sess));
            }
        }

        if !b.attached_files.is_empty() {
            lines.push(String::new());
            lines.push("Attached files".to_string());
            for file in &b.attached_files {
                lines.push(plain_file_line(file, scale));
            }
        }
        if !b.prompt_file_items.is_empty() {
            lines.push(String::new());
            lines.push("Prompt files".to_string());
            for file in &b.prompt_file_items {
                lines.push(plain_file_line(file, scale));
            }
        }

        if !b.latest_compaction_summary.is_empty() {
            lines.push(String::new());
            lines.push(CONTEXT_SUMMARY_SECTION.to_string());
            lines.push(b.latest_compaction_summary.clone());
        }

        lines.push(String::new());
        lines.push(CONTEXT_ESTIMATE_NOTE.to_string());
        lines.join("\n")
    }
}

#[derive(Debug, Clone)]
pub(crate) struct ContextRow {
    pub(crate) label: &'static str,
    pub(crate) tokens: i64,
    pub(crate) items: usize,
    pub(crate) noun: &'static str,
    pub(crate) free: bool,
}

impl ContextRow {
    fn items_suffix(&self) -> String {
        if self.free || self.items == 0 {
            return String::new();
        }
        let plural = if self.items > 1 { "s" } else { "" };
        format!("({} {}{plural})", self.items, self.noun)
    }
}

pub(crate) fn context_rows(b: &ContextBreakdown) -> Vec<ContextRow> {
    let mut rows = vec![
        ContextRow {
            label: "System prompt",
            tokens: b.system_prompt.tokens,
            items: b.system_prompt.items,
            noun: "message",
            free: false,
        },
        ContextRow {
            label: "Tool definitions",
            tokens: b.tool_definitions.tokens,
            items: b.tool_definitions.items,
            noun: "tool",
            free: false,
        },
        ContextRow {
            label: "Prompt files",
            tokens: b.prompt_files.tokens,
            items: b.prompt_files.items,
            noun: "file",
            free: false,
        },
        ContextRow {
            label: "Messages",
            tokens: b.messages.tokens,
            items: b.messages.items,
            noun: "message",
            free: false,
        },
        ContextRow {
            label: "Tool results",
            tokens: b.tool_results.tokens,
            items: b.tool_results.items,
            noun: "result",
            free: false,
        },
        ContextRow {
            label: "Compaction summary",
            tokens: b.compaction_summary.tokens,
            items: b.compaction_summary.items,
            noun: "summary",
            free: false,
        },
    ];
    let free = b.context_limit - b.total_tokens();
    if b.context_limit > 0 && free > 0 {
        rows.push(ContextRow {
            label: "Free space",
            tokens: free,
            items: 0,
            noun: "",
            free: true,
        });
    }
    rows
}

pub(crate) fn scale_tokens(b: &ContextBreakdown) -> i64 {
    if b.context_limit > 0 {
        b.context_limit.max(b.total_tokens())
    } else {
        b.total_tokens()
    }
}

pub(crate) fn percent_label(tokens: i64, scale: i64) -> String {
    if tokens <= 0 || scale <= 0 {
        return "-".to_string();
    }
    let pct = (tokens as f64) / (scale as f64) * 100.0;
    if pct < 1.0 {
        return "<1%".to_string();
    }
    format!("{pct:.0}%")
}

const CONTEXT_BAR_FILLED: &str = "█";
const CONTEXT_BAR_FREE: &str = "░";
const CONTEXT_ROW_MARKER: &str = "■";

const CONTEXT_HEADER_LINES: usize = 3;

const CONTEXT_ESTIMATE_NOTE: &str =
    "Token counts are estimates; the provider's tokenizer may count differently.";
const CONTEXT_DROP_NOTE: &str =
    "Dropping a file removes it from the session's attachment list (sub-agents and skills stop receiving it); content already inlined in past messages stays until compaction.";
const CONTEXT_COMPACT_NOTE: &str =
    "Press Enter to compact the selected live session; sub-agent compactions run at the session's next safe point.";
pub(crate) const CONTEXT_SUMMARY_SECTION: &str = "Latest compaction summary";

fn category_colors() -> [Color; 6] {
    let st = styles::current();
    [
        st.moby_blue,
        st.info,
        st.badge_purple,
        st.success,
        st.warning,
        st.error,
    ]
}

fn live_agent_label_width(rows: &[LiveSession]) -> usize {
    rows.iter()
        .map(|r| lipgloss::width(&r.agent_name))
        .max()
        .unwrap_or(0)
        .clamp(4, 24)
}

fn render_live_session_row(row: &LiveSession, label_width: usize, selected: bool) -> String {
    let st = styles::current();
    let (prefix, name_style) = if selected {
        (
            accent_style().render("▶ "),
            label_style().foreground(st.highlight),
        )
    } else {
        ("  ".to_string(), label_style())
    };
    let name = truncate_name(&row.agent_name, label_width);
    let pad = " ".repeat(label_width.saturating_sub(lipgloss::width(&name)));
    let mut line = format!(
        "{prefix}{}{pad}  {}  {}",
        name_style.render(&name),
        st.muted_style.render(row.short_id()),
        value_style().render(&live_session_budget(row))
    );
    if row.current {
        line.push_str("  ");
        line.push_str(&st.muted_style.render("(current)"));
    }
    line
}

fn live_session_budget(row: &LiveSession) -> String {
    let used = row.used_tokens();
    if row.context_limit <= 0 {
        return format!("{} tokens, limit unknown", format_token_count(used));
    }
    format!(
        "{} of {} ({})",
        format_token_count(used),
        format_token_count(row.context_limit),
        percent_label(used, row.context_limit)
    )
}

pub(crate) fn file_label_width(b: &ContextBreakdown) -> usize {
    let width = b
        .attached_files
        .iter()
        .chain(b.prompt_file_items.iter())
        .map(|f| {
            let base = Path::new(&f.path)
                .file_name()
                .map(|n| n.to_string_lossy())
                .unwrap_or_default();
            lipgloss::width(&base)
        })
        .max()
        .unwrap_or(0);
    width.clamp(4, 24)
}

pub(crate) fn truncate_name(name: &str, max_width: usize) -> String {
    if lipgloss::width(name) <= max_width {
        return name.to_string();
    }
    let mut chars: Vec<char> = name.chars().collect();
    while !chars.is_empty() {
        let candidate: String = chars.iter().collect();
        if lipgloss::width(&candidate) < max_width {
            break;
        }
        chars.pop();
    }
    let mut out: String = chars.into_iter().collect();
    out.push('…');
    out
}

fn render_context_file_row(
    file: &ContextFile,
    scale: i64,
    label_width: usize,
    content_width: i32,
    selected: bool,
) -> String {
    let st = styles::current();
    let (prefix, name_style) = if selected {
        (
            accent_style().render("▶ "),
            label_style().foreground(st.highlight),
        )
    } else {
        ("  ".to_string(), label_style())
    };
    let base = Path::new(&file.path)
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    let name = truncate_name(&base, label_width);
    let pad = " ".repeat(label_width.saturating_sub(lipgloss::width(&name)));

    let mut line = format!(
        "{prefix}{}{pad}  {}  {}",
        name_style.render(&name),
        value_style().render(&pad_right(&file_tokens_label(file))),
        value_style().render(&format!("{:>4}", percent_label(file.tokens, scale)))
    );

    let avail = content_width - lipgloss::width(&line) as i32 - 2;
    let suffix = file_path_suffix(file, avail);
    if !suffix.is_empty() {
        line.push_str("  ");
        line.push_str(&suffix);
    }
    line
}

fn file_tokens_label(file: &ContextFile) -> String {
    if file.tokens <= 0 {
        "-".to_string()
    } else {
        format_token_count(file.tokens)
    }
}

fn file_path_suffix(file: &ContextFile, mut available: i32) -> String {
    const MISSING_MARK: &str = "(missing)";
    let st = styles::current();
    let mut parts = Vec::new();
    if file.missing {
        available -= lipgloss::width(MISSING_MARK) as i32 + 1;
    }
    if available >= 8 {
        parts.push(
            st.muted_style
                .render(&truncate_path(&shorten_home(&file.path), available)),
        );
    }
    if file.missing {
        parts.push(st.error_style.render(MISSING_MARK));
    }
    parts.join(" ")
}

fn wrap_muted_lines(text: &str, width: i32) -> Vec<String> {
    styles::current()
        .muted_style
        .clone()
        .width(width.max(0) as usize)
        .render(text)
        .split('\n')
        .map(String::from)
        .collect()
}

fn wrap_text_lines(text: &str, width: i32) -> Vec<String> {
    Style::default()
        .width(width.max(0) as usize)
        .render(text)
        .split('\n')
        .map(String::from)
        .collect()
}

fn marker_color(i: usize, row: &ContextRow, colors: &[Color]) -> Color {
    if row.free || i >= colors.len() {
        styles::current().text_muted_gray
    } else {
        colors[i]
    }
}

fn context_header_meta(b: &ContextBreakdown) -> String {
    let mut parts = Vec::new();
    if !b.model.is_empty() {
        parts.push(b.model.clone());
    }
    if b.context_limit <= 0 {
        parts.push("context limit unknown".to_string());
    } else if b.primary_context_limit == 0
        && b.compaction_context_limit > 0
        && b.context_limit == b.compaction_context_limit
    {
        parts.push(format!(
            "limit: {} tokens (from compaction model)",
            format_token_count(b.context_limit)
        ));
    } else {
        parts.push(format!(
            "limit: {} tokens",
            format_token_count(b.context_limit)
        ));
    }
    parts.join("  •  ")
}

fn context_compaction_meta(b: &ContextBreakdown) -> String {
    if b.compaction_context_limit <= 0 || b.compaction_context_limit >= b.primary_context_limit {
        return String::new();
    }
    format!(
        "compaction cap: {} • {} tokens",
        b.compaction_model,
        format_token_count(b.compaction_context_limit)
    )
}

fn usage_summary(b: &ContextBreakdown) -> String {
    let total = b.total_tokens();
    if b.context_limit <= 0 {
        return format!("~{} tokens estimated", format_token_count(total));
    }
    format!(
        "~{} of {} tokens ({})",
        format_token_count(total),
        format_token_count(b.context_limit),
        percent_label(total, scale_tokens(b))
    )
}

pub(crate) fn render_context_bar(rows: &[ContextRow], scale: i64, bar_width: i32) -> String {
    if bar_width < 1 || scale <= 0 {
        return String::new();
    }
    let colors = category_colors();
    let mut bar = String::new();
    let mut cells = 0i32;
    let mut cum = 0i64;
    for (i, row) in rows.iter().enumerate() {
        if row.free {
            continue;
        }
        cum += row.tokens;
        let end = ((cum as f64) / (scale as f64) * (bar_width as f64)) as i32;
        let n = end.min(bar_width) - cells;
        if n > 0 {
            bar.push_str(
                &Style::default()
                    .foreground(marker_color(i, row, &colors))
                    .render(&CONTEXT_BAR_FILLED.repeat(n as usize)),
            );
            cells += n;
        }
    }
    let rem = bar_width - cells;
    if rem > 0 {
        bar.push_str(
            &styles::current()
                .muted_style
                .render(&CONTEXT_BAR_FREE.repeat(rem as usize)),
        );
    }
    bar
}

fn context_label_width(rows: &[ContextRow]) -> usize {
    rows.iter().map(|r| r.label.len()).max().unwrap_or(0)
}

fn render_context_row(
    row: &ContextRow,
    scale: i64,
    label_width: usize,
    marker_col: Color,
) -> String {
    let st = styles::current();
    let marker = Style::default()
        .foreground(marker_col)
        .render(CONTEXT_ROW_MARKER);
    let label_padded = format!(
        "{}{}",
        row.label,
        " ".repeat(label_width.saturating_sub(row.label.len()))
    );
    let label = if row.free {
        st.muted_style.render(&label_padded)
    } else {
        label_style().render(&label_padded)
    };
    let mut line = format!(
        "{marker} {label}  {}  {}",
        value_style().render(&pad_right(&format_token_count(row.tokens))),
        value_style().render(&format!("{:>4}", percent_label(row.tokens, scale)))
    );
    let suffix = row.items_suffix();
    if !suffix.is_empty() {
        line.push_str("  ");
        line.push_str(&st.muted_style.render(&suffix));
    }
    line
}

fn plain_file_line(file: &ContextFile, scale: i64) -> String {
    let mut line = format!(
        "{:<8} {:>4}  {}",
        file_tokens_label(file),
        percent_label(file.tokens, scale),
        file.path
    );
    if file.missing {
        line.push_str(" (missing)");
    }
    line
}

fn plain_live_session_line(row: &LiveSession) -> String {
    let mut line = format!(
        "{}  {}  {}",
        row.agent_name,
        row.short_id(),
        live_session_budget(row)
    );
    if row.current {
        line.push_str(" (current)");
    }
    line
}

impl Sizeable for ContextDialog {
    fn set_size(&mut self, width: usize, height: usize) -> Cmd {
        self.base.set_size(width as i32, height as i32)
    }
}

impl Model for ContextDialog {
    fn init(&mut self) -> Cmd {
        Cmd::none()
    }

    fn update(&mut self, msg: Msg) -> Cmd {
        if let Some(k) = msg.downcast_ref::<KeyPressMsg>() {
            if let Some(cmd) = self.handle_key(k) {
                return cmd;
            }
        }
        let (handled, cmd) = self.scrollview.update(&msg);
        if handled {
            return cmd;
        }
        if let Some(ws) = msg.downcast_ref::<WindowSizeMsg>() {
            return self.set_size(ws.width, ws.height);
        }
        Cmd::none()
    }

    fn view(&mut self) -> String {
        let (dialog_width, max_height, content_width) = self.dialog_size();
        let content = self.render_content(content_width, max_height);
        styles::current()
            .dialog_style
            .clone()
            .padding(&[1, 2])
            .width(dialog_width.max(0) as usize)
            .render(&content)
    }
}

impl Dialog for ContextDialog {
    fn position(&mut self) -> (i32, i32) {
        let (dialog_width, max_height, _) = self.dialog_size();
        center_position(
            self.base.width(),
            self.base.height(),
            dialog_width,
            max_height,
        )
    }

    fn as_any_mut(&mut self) -> &mut dyn Any {
        self
    }

    fn active_scrollview(&mut self) -> Option<&mut scrollview::Model> {
        Some(&mut self.scrollview)
    }
}

#[cfg(test)]
#[path = "context_test.rs"]
mod context_test;
