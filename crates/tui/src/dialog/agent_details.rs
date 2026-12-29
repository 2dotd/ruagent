//! Port of `docker-agent/pkg/tui/dialog/agent_details.go`.

use std::any::Any;
use std::collections::BTreeMap;

use ruagent_runtime::runtime::event::{AgentDetails, Usage};

use crate::components::scrollview;
use crate::components::toolcommon::{
    format_cost_precise, format_token_count, thinking_gauge_value, truncate_text, wrap_lines_words,
};
use crate::core::layout::{Model, Sizeable};
use crate::dialog::base::{render_separator, render_title};
use crate::dialog::common::dialog::Dialog;
use crate::dialog::readonly_scroll_dialog::{ReadOnlyScrollDialog, ReadOnlyScrollDialogSize};
use crate::dialog::tools::toolset_kind_label;
use crate::lipgloss::{self, Style};
use crate::styles;
use crate::tea::{Cmd, Msg};

const TOOLSET_GLYPH_STARTED: &str = "●";
const TOOLSET_GLYPH_STOPPED: &str = "○";
const TOOLSET_GLYPH_ERROR: &str = "⚠";

pub const EXECUTION_MODE_HARNESS: &str = "harness";

/// Execution capabilities of an agent (`inspection.ExecutionCapabilities`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ExecutionCapabilities {
    pub mode: String,
    pub tool_execution: String,
    pub tool_approval: String,
    pub budget_supported: bool,
    pub compaction_supported: bool,
    pub mid_turn_steering_supported: bool,
    pub prompt_hook_context_supported: bool,
}

/// Lifecycle state of a toolset (`inspection.ToolsetState`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum ToolsetState {
    #[default]
    Started,
    Stopped,
    Error,
}

/// Detailed toolset info (`inspection.ToolsetDetail`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ToolsetDetail {
    pub name: String,
    pub kind: String,
    pub state: ToolsetState,
    pub tools: Vec<String>,
}

/// Command entry metadata (`types.Command`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AgentCommandInfo {
    pub description: String,
    pub agent: String,
}

impl AgentCommandInfo {
    pub fn display_text(&self) -> &str {
        &self.description
    }
}

/// Inspector dataset for an agent (`inspection.AgentConfigInfo`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AgentConfigInfo {
    pub is_current: bool,
    pub fallbacks: Vec<String>,
    pub sub_agents: Vec<String>,
    pub handoffs: Vec<String>,
    pub skills: Vec<String>,
    pub max_iterations: usize,
    pub num_history_items: usize,
    pub max_consecutive_tool_calls: usize,
    pub options: Vec<String>,
    pub toolsets: Vec<ToolsetDetail>,
    pub execution_capabilities: Option<ExecutionCapabilities>,
    pub agent_execution_capabilities: Option<ExecutionCapabilities>,
    pub commands: BTreeMap<String, AgentCommandInfo>,
}

/// Read-only Agent Inspector dialog (`agentDetailsDialog`).
pub(crate) struct AgentDetailsDialog {
    scroll: ReadOnlyScrollDialog,
}

/// Creates the read-only Agent Inspector (`NewAgentDetailsDialog`).
pub fn new_agent_details_dialog(
    agent: AgentDetails,
    cfg: AgentConfigInfo,
    usage: Option<Usage>,
    cost: Option<f64>,
) -> Box<dyn Dialog> {
    let size = ReadOnlyScrollDialogSize {
        width_percent: 70,
        min_width: 50,
        max_width: 100,
        height_percent: 80,
        height_max: 40,
    };
    let scroll = ReadOnlyScrollDialog::new(
        size,
        Box::new(move |content_width, _max_height| {
            render_lines(&agent, &cfg, usage.as_ref(), cost, content_width)
        }),
    );

    Box::new(AgentDetailsDialog { scroll })
}

pub(crate) fn render_lines(
    agent: &AgentDetails,
    cfg: &AgentConfigInfo,
    usage: Option<&Usage>,
    cost: Option<f64>,
    content_width: i32,
) -> Vec<String> {
    let st = styles::current();
    let accent = styles::agent_accent_style_for(&agent.name).get_foreground();
    let title_style = st.dialog_title_style.clone().foreground(accent);

    let mut lines = vec![
        render_title(&agent.name, content_width, title_style),
        render_separator(content_width),
        String::new(),
    ];

    let desc = agent.description.trim();
    if !desc.is_empty() {
        for l in wrap_lines_words(desc, content_width as isize) {
            lines.push(st.muted_style.render(&l));
        }
        lines.push(String::new());
    }

    if cfg.is_current {
        let marker = st.success_style.render(TOOLSET_GLYPH_STARTED);
        lines.push(format!(
            "{marker} {}",
            st.muted_style.render("current agent")
        ));
        lines.push(String::new());
    }

    lines.extend(execution_lines(agent, cfg, content_width));
    lines.push(detail_field("Model", &model_text(agent)));
    if !cfg.fallbacks.is_empty() {
        lines.push(detail_field("Fallback", &cfg.fallbacks.join(", ")));
    }
    let gv = thinking_gauge_value(&agent.thinking);
    if !gv.is_empty() {
        lines.push(format!("{} {gv}", st.bold_style.render("Thinking:")));
    }
    if let Some(l) = context_line(usage) {
        lines.push(l);
    }
    if let Some(c) = cost {
        lines.push(detail_field("Cost", &format_cost_precise(c)));
    }

    lines.extend(inline_list(content_width, "Sub-agents", &cfg.sub_agents));
    lines.extend(inline_list(content_width, "Handoffs", &cfg.handoffs));
    lines.extend(inline_list(content_width, "Skills", &cfg.skills));

    if let Some(l) = limits_line(cfg) {
        lines.push(l);
    }
    if let Some(l) = options_line(cfg) {
        lines.push(l);
    }

    lines.extend(toolset_lines(cfg, content_width));
    lines.extend(command_lines(cfg, content_width));

    lines
}

fn execution_lines(
    _agent: &AgentDetails,
    cfg: &AgentConfigInfo,
    content_width: i32,
) -> Vec<String> {
    let capabilities = cfg
        .execution_capabilities
        .as_ref()
        .or(cfg.agent_execution_capabilities.as_ref());
    let Some(capabilities) = capabilities else {
        return Vec::new();
    };

    let mut lines = vec![
        detail_field("Execution", &capabilities.mode),
        detail_field("Tool execution", &capabilities.tool_execution),
        detail_field("Tool approval", &capabilities.tool_approval),
    ];

    for (label, supported) in [
        ("Budgets", capabilities.budget_supported),
        ("Native compaction", capabilities.compaction_supported),
        (
            "Mid-turn steering",
            capabilities.mid_turn_steering_supported,
        ),
        (
            "Prompt-hook context",
            capabilities.prompt_hook_context_supported,
        ),
    ] {
        let mut value = if supported {
            "supported".to_string()
        } else {
            "unsupported".to_string()
        };
        if supported && label == "Budgets" {
            value.push_str("; requires runtime configuration");
        }
        lines.push(detail_field(label, &value));
    }

    if capabilities.mode == EXECUTION_MODE_HARNESS {
        lines.extend(wrap_lines_words(
            "External tool events report actions; docker-agent does not approve them.",
            content_width as isize,
        ));
    }
    lines.push(String::new());
    lines
}

fn model_text(agent: &AgentDetails) -> String {
    if !agent.provider.is_empty() && !agent.model.is_empty() {
        format!("{}/{}", agent.provider, agent.model)
    } else if !agent.model.is_empty() {
        agent.model.clone()
    } else {
        agent.provider.clone()
    }
}

fn context_line(usage: Option<&Usage>) -> Option<String> {
    let usage = usage?;
    if usage.context_length <= 0 {
        return None;
    }
    let tokens = format_token_count(usage.context_length);
    if usage.context_limit <= 0 {
        return Some(detail_field("Context", &format!("{tokens} tokens")));
    }
    let percent = (usage.context_length as f64) / (usage.context_limit as f64) * 100.0;
    Some(detail_field(
        "Context",
        &format!(
            "{tokens} of {} tokens ({percent:.0}%)",
            format_token_count(usage.context_limit)
        ),
    ))
}

pub(crate) fn inline_list(content_width: i32, label: &str, items: &[String]) -> Vec<String> {
    if items.is_empty() {
        return Vec::new();
    }
    let st = styles::current();
    let prefix = format!("{label} ({}):", items.len());
    let full = format!("{prefix} {}", items.join(", "));
    let wrapped = wrap_lines_words(&full, content_width as isize);
    let mut out = Vec::with_capacity(wrapped.len());
    for (i, l) in wrapped.into_iter().enumerate() {
        if i == 0 {
            if let Some(rest) = l.strip_prefix(&prefix) {
                out.push(format!(
                    "{}{}",
                    st.bold_style.render(&prefix),
                    st.muted_style.render(rest)
                ));
                continue;
            }
        }
        out.push(st.muted_style.render(&l));
    }
    out
}

fn limits_line(cfg: &AgentConfigInfo) -> Option<String> {
    let mut parts = Vec::new();
    if cfg.max_iterations > 0 {
        parts.push(format!("max-iter {}", cfg.max_iterations));
    }
    if cfg.num_history_items > 0 {
        parts.push(format!("history {}", cfg.num_history_items));
    }
    if cfg.max_consecutive_tool_calls > 0 {
        parts.push(format!("max-tool-calls {}", cfg.max_consecutive_tool_calls));
    }
    if parts.is_empty() {
        return None;
    }
    Some(detail_field("Limits", &parts.join(" · ")))
}

fn options_line(cfg: &AgentConfigInfo) -> Option<String> {
    if cfg.options.is_empty() {
        return None;
    }
    Some(detail_field("Options", &cfg.options.join(" · ")))
}

fn toolset_lines(cfg: &AgentConfigInfo, content_width: i32) -> Vec<String> {
    if cfg.toolsets.is_empty() {
        return Vec::new();
    }
    let mut lines = vec![
        String::new(),
        section_heading(&format!("Toolsets ({})", cfg.toolsets.len())),
    ];
    for ts in &cfg.toolsets {
        lines.push(toolset_header_line(ts));
        lines.extend(toolset_tool_lines(content_width, ts));
    }
    lines
}

fn toolset_header_line(ts: &ToolsetDetail) -> String {
    let st = styles::current();
    let mut header = format!(
        "{} {}{}",
        toolset_state_glyph(ts.state),
        ts.name,
        st.muted_style
            .render(&format!(" ({})", toolset_kind_label(&ts.kind)))
    );
    if !ts.tools.is_empty() {
        header.push_str(
            &st.muted_style
                .render(&format!(" · {}", count_label(ts.tools.len(), "tool"))),
        );
    }
    header
}

fn toolset_tool_lines(content_width: i32, ts: &ToolsetDetail) -> Vec<String> {
    if ts.tools.is_empty() {
        return Vec::new();
    }
    let mut body = ts.tools.join(", ");
    if ts.state != ToolsetState::Started {
        body = format!("declared: {body}");
    }
    const INDENT: &str = "    ";
    let avail = content_width - INDENT.len() as i32;
    if avail <= 0 {
        return Vec::new();
    }
    let st = styles::current();
    wrap_lines_words(&body, avail as isize)
        .into_iter()
        .map(|l| format!("{INDENT}{}", st.muted_style.render(&l)))
        .collect()
}

fn toolset_state_glyph(state: ToolsetState) -> String {
    let st = styles::current();
    match state {
        ToolsetState::Error => st.warning_style.render(TOOLSET_GLYPH_ERROR),
        ToolsetState::Stopped => st.muted_style.render(TOOLSET_GLYPH_STOPPED),
        ToolsetState::Started => st.success_style.render(TOOLSET_GLYPH_STARTED),
    }
}

fn command_lines(cfg: &AgentConfigInfo, content_width: i32) -> Vec<String> {
    if cfg.commands.is_empty() {
        return Vec::new();
    }
    let st = styles::current();
    let mut lines = vec![
        String::new(),
        section_heading(&format!("Commands ({})", cfg.commands.len())),
    ];
    for (name, cmd) in &cfg.commands {
        let label = Style::default()
            .foreground(st.highlight)
            .render(&format!("  /{name}"));
        lines.push(label);
        let desc = cmd.display_text().trim();
        if !desc.is_empty() {
            const INDENT: &str = "    ";
            let available_width = content_width - lipgloss::width(INDENT) as i32;
            if available_width > 0 {
                lines.push(format!(
                    "{INDENT}{}",
                    st.muted_style
                        .render(&truncate_text(desc, available_width as isize))
                ));
            }
        }
    }
    lines
}

fn count_label(n: usize, noun: &str) -> String {
    if n == 1 {
        format!("1 {noun}")
    } else {
        format!("{n} {noun}s")
    }
}

fn detail_field(label: &str, value: &str) -> String {
    let st = styles::current();
    format!(
        "{} {}",
        st.bold_style.render(&format!("{label}:")),
        st.muted_style.render(value)
    )
}

fn section_heading(title: &str) -> String {
    let st = styles::current();
    Style::default()
        .bold(true)
        .foreground(st.text_secondary)
        .render(title)
}

impl Sizeable for AgentDetailsDialog {
    fn set_size(&mut self, width: usize, height: usize) -> Cmd {
        self.scroll.set_size(width, height)
    }
}

impl Model for AgentDetailsDialog {
    fn init(&mut self) -> Cmd {
        Cmd::none()
    }

    fn update(&mut self, msg: Msg) -> Cmd {
        self.scroll.update(msg)
    }

    fn view(&mut self) -> String {
        self.scroll.view()
    }
}

impl Dialog for AgentDetailsDialog {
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
#[path = "agent_details_test.rs"]
mod agent_details_test;
