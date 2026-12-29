//! Port of `docker-agent/pkg/tui/dialog/tools.go`.

use std::any::Any;

use ruagent_core::tools::Tool;
use ruagent_tools::lifecycle::State;
use ruagent_tools::status::ToolsetStatus;

use crate::components::scrollview;
use crate::components::toolcommon::truncate_text;
use crate::core::layout::{Model, Sizeable};
use crate::dialog::base::{render_separator, render_title};
use crate::dialog::common::dialog::Dialog;
use crate::dialog::readonly_scroll_dialog::{ReadOnlyScrollDialog, ReadOnlyScrollDialogSize};
use crate::lipgloss;
use crate::styles;
use crate::tea::{Cmd, Msg};

pub(crate) struct ToolsDialog {
    scroll: ReadOnlyScrollDialog,
    #[cfg(test)]
    toolsets: Vec<ToolsetStatus>,
    #[cfg(test)]
    tools: Vec<Tool>,
}

/// Creates the unified `/tools` dialog (`NewToolsDialog`).
pub fn new_tools_dialog(toolsets: Vec<ToolsetStatus>, mut tool_list: Vec<Tool>) -> Box<dyn Dialog> {
    tool_list.sort_by(|a, b| {
        a.category
            .to_lowercase()
            .cmp(&b.category.to_lowercase())
            .then_with(|| {
                a.display_name()
                    .to_lowercase()
                    .cmp(&b.display_name().to_lowercase())
            })
    });

    let ts_clone = toolsets.clone();
    let tl_clone = tool_list.clone();
    let size = ReadOnlyScrollDialogSize {
        width_percent: 70,
        min_width: 60,
        max_width: 120,
        height_percent: 80,
        height_max: 40,
    };
    let scroll = ReadOnlyScrollDialog::new(
        size,
        Box::new(move |content_width, _max_height| {
            render_lines(&ts_clone, &tl_clone, content_width)
        }),
    );

    Box::new(ToolsDialog {
        scroll,
        #[cfg(test)]
        toolsets,
        #[cfg(test)]
        tools: tool_list,
    })
}

impl ToolsDialog {
    #[cfg(test)]
    pub(crate) fn render_lines(&self, content_width: i32, _max_height: i32) -> Vec<String> {
        render_lines(&self.toolsets, &self.tools, content_width)
    }
}

fn render_lines(toolsets: &[ToolsetStatus], tools: &[Tool], content_width: i32) -> Vec<String> {
    let title = format!(
        "Tools ({} toolsets · {} tools)",
        toolsets.len(),
        tools.len()
    );
    let st = styles::current();
    let mut lines = vec![
        render_title(&title, content_width, st.dialog_title_style.clone()),
        render_separator(content_width),
        String::new(),
    ];

    lines.extend(render_toolsets(toolsets, content_width));
    lines.extend(render_tools(tools, content_width));
    lines
}

fn render_toolsets(toolsets: &[ToolsetStatus], content_width: i32) -> Vec<String> {
    let mut out = vec![section_header("Toolsets"), String::new()];

    if toolsets.is_empty() {
        out.push(format!(
            "  {}",
            styles::current()
                .muted_style
                .render("No toolsets configured.")
        ));
        out.push(String::new());
        return out;
    }

    let name_width = toolsets
        .iter()
        .map(|t| lipgloss::width(&t.name))
        .max()
        .unwrap_or(0);

    for ts in toolsets {
        out.extend(format_toolset_status(ts, name_width, content_width));
    }
    out.push(String::new());
    out
}

fn render_tools(tools: &[Tool], content_width: i32) -> Vec<String> {
    let mut out = vec![section_header("Tools"), String::new()];

    if tools.is_empty() {
        out.push(format!(
            "  {}",
            styles::current().muted_style.render("No tools available.")
        ));
        out.push(String::new());
        return out;
    }

    let st = styles::current();
    let mut last_category = String::new();
    for t in tools {
        let cat = if t.category.is_empty() {
            "Other"
        } else {
            &t.category
        };
        if cat != last_category {
            if !last_category.is_empty() {
                out.push(String::new());
            }
            out.push(format!(
                "  {}",
                st.base_style
                    .clone()
                    .bold(true)
                    .foreground(st.text_secondary)
                    .render(cat)
            ));
            last_category = cat.to_string();
        }

        let mut name = st
            .base_style
            .clone()
            .foreground(st.highlight)
            .render(&format!("    {}", t.display_name()));
        let desc = t.description.split('\n').next().unwrap_or("");
        if !desc.is_empty() {
            let separator = " • ";
            let separator_width = lipgloss::width(separator) as i32;
            let name_width = lipgloss::width(&name) as i32;
            let available_width = content_width - name_width - separator_width;
            if available_width > 0 {
                let truncated = truncate_text(desc, available_width as isize);
                name.push_str(&st.muted_style.render(&format!("{separator}{truncated}")));
            }
        }
        out.push(name);
    }
    out.push(String::new());
    out
}

fn section_header(label: &str) -> String {
    let st = styles::current();
    st.base_style
        .clone()
        .bold(true)
        .foreground(st.text_secondary)
        .render(label)
}

fn format_toolset_status(
    s: &ToolsetStatus,
    name_col_width: usize,
    _content_width: i32,
) -> Vec<String> {
    let st = styles::current();
    let mut name = st.bold_style.render(&s.name);
    let pad = name_col_width.saturating_sub(lipgloss::width(&s.name));
    if pad > 0 {
        name.push_str(&" ".repeat(pad));
    }
    let mut headline = format!("  {name} {}", format_state_badge(s.state));
    let kind = toolset_kind_label(&s.kind);
    if !kind.is_empty() {
        headline.push_str(&format!("  {}", st.muted_style.render(kind)));
    }
    let mut out = vec![headline];

    if let Some(err) = &s.last_error {
        let msg = truncate_runes(&err.to_string(), 240).replace('\n', " ");
        out.push(format!(
            "    {}",
            st.error_style.render(&format!("last_error: {msg}"))
        ));
    }

    if s.restart_count > 0 {
        out.push(format!(
            "    {}",
            st.muted_style
                .render(&format!("restarts: {}", s.restart_count))
        ));
    }

    out
}

pub(crate) fn toolset_kind_label(kind: &str) -> &str {
    if kind.is_empty() {
        "Built-in"
    } else {
        kind
    }
}

fn truncate_runes(s: &str, max_runes: usize) -> String {
    if max_runes == 0 {
        return String::new();
    }
    let mut chars = s.chars();
    let prefix: String = chars.by_ref().take(max_runes).collect();
    if chars.next().is_none() {
        s.to_string()
    } else {
        format!("{prefix}…")
    }
}

fn format_state_badge(s: State) -> String {
    let st = styles::current();
    let label = format!("[{s}]");
    match s {
        State::READY => st.success_style.render(&label),
        State::DEGRADED | State::RESTARTING | State::STARTING => st.warning_style.render(&label),
        State::FAILED => st.error_style.render(&label),
        State::STOPPED => st.muted_style.render(&label),
        _ => label,
    }
}

impl Sizeable for ToolsDialog {
    fn set_size(&mut self, width: usize, height: usize) -> Cmd {
        self.scroll.set_size(width, height)
    }
}

impl Model for ToolsDialog {
    fn init(&mut self) -> Cmd {
        self.scroll.init()
    }

    fn update(&mut self, msg: Msg) -> Cmd {
        self.scroll.update(msg)
    }

    fn view(&mut self) -> String {
        self.scroll.view()
    }
}

impl Dialog for ToolsDialog {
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

#[cfg(test)]
#[path = "tools_test.rs"]
mod tools_test;
