//! Port of `docker-agent/pkg/tui/dialog/toolconfirmation/tool_confirmation.go`.

use std::collections::BTreeMap;
use std::sync::Arc;

use ruagent_core::tools::{Tool, ToolCall};
use ruagent_runtime::runtime::{Event, ResumeRequest};

use crate::animation::TickMsg;
use crate::ansi;
use crate::components::toolconfirm::{self, Decision};
use crate::core::layout::{Model, Sizeable};
use crate::dialog::common::base::{
    content_end_row, handle_quit, render_help_keys, render_separator, style_with_width, BaseDialog,
};
use crate::dialog::common::dialog::{center_position, CloseDialogMsg, Dialog, OpenDialogMsg};
use crate::lipgloss::{self, Position};
use crate::messages::WheelCoalescedMsg;
use crate::service::{self, SessionStateReader};
use crate::styles;
use crate::tea::{
    self, Cmd, KeyPressMsg, Mouse, MouseButton, MouseClickMsg, MouseMotionMsg, MouseReleaseMsg,
    Msg, WindowSizeMsg,
};
use crate::types::ToolStatus;

use super::scroll_view::{ScrollableMessages, TranscriptScrollView};
use super::tool_rejection_reason::new_tool_rejection_reason_dialog;

const TOOL_CONFIRM_DIALOG_WIDTH_PERCENT: i32 = 70;
const TOOL_CONFIRM_DIALOG_HEIGHT_PERCENT: i32 = 80;
const TOOL_CONFIRM_MIN_SCROLL_HEIGHT: i32 = 5;
const TOOL_CONFIRM_EMPTY_LINES_BEFORE: i32 = 2;
const TOOL_CONFIRM_EMPTY_LINES_AFTER: i32 = 1;
const TOOL_CONFIRM_MIN_OPTION_WIDTH: i32 = 3;

/// `RuntimeResumeMsg` resumes the runtime with the user's decision.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RuntimeResumeMsg {
    pub request: ResumeRequest,
}

/// `Response` represents the user's response to tool confirmation.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Response {
    pub response: String,
}

/// The session-state surface the confirmation dialog needs: rendering the
/// tool call plus the session-wide approval flip for "all tools".
pub trait ConfirmationSessionState: SessionStateReader {
    fn set_yolo_mode(&self, enabled: bool);
}

impl ConfirmationSessionState for service::SessionState {
    fn set_yolo_mode(&self, enabled: bool) {
        service::SessionState::set_yolo_mode(self, enabled);
    }
}

impl ConfirmationSessionState for service::EmbeddedSessionState {
    fn set_yolo_mode(&self, enabled: bool) {
        service::EmbeddedSessionState::set_yolo_mode(self, enabled);
    }
}

/// Snapshot of the runtime's tool-call confirmation payload. Deviation: the
/// Rust runtime keeps the payload inline in [`Event::ToolCallConfirmation`]
/// and has no standalone event struct; use [`Self::from_runtime_event`] to
/// construct it from an `Event`.
#[derive(Debug, Clone, Default)]
pub struct ToolCallConfirmationEvent {
    pub tool_call: ToolCall,
    pub tool_definition: Tool,
    pub metadata: BTreeMap<String, String>,
}

impl ToolCallConfirmationEvent {
    pub fn from_runtime_event(event: &Event) -> Option<Self> {
        match event {
            Event::ToolCallConfirmation {
                tool_call,
                tool_definition,
                metadata,
                ..
            } => Some(Self {
                tool_call: tool_call.clone(),
                tool_definition: tool_definition.clone(),
                metadata: metadata.clone(),
            }),
            _ => None,
        }
    }
}

/// One clickable `<key> <label>` unit of the decision block. `start_x` /
/// `end_x` are terminal cell offsets within the row's visible text
/// (centering padding excluded); `end_x` is exclusive.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct OptionSegment {
    pub(crate) action: String,
    pub(crate) label: String,
    pub(crate) start_x: i32,
    pub(crate) end_x: i32,
}

pub(crate) struct ToolConfirmationDialog {
    base: BaseDialog,
    msg: ToolCallConfirmationEvent,
    key_map: toolconfirm::KeyMap,
    session_state: Arc<dyn ConfirmationSessionState>,
    scroll_view: Box<dyn ScrollableMessages>,
    permission_pattern: String,
}

pub fn new_tool_confirmation_dialog(
    ar: Arc<crate::animation::Runtime>,
    msg: ToolCallConfirmationEvent,
    session_state: Arc<dyn ConfirmationSessionState>,
    opts: Vec<crate::components::transcript::TranscriptOption>,
) -> Box<dyn Dialog> {
    Box::new(new_tool_confirmation_dialog_inner(
        ar,
        msg,
        session_state,
        opts,
    ))
}

pub(crate) fn new_tool_confirmation_dialog_inner(
    ar: Arc<crate::animation::Runtime>,
    msg: ToolCallConfirmationEvent,
    session_state: Arc<dyn ConfirmationSessionState>,
    opts: Vec<crate::components::transcript::TranscriptOption>,
) -> ToolConfirmationDialog {
    let mut scroll_view = TranscriptScrollView::new(ar, 1, 1, Arc::clone(&session_state), opts);
    scroll_view.add_or_update_tool_call(
        "",
        msg.tool_call.clone(),
        msg.tool_definition.clone(),
        ToolStatus::Confirmation,
    );
    let pattern = toolconfirm::build_permission_pattern(&msg.tool_call);
    ToolConfirmationDialog {
        base: BaseDialog::new(),
        msg,
        key_map: toolconfirm::default_key_map(),
        session_state,
        scroll_view: Box::new(scroll_view),
        permission_pattern: pattern,
    }
}

impl ToolConfirmationDialog {
    /// Computes the dialog width and content width from the outer frame.
    pub(crate) fn dialog_dimensions(&self) -> (i32, i32) {
        let st = styles::current();
        let frame_width = st.dialog_style.get_horizontal_frame_size() as i32;
        let dialog_width = (self.base.width() * TOOL_CONFIRM_DIALOG_WIDTH_PERCENT / 100)
            .max(TOOL_CONFIRM_MIN_OPTION_WIDTH + frame_width);
        let content_width = dialog_width - frame_width;
        (dialog_width, content_width)
    }

    fn set_dialog_size(&mut self, width: i32, height: i32) -> Cmd {
        self.base.set_size(width, height);

        let (_, content_width) = self.dialog_dimensions();
        let max_dialog_height = height * TOOL_CONFIRM_DIALOG_HEIGHT_PERCENT / 100;

        let st = styles::current();
        let title = style_with_width(st.dialog_title_style.clone(), content_width)
            .render(toolconfirm::TITLE);
        let title_height = lipgloss::height(&title) as i32;

        let separator = render_separator(content_width);
        let separator_height = lipgloss::height(&separator) as i32;

        let question = style_with_width(st.dialog_question_style.clone(), content_width)
            .render(toolconfirm::QUESTION);
        let question_height = lipgloss::height(&question) as i32;

        let options = self.render_options(content_width);
        let options_height = lipgloss::height(&options) as i32;

        let warning = self.render_safety_warning(content_width);
        let safety_height = if warning.is_empty() {
            0
        } else {
            lipgloss::height(&warning) as i32 + 1
        };
        let metadata = self.render_metadata(content_width);
        let metadata_height = if metadata.is_empty() {
            0
        } else {
            lipgloss::height(&metadata) as i32 + 1
        };

        // Go's Style.GetVerticalFrameSize: margins + padding + borders.
        let margins = st.dialog_style.get_margin();
        let padding = st.dialog_style.get_padding();
        let frame_height = (margins[0]
            + margins[2]
            + padding[0]
            + padding[2]
            + st.dialog_style.get_vertical_border_size()) as i32;
        let fixed_content_height = title_height
            + separator_height
            + TOOL_CONFIRM_EMPTY_LINES_BEFORE
            + question_height
            + TOOL_CONFIRM_EMPTY_LINES_AFTER
            + options_height
            + safety_height
            + metadata_height;
        let available_height = (max_dialog_height - frame_height - fixed_content_height)
            .max(TOOL_CONFIRM_MIN_SCROLL_HEIGHT);
        let _ = self
            .scroll_view
            .set_size(content_width as usize, available_height as usize);
        let (row, col) = self.position_dialog();
        let x = col
            + st.dialog_style.get_border_left_size() as i32
            + st.dialog_style.get_padding()[3] as i32;
        let y = row
            + st.dialog_style.get_border_top_size() as i32
            + st.dialog_style.get_padding()[0] as i32
            + title_height
            + separator_height
            + 1;
        self.scroll_view.set_position(x, y)
    }

    fn render_options(&self, content_width: i32) -> String {
        let content_width = content_width.max(TOOL_CONFIRM_MIN_OPTION_WIDTH);
        let rows = self.option_rows(content_width);
        let lines: Vec<String> = rows
            .iter()
            .map(|row| {
                let mut bindings = Vec::with_capacity(row.len() * 2);
                for seg in row {
                    bindings.push(seg.action.clone());
                    bindings.push(seg.label.clone());
                }
                render_help_keys(content_width, &bindings)
            })
            .collect();
        lines.join("\n")
    }

    pub(crate) fn option_rows(&self, content_width: i32) -> Vec<Vec<OptionSegment>> {
        layout_option_rows(
            content_width.max(TOOL_CONFIRM_MIN_OPTION_WIDTH),
            &toolconfirm::options_help(&self.permission_pattern),
        )
    }

    fn render_safety_warning(&self, content_width: i32) -> String {
        let Some(radius) = self.msg.metadata.get("blast_radius") else {
            return String::new();
        };
        let st = styles::current();
        let heading = match radius.as_str() {
            "safe" => {
                let badge = blast_radius_badge(radius);
                st.base_style
                    .clone()
                    .bold(true)
                    .foreground(st.success)
                    .render(&format!("✓ Read-only command — {badge}"))
            }
            "unknown" => st
                .base_style
                .clone()
                .bold(true)
                .foreground(st.warning)
                .render("⚠  Unrecognised command — not classified as safe"),
            _ => {
                let badge = blast_radius_badge(radius);
                st.base_style
                    .clone()
                    .bold(true)
                    .foreground(st.warning)
                    .render(&format!("⚠  Destructive command — {badge} blast radius"))
            }
        };
        let mut lines = vec![heading];
        if let Some(reason) = self.msg.metadata.get("reason").filter(|r| !r.is_empty()) {
            lines.push(format!("  {}", st.dialog_content_style.render(reason)));
        }
        let refs: Vec<&str> = lines.iter().map(String::as_str).collect();
        let joined = lipgloss::join_vertical(Position::Left, &refs);
        style_with_width(st.dialog_content_style.clone(), content_width).render(&joined)
    }

    fn render_metadata(&self, content_width: i32) -> String {
        if self.msg.metadata.is_empty() {
            return String::new();
        }
        let has_blast_radius = self.msg.metadata.contains_key("blast_radius");
        let st = styles::current();
        let mut lines = Vec::new();
        for (k, v) in &self.msg.metadata {
            if has_blast_radius
                && matches!(
                    k.as_str(),
                    "blast_radius" | "category" | "reason" | "safety_label"
                )
            {
                continue;
            }
            let key = st.muted_style.render(&format!("{k}: "));
            let val = st.dialog_content_style.render(v);
            lines.push(format!("  {key}{val}"));
        }
        if lines.is_empty() {
            return String::new();
        }
        let header = st.secondary_style.render("Metadata");
        lines.insert(0, header);
        let refs: Vec<&str> = lines.iter().map(String::as_str).collect();
        let joined = lipgloss::join_vertical(Position::Left, &refs);
        style_with_width(st.dialog_content_style.clone(), content_width).render(&joined)
    }

    fn scrollbar(&mut self) -> Option<&mut crate::components::scrollview::Model> {
        self.scroll_view.scrollbar_view()
    }

    fn observe_scrollbar_pointer(&mut self, x: i32, y: i32) -> Cmd {
        if let Some(sv) = self.scrollbar() {
            sv.set_scrollbar_pointer(x, y)
        } else {
            Cmd::none()
        }
    }

    fn execute_action(&mut self, decision: Decision) -> Cmd {
        match decision {
            Decision::Approve => tea::sequence(vec![
                Cmd::msg(CloseDialogMsg::default()),
                Cmd::msg(RuntimeResumeMsg {
                    request: decision.resume("", ""),
                }),
            ]),
            Decision::Reject => Cmd::msg(OpenDialogMsg {
                model: new_tool_rejection_reason_dialog(),
                originating_event: None,
            }),
            Decision::ApproveTool => tea::sequence(vec![
                Cmd::msg(CloseDialogMsg::default()),
                Cmd::msg(RuntimeResumeMsg {
                    request: decision.resume(&self.permission_pattern, ""),
                }),
            ]),
            Decision::ApproveBalanced => {
                self.session_state.set_yolo_mode(false);
                tea::sequence(vec![
                    Cmd::msg(CloseDialogMsg::default()),
                    Cmd::msg(RuntimeResumeMsg {
                        request: decision.resume("", ""),
                    }),
                ])
            }
            Decision::ApproveSession => {
                self.session_state.set_yolo_mode(true);
                tea::sequence(vec![
                    Cmd::msg(CloseDialogMsg::default()),
                    Cmd::msg(RuntimeResumeMsg {
                        request: decision.resume("", ""),
                    }),
                ])
            }
        }
    }

    fn update_dialog(&mut self, msg: Msg) -> Cmd {
        if let Some(ws) = msg.downcast_ref::<WindowSizeMsg>() {
            let (width, height) = (ws.width, ws.height);
            return self.set_dialog_size(width as i32, height as i32);
        }
        if let Some(tick) = msg.downcast_ref::<TickMsg>() {
            let tick = tick.clone();
            if let Some(sv) = self.scrollbar() {
                sv.update_scrollbar_animation(&tick);
            }
            return Cmd::none();
        }
        if let Some(mouse) = mouse_from_msg(&msg) {
            let is_click = msg.is::<MouseClickMsg>();
            let hover = self.observe_scrollbar_pointer(mouse.x, mouse.y);
            if self.scroll_view.is_scrollbar_dragging()
                || self.scroll_view.is_mouse_on_scrollbar(mouse.x, mouse.y)
            {
                let (updated, cmd) = self.scroll_view.update(msg);
                if let Some(updated) = updated {
                    self.scroll_view = updated;
                }
                return tea::batch(vec![hover, cmd]);
            }
            if is_click && mouse.button == MouseButton::Left {
                let cmd = self.handle_mouse_click(MouseClickMsg(mouse));
                return tea::batch(vec![hover, cmd]);
            }
            return hover;
        }
        if let Some(key) = msg.downcast_ref::<KeyPressMsg>() {
            let key = key.clone();
            let quit = handle_quit(&key);
            if !quit.is_none() {
                return quit;
            }
            if let Some(decision) = self.key_map.decision_for(&key) {
                return self.execute_action(decision);
            }
            if crate::core::get_scroll_direction(&key).is_some() {
                let (updated, cmd) = self.scroll_view.update(msg);
                if let Some(updated) = updated {
                    self.scroll_view = updated;
                }
                return cmd;
            }
            return Cmd::none();
        }
        if let Some(wheel) = msg.downcast_ref::<WheelCoalescedMsg>() {
            let (x, y) = (wheel.x, wheel.y);
            let hover = self.observe_scrollbar_pointer(x, y);
            let (updated, cmd) = self.scroll_view.update(msg);
            if let Some(updated) = updated {
                self.scroll_view = updated;
            }
            return tea::batch(vec![hover, cmd]);
        }
        Cmd::none()
    }

    fn handle_mouse_click(&mut self, msg: MouseClickMsg) -> Cmd {
        let mouse = msg.0;
        let (dialog_row, dialog_col) = self.position_dialog();
        let rendered_dialog = self.view_dialog();
        let dialog_height = lipgloss::height(&rendered_dialog) as i32;

        let (_, content_width) = self.dialog_dimensions();
        let rows = self.option_rows(content_width);
        let row_idx = mouse.y - content_end_row(dialog_row, dialog_height) + rows.len() as i32 - 1;
        if row_idx < 0 || row_idx >= rows.len() as i32 {
            return Cmd::none();
        }
        let row = rows[row_idx as usize].clone();

        let stripped = ansi::strip(&rendered_dialog);
        let rendered_lines: Vec<&str> = stripped.split('\n').collect();
        let line_idx = mouse.y - dialog_row;
        if line_idx < 0 || line_idx >= rendered_lines.len() as i32 {
            return Cmd::none();
        }
        let line = rendered_lines[line_idx as usize];
        let row_text = option_row_text(&row);
        let Some(byte_start) = line.find(&row_text) else {
            return Cmd::none();
        };
        let rel_x = mouse.x - dialog_col - ansi::string_width(&line[..byte_start]) as i32;

        for seg in &row {
            if rel_x >= seg.start_x && rel_x < seg.end_x {
                if let Some(decision) = toolconfirm::decision_for_action(&seg.action) {
                    return self.execute_action(decision);
                }
                return Cmd::none();
            }
        }
        Cmd::none()
    }

    fn view_dialog(&mut self) -> String {
        let (dialog_width, content_width) = self.dialog_dimensions();
        let st = styles::current();

        let title = style_with_width(st.dialog_title_style.clone(), content_width)
            .render(toolconfirm::TITLE);
        let separator = render_separator(content_width);
        let arguments_section = self.scroll_view.view();

        let mut parts: Vec<String> = vec![title, separator];
        if !arguments_section.is_empty() {
            parts.push(String::new());
            parts.push(arguments_section);
        }
        let warning = self.render_safety_warning(content_width);
        if !warning.is_empty() {
            parts.push(String::new());
            parts.push(warning);
        }
        let metadata = self.render_metadata(content_width);
        if !metadata.is_empty() {
            parts.push(String::new());
            parts.push(metadata);
        }

        let question = style_with_width(st.dialog_question_style.clone(), content_width)
            .render(toolconfirm::QUESTION);
        let options = self.render_options(content_width);
        parts.push(String::new());
        parts.push(question);
        parts.push(String::new());
        parts.push(options);

        let refs: Vec<&str> = parts.iter().map(String::as_str).collect();
        let content = lipgloss::join_vertical(Position::Left, &refs);
        style_with_width(st.dialog_style.clone(), dialog_width).render(&content)
    }

    fn position_dialog(&mut self) -> (i32, i32) {
        let (dialog_width, _) = self.dialog_dimensions();
        let rendered_dialog = self.view_dialog();
        let dialog_height = lipgloss::height(&rendered_dialog) as i32;
        center_position(
            self.base.width(),
            self.base.height(),
            dialog_width,
            dialog_height,
        )
    }

    fn init_dialog(&mut self) -> Cmd {
        self.scroll_view.init()
    }

    fn stop_animation_dialog(&mut self) {
        self.scroll_view.stop_animations();
    }
}

fn mouse_from_msg(msg: &Msg) -> Option<Mouse> {
    if let Some(m) = msg.downcast_ref::<MouseClickMsg>() {
        return Some(m.0);
    }
    if let Some(m) = msg.downcast_ref::<MouseMotionMsg>() {
        return Some(m.0);
    }
    if let Some(m) = msg.downcast_ref::<MouseReleaseMsg>() {
        return Some(m.0);
    }
    None
}

fn layout_option_rows(content_width: i32, bindings: &[String]) -> Vec<Vec<OptionSegment>> {
    if bindings.is_empty() || bindings.len() % 2 != 0 {
        return Vec::new();
    }
    let mut rows: Vec<Vec<OptionSegment>> = Vec::new();
    let mut row: Vec<OptionSegment> = Vec::new();
    let mut row_width = 0;
    for i in (0..bindings.len()).step_by(2) {
        let action = bindings[i].clone();
        let mut label = bindings[i + 1].clone();
        let key_width = ansi::string_width(&action) as i32;
        if key_width + 1 + ansi::string_width(&label) as i32 > content_width {
            let limit = (content_width - key_width - 1).max(1) as usize;
            label = ansi::truncate(&label, limit, "…");
        }
        let seg_width = key_width + 1 + ansi::string_width(&label) as i32;
        if !row.is_empty() && row_width + 2 + seg_width > content_width {
            rows.push(std::mem::take(&mut row));
            row_width = 0;
        }
        let start_x = if row.is_empty() { 0 } else { row_width + 2 };
        row.push(OptionSegment {
            action,
            label,
            start_x,
            end_x: start_x + seg_width,
        });
        row_width = start_x + seg_width;
    }
    rows.push(row);
    rows
}

fn option_row_text(row: &[OptionSegment]) -> String {
    let parts: Vec<String> = row
        .iter()
        .map(|seg| format!("{} {}", seg.action, seg.label))
        .collect();
    parts.join("  ")
}

fn blast_radius_badge(value: &str) -> String {
    let st = styles::current();
    let style = st.base_style.clone().bold(true);
    let style = match value {
        "safe" | "low" => style.foreground(st.success),
        "medium" => style.foreground(st.warning),
        "high" => style.foreground(st.error),
        "unknown" => style.foreground(st.text_muted),
        _ => return value.to_string(),
    };
    style.render(value)
}

impl Sizeable for ToolConfirmationDialog {
    fn set_size(&mut self, width: usize, height: usize) -> Cmd {
        self.set_dialog_size(width as i32, height as i32)
    }
}

impl Model for ToolConfirmationDialog {
    fn init(&mut self) -> Cmd {
        self.init_dialog()
    }

    fn update(&mut self, msg: Msg) -> Cmd {
        self.update_dialog(msg)
    }

    fn view(&mut self) -> String {
        self.view_dialog()
    }

    fn stop_animation(&mut self) {
        self.stop_animation_dialog();
    }
}

impl Dialog for ToolConfirmationDialog {
    fn position(&mut self) -> (i32, i32) {
        self.position_dialog()
    }

    fn as_any_mut(&mut self) -> &mut dyn std::any::Any {
        self
    }

    fn receives_animation_ticks(&self) -> bool {
        true
    }

    fn clear_scrollbar_pointer(&mut self) {
        if let Some(sv) = self.scroll_view.scrollbar_view() {
            sv.clear_scrollbar_pointer();
        }
    }
}

#[cfg(test)]
#[path = "scrollbar_test.rs"]
mod scrollbar_test;
#[cfg(test)]
#[path = "tool_confirmation_test.rs"]
mod tool_confirmation_test;
#[cfg(test)]
#[path = "transitions_test.rs"]
mod transitions_test;
