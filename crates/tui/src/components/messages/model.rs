//! Port of `pkg/tui/components/messages/messages.go`.

use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use ruagent_core::chat::MessageRole;
use ruagent_core::tools::{Tool, ToolCall, ToolCallResult};
use ruagent_runtime::session::Session;
use ruagent_support::lrucache::Lru;
use ruagent_tools::builtin::{handoff, transfertask};

use crate::animation::{self, Subscription, TickMsg, TRANSCRIPT_SLACK_ROW_DURATION};
use crate::ansi;
use crate::bubbles::help::KeyMap as HelpKeyMap;
use crate::bubbles::key::{self, Binding};
use crate::components::markdown;
use crate::components::message::{AssistantSegments, MessageView};
use crate::components::reasoningblock::ReasoningBlock;
use crate::components::scrollview;
use crate::components::tool;
use crate::components::workblock;
use crate::core::{
    cmd_handler, get_keys, input,
    layout::{Focusable, Help, Model as LayoutModel, Positionable, Sizeable},
    new_simple_help,
};
use crate::image as tuiimage;
use crate::markdowntransform;
use crate::messages::{
    EditUserMessageMsg, ImageRenderingChangedMsg, InvalidateStatusBarMsg, OpenURLMsg, RetryMsg,
    StreamCancelledMsg, ThemeChangedMsg, ToggleDiffViewMsg, ToggleHideToolResultsMsg,
    WheelCoalescedMsg,
};
use crate::styles::{self, InputStyles};
use crate::tea::{
    self, Cmd, KeyPressMsg, MouseButton, MouseClickMsg, MouseMotionMsg, MouseReleaseMsg, Msg,
    PasteMsg, WindowSizeMsg, KEY_ESCAPE,
};
use crate::types::{self, AssistantMedia, Message, MessageType, ToolStatus};

use super::clipboard::copy_text_to_clipboard_silent;
use super::common::{
    default_tool_renderers, lock_block, lock_msg, lock_view, next_block_id, session_state_reader,
    shared_message, view_init, view_set_size, view_update, view_view, visible_assistant_content,
    with_message_view, with_reasoning_block, wrap_view, ChildView, MsgKey, RoutingDecision,
    SessionRecoveredEvent, SessionState, SharedMessage, ToolCallOutputEvent, ToolCallResponseEvent,
};
use super::copyfeedback::CopiedFlashExpiredMsg;
use super::selection::{AutoScrollTickMsg, DebouncedCopyMsg, SelectionState};
use super::sticky_work::blank_transcript_line;
use super::urldetect::{HoveredURL, UrlSpanCache};
use super::work_boundaries::{add_replay_reasoning_tool, compact_only, work_transition_for_tool};
use super::work_integration::{CompactWork, CompactWorkRange};
use super::work_projection::has_visible_work_prose;
use crate::service::SessionStateReader;

const RENDERED_ITEMS_CACHE_SIZE: usize = 500;
const DEFAULT_SCROLL_AMOUNT: isize = 1;
const WHEEL_SCROLL_AMOUNT: isize = 2;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct ScrollToBottomMsg;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InlineEditCancelledMsg {
    pub was_in_selection_mode: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InlineEditCommittedMsg {
    pub session_position: usize,
    pub content: String,
}

#[derive(Clone)]
pub(crate) struct RenderedItem {
    pub lines: Vec<String>,
    pub segments: Option<AssistantSegments>,
    pub height: usize,
}

impl RenderedItem {
    pub(crate) fn first_line(&self) -> &str {
        if let Some(ref seg) = self.segments {
            seg.header.first().map(String::as_str).unwrap_or("")
        } else {
            self.lines.first().map(String::as_str).unwrap_or("")
        }
    }
}

pub(crate) struct ActiveTranscriptSegments {
    pub index: usize,
    pub start: usize,
    pub header: Vec<String>,
    pub stable: Vec<String>,
    pub tail: Vec<String>,
}

impl ActiveTranscriptSegments {
    pub(crate) fn height(&self) -> usize {
        self.header.len() + self.stable.len() + self.tail.len()
    }

    pub(crate) fn line(&self, mut local: usize) -> String {
        if local < self.header.len() {
            return self.header[local].clone();
        }
        local -= self.header.len();
        if local < self.stable.len() {
            return self.stable[local].clone();
        }
        local -= self.stable.len();
        self.tail.get(local).cloned().unwrap_or_default()
    }
}

#[derive(Debug, Clone, Copy, Default)]
pub(crate) struct PaletteGenerations {
    pub theme: u64,
    pub agent: u64,
    pub captured: bool,
}

pub type OptionFn = Box<dyn FnOnce(&mut Model)>;

pub fn with_tool_renderers(registry: Arc<tool::Registry>) -> OptionFn {
    Box::new(move |m: &mut Model| m.set_tool_renderers(registry))
}

struct MessageKeys {
    escape: Binding,
    up: Binding,
    down: Binding,
    copy: Binding,
    edit: Binding,
    toggle_work: Binding,
    page_up: Binding,
    page_down: Binding,
    home: Binding,
    end: Binding,
}

fn message_keys() -> MessageKeys {
    MessageKeys {
        escape: key::Binding::new().with_keys(&["esc"]),
        up: key::Binding::new().with_keys(&["up", "k"]),
        down: key::Binding::new().with_keys(&["down", "j"]),
        copy: key::Binding::new().with_keys(&["c"]),
        edit: key::Binding::new().with_keys(&["e"]),
        toggle_work: key::Binding::new()
            .with_keys(&["enter"])
            .with_help("enter", "toggle selected Work"),
        page_up: key::Binding::new().with_keys(&["pgup"]),
        page_down: key::Binding::new().with_keys(&["pgdown"]),
        home: key::Binding::new().with_keys(&["home", "g"]),
        end: key::Binding::new().with_keys(&["end", "G"]),
    }
}

/// Chat message list component (`messages.Model`).
pub struct Model {
    pub(crate) markdown: Option<Arc<markdowntransform::Display>>,
    pub(crate) tool_renderers: Arc<tool::Registry>,
    pub(crate) ar: Arc<animation::Runtime>,
    pub(crate) messages: Vec<SharedMessage>,
    pub(crate) views: Vec<ChildView>,
    pub(crate) group_start: usize,
    pub(crate) width: usize,
    pub(crate) height: usize,

    pub(crate) scroll_offset: usize,
    pub(crate) bottom_slack: usize,
    pub(crate) slack_remainder: Duration,
    pub(crate) slack_animation_sub: Subscription,
    pub(crate) rendered_lines: Vec<String>,
    pub(crate) active_segments: Option<ActiveTranscriptSegments>,
    pub(crate) rendered_items: Lru<usize, RenderedItem>,
    pub(crate) url_spans: UrlSpanCache,
    pub(crate) line_offsets: Vec<usize>,
    pub(crate) total_height: usize,
    pub(crate) render_dirty: bool,

    pub(crate) visual_generation: u64,

    pub(crate) selection: SelectionState,

    pub(crate) session_state: Arc<dyn SessionState>,
    pub(crate) session_reader: Arc<dyn SessionStateReader>,
    pub(crate) scrollview: scrollview::Model,

    pub(crate) x_pos: i32,
    pub(crate) y_pos: i32,

    pub(crate) user_has_scrolled: bool,
    pub(crate) deferred_tail_index: isize,
    pub(crate) deferred_tail: Vec<String>,

    pub(crate) selected_message_index: isize,
    pub(crate) focused: bool,

    pub(crate) inline_edit_msg_index: isize,
    pub(crate) inline_edit_session_pos: isize,
    pub(crate) inline_edit_textarea: Option<input::Area>,
    pub(crate) inline_edit_prev_selection: isize,
    pub(crate) inline_edit_blink_dirty: bool,
    pub(crate) inline_edit_blink_flag: Arc<AtomicBool>,
    pub(crate) inline_edit_blink_lines: Vec<String>,

    pub(crate) hovered_message_index: isize,

    pub(crate) work: CompactWork,
    pub(crate) ordinary_only: HashSet<MsgKey>,
    pub(crate) palette: PaletteGenerations,

    pub(crate) copied_flash: Option<super::copyfeedback::CopiedFlash>,
    pub(crate) copied_flash_seq: usize,

    pub(crate) hovered_url: Option<HoveredURL>,

    pub(crate) block_id_counter: u64,
}

impl Model {
    pub fn new(
        ar: Arc<animation::Runtime>,
        session_state: Arc<dyn SessionState>,
        opts: Vec<OptionFn>,
    ) -> Self {
        Self::new_model(ar, 120, 24, session_state, opts)
    }

    pub fn new_scrollable_view(
        ar: Arc<animation::Runtime>,
        width: usize,
        height: usize,
        session_state: Arc<dyn SessionState>,
        opts: Vec<OptionFn>,
    ) -> Self {
        Self::new_model(ar, width, height, session_state, opts)
    }

    fn new_model(
        ar: Arc<animation::Runtime>,
        width: usize,
        height: usize,
        session_state: Arc<dyn SessionState>,
        opts: Vec<OptionFn>,
    ) -> Self {
        let mut sv = scrollview::Model::new().with_reserve_scrollbar_space(true);
        sv.set_size(width, height);
        sv.set_animation_runtime(Some(Arc::clone(&ar)));
        let session_reader = session_state_reader(&session_state);
        let slack_animation_sub = Subscription::new(Arc::clone(&ar));
        let work = CompactWork::new(Arc::clone(&ar));
        let mut m = Self {
            markdown: None,
            tool_renderers: default_tool_renderers(),
            ar,
            messages: Vec::new(),
            views: Vec::new(),
            group_start: 0,
            width,
            height,
            scroll_offset: 0,
            bottom_slack: 0,
            slack_remainder: Duration::ZERO,
            slack_animation_sub,
            rendered_lines: Vec::new(),
            active_segments: None,
            rendered_items: Lru::new(RENDERED_ITEMS_CACHE_SIZE),
            url_spans: UrlSpanCache::new(),
            line_offsets: Vec::new(),
            total_height: 0,
            render_dirty: true,
            visual_generation: 0,
            selection: SelectionState::default(),
            session_state,
            session_reader,
            scrollview: sv,
            x_pos: 0,
            y_pos: 0,
            user_has_scrolled: false,
            deferred_tail_index: -1,
            deferred_tail: Vec::new(),
            selected_message_index: -1,
            focused: false,
            inline_edit_msg_index: -1,
            inline_edit_session_pos: -1,
            inline_edit_textarea: None,
            inline_edit_prev_selection: -1,
            inline_edit_blink_dirty: false,
            inline_edit_blink_flag: Arc::new(AtomicBool::new(false)),
            inline_edit_blink_lines: Vec::new(),
            hovered_message_index: -1,
            work,
            ordinary_only: HashSet::new(),
            palette: PaletteGenerations::default(),
            copied_flash: None,
            copied_flash_seq: 0,
            hovered_url: None,
            block_id_counter: 0,
        };
        for opt in opts {
            opt(&mut m);
        }
        m
    }

    pub fn set_markdown_display(&mut self, display: Arc<markdowntransform::Display>) {
        self.markdown = Some(display);
    }

    pub fn set_tool_renderers(&mut self, registry: Arc<tool::Registry>) {
        self.tool_renderers = registry;
    }

    pub fn refresh_markdown(&mut self) -> Vec<Cmd> {
        let mut changed = Vec::new();
        let mut loads = Vec::new();
        for (i, view) in self.views.iter().enumerate() {
            if let Some((refreshed, load)) = with_message_view(view, |mv| mv.refresh_markdown()) {
                if refreshed {
                    changed.push(i);
                    if !load.is_none() {
                        loads.push(load);
                    }
                }
            }
        }
        self.refresh_items(&changed);
        loads
    }

    fn update_image_target(&mut self, target_id: u64, msg: Msg) -> Cmd {
        for (i, view) in self.views.iter().enumerate() {
            let is_target = with_message_view(view, |mv| mv.id() == target_id).unwrap_or(false);
            if !is_target {
                continue;
            }
            let cmd = view_update(view, msg);
            self.invalidate_item(i);
            return cmd;
        }
        Cmd::none()
    }

    fn handle_mouse_click(&mut self, msg: MouseClickMsg) -> Cmd {
        let mouse = msg.0;
        if mouse.button != MouseButton::Left {
            return Cmd::none();
        }
        let mut materialize_cmd = Cmd::none();
        if mouse.x == self.scrollview.scrollbar_x()
            && mouse.y >= self.y_pos
            && mouse.y < self.y_pos + self.height as i32
        {
            materialize_cmd = self.materialize_deferred_tail_for_interaction();
        }
        if self.is_mouse_on_scrollbar(mouse.x, mouse.y) {
            let cmd = self.handle_scrollview_update(tea::msg(msg));
            return tea::batch(vec![materialize_cmd, cmd]);
        }

        self.update_scroll_state();
        if self.jump_to_sticky_user_message(mouse.x, mouse.y) {
            return materialize_cmd;
        }

        let (line, col) = self.mouse_to_line_col(mouse.x, mouse.y);
        if line < 0 {
            if let Some((_, block)) = self.sticky_work_at(mouse.x, mouse.y) {
                let cmd = self.activate_sticky_work(&block);
                return tea::batch(vec![materialize_cmd, cmd]);
            }
            return materialize_cmd;
        }

        let row = self.compact_work_row_at(line);
        let in_work = row.is_some();
        if let Some(ref row) = row {
            let (handled, body_cmd) = {
                let mut b = lock_block(&row.block);
                let (handled, cmd) = b.mouse_at(row.local, col, tea::msg(msg));
                let dragging = b.is_body_dragging();
                drop(b);
                if handled && dragging {
                    self.work.drag = Some(Arc::clone(&row.block));
                }
                (handled, cmd)
            };
            if handled {
                self.render_dirty = true;
                self.invalidate_view();
                return tea::batch(vec![materialize_cmd, body_cmd]);
            }
            if let Some(cmd) = self.handle_compact_work_click(row, col) {
                return tea::batch(vec![materialize_cmd, cmd]);
            }
        }

        let (msg_idx, local_line, interaction_cmd) = self.global_line_to_message_line(line);
        materialize_cmd = tea::batch(vec![materialize_cmd, interaction_cmd]);
        if msg_idx >= 0 && !in_work {
            let idx = msg_idx as usize;
            let local_u = local_line as usize;
            if lock_view(&self.views[idx]).is_toggle_at(local_u, col) {
                lock_view(&self.views[idx]).toggle_at(local_u, col);
                self.bottom_slack = 0;
                self.invalidate_item(idx);
                return materialize_cmd;
            }
            if self.is_edit_label_click(idx, local_u, col) {
                let guard = lock_msg(&self.messages[idx]);
                let pos = guard.session_position.unwrap_or(0);
                let content = guard.content.clone();
                return tea::batch(vec![
                    materialize_cmd,
                    cmd_handler(EditUserMessageMsg {
                        msg_index: idx,
                        session_position: pos,
                        original_content: content,
                    }),
                ]);
            }
            if let Some(content) = self.code_block_at(idx, local_u, col) {
                return tea::batch(vec![
                    materialize_cmd,
                    copy_text_to_clipboard_silent(&content),
                    self.flash_copied_label(idx, local_u, true),
                ]);
            }
            if self.is_copy_label_click(idx, local_u, col) {
                let cmd = self.copy_message_to_clipboard(idx);
                if cmd.is_none() {
                    return materialize_cmd;
                }
                return tea::batch(vec![
                    materialize_cmd,
                    cmd,
                    self.flash_copied_label(idx, local_u, false),
                ]);
            }
            if self.is_retry_label_click(idx, local_u, col) {
                return tea::batch(vec![materialize_cmd, cmd_handler(RetryMsg)]);
            }
        }

        let url = self.url_at(line, col);
        if !url.is_empty() {
            return tea::batch(vec![materialize_cmd, cmd_handler(OpenURLMsg { url })]);
        }

        let line_u = line as usize;
        let click_count = self.selection.detect_click_type(line_u, col);
        match click_count {
            3 => {
                if self.select_line_at(line) {
                    self.selection.mouse_button_down = true;
                    self.selection.mouse_y = mouse.y;
                    self.selection.anchor_to();
                    let cmd = self.schedule_debounced_copy();
                    return tea::batch(vec![materialize_cmd, cmd]);
                }
                self.selection.start(line_u, col);
                self.selection.mouse_y = mouse.y;
                materialize_cmd
            }
            2 => {
                if self.select_word_at(line, col) {
                    self.selection.mouse_button_down = true;
                    self.selection.mouse_y = mouse.y;
                    self.selection.anchor_to();
                    let cmd = self.schedule_debounced_copy();
                    return tea::batch(vec![materialize_cmd, cmd]);
                }
                self.selection.start(line_u, col);
                self.selection.mouse_y = mouse.y;
                materialize_cmd
            }
            _ => {
                self.selection.start(line_u, col);
                self.selection.mouse_y = mouse.y;
                materialize_cmd
            }
        }
    }

    pub(crate) fn global_line_to_message_line(
        &mut self,
        global_line: isize,
    ) -> (isize, isize, Cmd) {
        let cmd = if global_line >= 0 {
            self.materialize_deferred_tail_for_range(global_line as usize, global_line as usize + 1)
        } else {
            Cmd::none()
        };
        let (msg_idx, local_line) = self.global_line_to_message_line_cached(global_line);
        (msg_idx, local_line, cmd)
    }

    pub(crate) fn global_line_to_message_line_cached(
        &mut self,
        global_line: isize,
    ) -> (isize, isize) {
        self.update_scroll_state();
        if self.line_offsets.is_empty()
            || global_line < 0
            || global_line as usize >= self.total_height
        {
            return (-1, -1);
        }
        let global_u = global_line as usize;
        let position = self.offset_upper_bound(global_line);
        if position == 0 {
            return (-1, -1);
        }
        let i = self.display_source(position - 1);
        if self.hidden_work_source(i) {
            return (-1, -1);
        }
        let start = self.line_offsets[i];
        let mut end = self.total_height;
        if self.work.enabled {
            end = self.work.ends.get(i).copied().unwrap_or(0);
            if let Some((_, true)) = self.compact_work_anchor(i) {
                if let Some(row) = self.compact_work_row_at(global_line) {
                    if row.source >= 0 {
                        return (row.source, row.child_local as isize);
                    }
                }
                return (-1, -1);
            }
        } else {
            let next = self.next_ordinary_source(i);
            if next < self.line_offsets.len() {
                end = self.line_offsets[next];
            }
            if self.needs_separator(i)
                && end > start
                && end <= self.rendered_lines.len()
                && self.rendered_lines[end - 1].is_empty()
            {
                end -= 1;
            }
        }
        if global_u >= start && global_u < end {
            return (i as isize, (global_u - start) as isize);
        }
        (-1, -1)
    }

    fn handle_mouse_motion(&mut self, msg: MouseMotionMsg) -> Cmd {
        let mouse = msg.0;
        if self.work.drag.is_some() {
            let (handled, cmd) = self.route_compact_work_drag(tea::msg(msg), mouse.x, mouse.y);
            if handled {
                return cmd;
            }
        }
        if self.scrollview.is_dragging() {
            let materialize_cmd = self.materialize_deferred_tail_for_interaction();
            let cmd = self.handle_scrollview_update(tea::msg(msg));
            return tea::batch(vec![materialize_cmd, cmd]);
        }
        if self.selection.mouse_button_down && self.selection.active {
            let (line, col) = self.selection_mouse_to_line_col(mouse.x, mouse.y);
            if line != self.selection.last_click_line || col != self.selection.last_click_col {
                self.selection.dragged = true;
                self.selection.pending_copy_id += 1;
            }
            self.selection.update(line, col);
            self.selection.mouse_y = mouse.y;
            return self.auto_scroll();
        }

        let (mut line, mut col) = self.mouse_to_line_col(mouse.x, mouse.y);
        let mut row = self.compact_work_row_at(line);
        if let Some((anchor, block)) = self.sticky_work_at(mouse.x, mouse.y) {
            row = Some(super::work_integration::CompactWorkRow {
                block,
                anchor,
                local: 0,
                source: -1,
                child_local: 0,
            });
            col = (mouse.x - self.x_pos).max(0) as usize;
        }
        let in_work = row.is_some();
        let mut new_hovered: isize = -1;
        let (msg_idx, _) = self.global_line_to_message_line_cached(line);
        if !in_work && msg_idx >= 0 && (msg_idx as usize) < self.messages.len() {
            let kind = lock_msg(&self.messages[msg_idx as usize]).kind;
            if matches!(kind, MessageType::Assistant | MessageType::User) {
                new_hovered = msg_idx;
            }
        }
        if new_hovered != self.hovered_message_index {
            let old_hovered = self.hovered_message_index;
            self.hovered_message_index = new_hovered;
            self.refresh_hover_items(&[old_hovered, new_hovered]);
            let (l, c) = self.mouse_to_line_col(mouse.x, mouse.y);
            line = l;
            col = c;
            self.visual_generation += 1;
        }

        let hover_cmd = if self.work.enabled {
            self.update_compact_work_hover(row.as_ref(), col)
        } else {
            Cmd::none()
        };
        self.update_hovered_url(line, col);
        hover_cmd
    }

    fn handle_mouse_release(&mut self, msg: MouseReleaseMsg) -> Cmd {
        let mouse = msg.0;
        if self.work.drag.is_some() {
            let (handled, cmd) = self.route_compact_work_drag(tea::msg(msg), mouse.x, mouse.y);
            if handled {
                return cmd;
            }
        }
        let mut scrollbar_cmd = Cmd::none();
        if self.scrollview.is_dragging() {
            scrollbar_cmd = self.handle_scrollview_update(tea::msg(msg));
        }

        if mouse.button == MouseButton::Left && self.selection.mouse_button_down {
            if self.selection.active {
                let (line, col) = self.selection_mouse_to_line_col(mouse.x, mouse.y);
                if !self.selection.dragged
                    && line == self.selection.last_click_line
                    && col == self.selection.last_click_col
                {
                    if self.selection.has_range() {
                        self.selection.end();
                        return scrollbar_cmd;
                    }
                    self.selection.clear();
                    let url = self.url_at(line as isize, col);
                    if !url.is_empty() {
                        return tea::batch(vec![scrollbar_cmd, cmd_handler(OpenURLMsg { url })]);
                    }
                    return scrollbar_cmd;
                }
                self.selection.update(line, col);
                self.selection.end();
                self.selection.pending_copy_id += 1;
                self.selection.reset_click_tracking();
                let copy_cmd = self.copy_selection_to_clipboard();
                return tea::batch(vec![scrollbar_cmd, copy_cmd]);
            }
            self.selection.end();
        }
        scrollbar_cmd
    }

    fn handle_key_press(&mut self, msg: KeyPressMsg) -> Cmd {
        if self.inline_edit_msg_index >= 0 {
            let idx = self.inline_edit_msg_index as usize;
            let keys = get_keys();
            let newline_keys = keys.editor_newline.keys().to_vec();
            let key_str = msg.to_string();
            let is_shift_enter = key_str == "shift+enter";
            let is_newline = is_shift_enter || newline_keys.iter().any(|k| k == &key_str);
            if is_newline {
                if let Some(ref mut ta) = self.inline_edit_textarea {
                    ta.insert_string("\n");
                }
                self.invalidate_item(idx);
                self.render_dirty = true;
                return Cmd::none();
            }
            if key::matches(&msg, &[&keys.editor_send]) {
                return self.commit_inline_edit();
            }
            if msg.key().code == KEY_ESCAPE {
                return self.cancel_inline_edit();
            }
            let cmd = if let Some(ref mut ta) = self.inline_edit_textarea {
                ta.update(&tea::msg(msg))
            } else {
                Cmd::none()
            };
            self.invalidate_item(idx);
            self.render_dirty = true;
            return cmd;
        }

        let keys = message_keys();
        if key::matches(&msg, &[&keys.escape]) {
            self.clear_selection();
            return Cmd::none();
        }
        if key::matches(&msg, &[&keys.up]) {
            if self.focused {
                return self.select_previous_message();
            } else {
                self.scroll_up();
            }
            return Cmd::none();
        }
        if key::matches(&msg, &[&keys.down]) {
            if self.focused {
                return self.select_next_message();
            } else {
                return self.scroll_down();
            }
        }
        if key::matches(&msg, &[&keys.copy]) {
            if self.focused && self.selected_message_index >= 0 {
                return self.copy_selected_message_to_clipboard();
            }
            return Cmd::none();
        }
        if key::matches(&msg, &[&keys.edit]) {
            if self.focused && self.selected_message_index >= 0 {
                let idx = self.selected_message_index as usize;
                let guard = lock_msg(&self.messages[idx]);
                if guard.kind == MessageType::User {
                    if let Some(pos) = guard.session_position {
                        let content = guard.content.clone();
                        return cmd_handler(EditUserMessageMsg {
                            msg_index: idx,
                            session_position: pos,
                            original_content: content,
                        });
                    }
                }
            }
            return Cmd::none();
        }
        if key::matches(&msg, &[&keys.toggle_work]) {
            if self.focused && self.work.enabled && self.selected_message_index >= 0 {
                self.update_scroll_state();
                if let Some((owner, true)) =
                    self.compact_work_anchor(self.selected_message_index as usize)
                {
                    self.user_has_scrolled = true;
                    self.scroll_to_selected_message();
                    if let Some(block) = self.work.blocks.get(&owner).cloned() {
                        return self.handle_compact_work_toggle(&block);
                    }
                }
            }
            return Cmd::none();
        }
        if key::matches(&msg, &[&keys.page_up]) {
            self.scroll_page_up();
            return Cmd::none();
        }
        if key::matches(&msg, &[&keys.page_down]) {
            return self.scroll_page_down();
        }
        if key::matches(&msg, &[&keys.home]) {
            self.scroll_to_top();
            return Cmd::none();
        }
        if key::matches(&msg, &[&keys.end]) {
            return self.scroll_to_bottom_now();
        }
        Cmd::none()
    }

    pub(crate) fn rendered_line(&self, global: isize) -> String {
        if global < 0 {
            return String::new();
        }
        let global = global as usize;
        if let Some(ref s) = self.active_segments {
            if global >= s.start && global < s.start + s.height() {
                return s.line(global - s.start);
            }
        }
        if !self.inline_edit_blink_lines.is_empty() && self.inline_edit_msg_index >= 0 {
            let idx = self.inline_edit_msg_index as usize;
            if idx < self.line_offsets.len() {
                let start = self.line_offsets[idx];
                if global >= start {
                    let local = global - start;
                    if local < self.inline_edit_blink_lines.len() {
                        return self.inline_edit_blink_lines[local].clone();
                    }
                }
            }
        }
        self.rendered_lines.get(global).cloned().unwrap_or_default()
    }

    pub(crate) fn update_scroll_state(&mut self) {
        let prev_total_height = self.total_height;
        let prev_scrollable_height = self.total_scrollable_height();
        let was_at_bottom =
            self.scroll_offset >= prev_scrollable_height.saturating_sub(self.height);
        self.ensure_all_items_rendered();

        if self.user_has_scrolled {
            self.bottom_slack = 0;
        } else {
            let delta = self.total_height as isize - prev_total_height as isize;
            if delta < 0 {
                if self.bottom_slack == 0 {
                    self.slack_remainder = Duration::ZERO;
                }
                let shrink = (-delta) as usize;
                self.bottom_slack = (self.bottom_slack + shrink).min(self.max_bottom_slack());
            } else if delta > 0 && self.bottom_slack > 0 {
                self.bottom_slack = self.bottom_slack.saturating_sub(delta as usize);
            }
        }

        let scrollable_height = self.total_scrollable_height();
        let max_scroll_offset = scrollable_height.saturating_sub(self.height);

        if !self.user_has_scrolled
            && (scrollable_height > prev_scrollable_height || (self.work.enabled && was_at_bottom))
        {
            self.scroll_offset = max_scroll_offset;
        } else {
            self.scroll_offset = self.scroll_offset.min(max_scroll_offset);
        }
    }

    pub(crate) fn max_bottom_slack(&self) -> usize {
        (self.height / 3).clamp(1, 5)
    }

    fn handle_animation_tick(&mut self, tick: &TickMsg) -> Cmd {
        if !self.user_has_scrolled && self.bottom_slack > 0 {
            let (before, after) = tick.elapsed_bounds();
            let elapsed = after.saturating_sub(before) + self.slack_remainder;
            let row_dur = TRANSCRIPT_SLACK_ROW_DURATION;
            let rem_nanos = elapsed.as_nanos() % row_dur.as_nanos();
            self.slack_remainder = Duration::from_nanos(rem_nanos as u64);
            let rows = animation::timed_step(elapsed, row_dur);
            if rows > 0 {
                self.bottom_slack = self.bottom_slack.saturating_sub(rows);
                let max_off = self.total_scrollable_height().saturating_sub(self.height);
                self.scroll_offset = self.scroll_offset.min(max_off);
                tick.mark_dirty();
            }
        }
        self.update_scroll_state();
        if self.bottom_slack > 0 {
            return self.slack_animation_sub.start();
        }
        self.slack_remainder = Duration::ZERO;
        self.slack_animation_sub.stop();
        Cmd::none()
    }

    pub fn get_size(&self) -> (usize, usize) {
        (self.width, self.height)
    }

    pub fn focus_at(&mut self, x: i32, y: i32) -> Cmd {
        self.focused = true;
        let old_index = self.selected_message_index;
        let (line, _) = self.mouse_to_line_col(x, y);
        let (msg_idx, _, materialize_cmd) = self.global_line_to_message_line(line);
        if msg_idx >= 0 && self.is_selectable_message(msg_idx as usize) {
            self.selected_message_index = msg_idx;
        } else {
            self.selected_message_index = self.find_last_assistant_message();
            if self.selected_message_index < 0 {
                self.selected_message_index = self.find_last_selectable_message();
            }
        }
        if old_index >= 0 {
            self.invalidate_item(old_index as usize);
        }
        if self.selected_message_index >= 0 && self.selected_message_index != old_index {
            self.invalidate_item(self.selected_message_index as usize);
        }
        self.render_dirty = true;
        if self.message_type_changed(old_index, self.selected_message_index) {
            return tea::batch(vec![materialize_cmd, cmd_handler(InvalidateStatusBarMsg)]);
        }
        materialize_cmd
    }

    pub fn inline_edit_bindings(&self) -> Vec<Binding> {
        let keys = get_keys();
        let newline_keys = keys.editor_newline.keys().to_vec();
        let send_keys: Vec<String> = keys
            .editor_send
            .keys()
            .iter()
            .filter(|k| !newline_keys.contains(k))
            .cloned()
            .collect();
        let send_key_strs: Vec<&str> = send_keys.iter().map(String::as_str).collect();
        let send = key::Binding::new()
            .with_keys(&send_key_strs)
            .with_help(&keys.editor_send.help().key, "save");
        let nl_strs: Vec<&str> = newline_keys.iter().map(String::as_str).collect();
        let newline = key::Binding::new()
            .with_keys(&nl_strs)
            .with_help(&keys.editor_newline.help().key, "newline");
        vec![
            send,
            key::Binding::new()
                .with_keys(&["esc"])
                .with_help("Esc", "cancel"),
            newline,
        ]
    }

    pub(crate) fn invalidate_view(&mut self) {
        self.visual_generation += 1;
    }

    pub fn visual_generation(&self) -> u64 {
        self.visual_generation
    }

    pub(crate) fn scroll_up(&mut self) {
        if self.scroll_offset > 0 {
            self.user_has_scrolled = true;
            self.bottom_slack = 0;
            self.set_scroll_offset(
                self.scroll_offset
                    .saturating_sub(DEFAULT_SCROLL_AMOUNT as usize),
            );
        }
    }

    pub(crate) fn scroll_down(&mut self) -> Cmd {
        let cmd = self.materialize_deferred_tail_for_range(
            self.scroll_offset,
            self.scroll_offset + self.body_height() + DEFAULT_SCROLL_AMOUNT as usize,
        );
        self.set_scroll_offset(self.scroll_offset + DEFAULT_SCROLL_AMOUNT as usize);
        if self.is_at_bottom() {
            self.user_has_scrolled = false;
        }
        cmd
    }

    pub(crate) fn scroll_page_up(&mut self) {
        if self.work.enabled {
            self.update_scroll_state();
        }
        let body_height = self.body_height();
        self.user_has_scrolled = true;
        self.bottom_slack = 0;
        self.set_scroll_offset(self.scroll_offset.saturating_sub(body_height));
    }

    pub(crate) fn scroll_page_down(&mut self) -> Cmd {
        if self.work.enabled {
            self.update_scroll_state();
        }
        let body_height = self.body_height();
        let cmd = self.materialize_deferred_tail_for_range(
            self.scroll_offset,
            self.scroll_offset + body_height * 2,
        );
        self.set_scroll_offset(self.scroll_offset + body_height);
        if self.is_at_bottom() {
            self.user_has_scrolled = false;
        }
        cmd
    }

    pub(crate) fn scroll_to_top(&mut self) {
        self.user_has_scrolled = true;
        self.bottom_slack = 0;
        self.set_scroll_offset(0);
    }

    pub(crate) fn materialize_deferred_tail(&mut self) -> Cmd {
        if self.deferred_tail.is_empty()
            || self.deferred_tail_index < 0
            || (self.deferred_tail_index as usize) >= self.messages.len()
        {
            return Cmd::none();
        }
        let index = self.deferred_tail_index as usize;
        let updated = {
            let mut guard = lock_msg(&self.messages[index]);
            for chunk in &self.deferred_tail {
                guard.content.push_str(chunk);
            }
            guard.clone()
        };
        let cmd = with_message_view(&self.views[index], |mv| mv.set_message(updated))
            .unwrap_or_else(Cmd::none);
        self.deferred_tail.clear();
        self.deferred_tail_index = -1;
        self.refresh_rendered_item(index);
        self.visual_generation += 1;
        cmd
    }

    pub(crate) fn materialize_deferred_tail_for_range(&mut self, _start: usize, end: usize) -> Cmd {
        if self.deferred_tail.is_empty() {
            return Cmd::none();
        }
        if self.deferred_tail_index < 0
            || (self.deferred_tail_index as usize) >= self.line_offsets.len()
            || end > self.line_offsets[self.deferred_tail_index as usize]
        {
            return self.materialize_deferred_tail();
        }
        Cmd::none()
    }

    pub(crate) fn materialize_deferred_tail_for_interaction(&mut self) -> Cmd {
        if !self.deferred_tail.is_empty() {
            let cmd = self.materialize_deferred_tail();
            self.update_scroll_state();
            self.sync_transcript_scrollbar();
            return cmd;
        }
        Cmd::none()
    }

    pub fn finalize_stream(&mut self) -> Cmd {
        let cmd = self.materialize_deferred_tail_for_interaction();
        self.complete_replies(|_| true);
        cmd
    }

    pub(crate) fn refresh_items(&mut self, changed: &[usize]) {
        if changed.len() == 1 && changed[0] + 1 == self.views.len() {
            self.refresh_rendered_item(changed[0]);
            self.visual_generation += 1;
            return;
        }
        for &i in changed {
            self.invalidate_item(i);
        }
    }

    pub(crate) fn scroll_to_bottom_now(&mut self) -> Cmd {
        let had_deferred = !self.deferred_tail.is_empty();
        let cmd = self.materialize_deferred_tail();
        self.user_has_scrolled = false;
        if !had_deferred && !self.views.is_empty() {
            self.refresh_rendered_item(self.views.len() - 1);
        }
        self.update_scroll_state();
        let total = self.total_scrollable_height();
        self.set_scroll_offset(total);
        cmd
    }

    pub(crate) fn scroll_by_wheel(&mut self, delta: isize) -> Cmd {
        if delta == 0 {
            return Cmd::none();
        }
        let mut cmd = Cmd::none();
        if delta > 0 {
            let requested_end = self.scroll_offset
                + self.body_height()
                + (delta * WHEEL_SCROLL_AMOUNT * DEFAULT_SCROLL_AMOUNT) as usize;
            cmd = self.materialize_deferred_tail_for_range(self.scroll_offset, requested_end);
        }
        let prev_offset = self.scroll_offset;
        let next =
            self.scroll_offset as isize + delta * WHEEL_SCROLL_AMOUNT * DEFAULT_SCROLL_AMOUNT;
        self.set_scroll_offset(next.max(0) as usize);
        if self.scroll_offset == prev_offset {
            return cmd;
        }
        if delta < 0 {
            self.user_has_scrolled = true;
            self.bottom_slack = 0;
        } else if self.is_at_bottom() {
            self.user_has_scrolled = false;
        }
        cmd
    }

    fn reveal_after_scroll(&mut self, before: usize, cmd: Cmd) -> Cmd {
        if before == self.scroll_offset {
            return cmd;
        }
        self.sync_transcript_scrollbar();
        tea::batch(vec![cmd, self.scrollview.reveal_scrollbar()])
    }

    pub fn fade_out_scrollbar(&mut self) -> Cmd {
        self.scrollview.fade_out_scrollbar()
    }

    pub fn scrollbar_opacity(&self) -> f64 {
        self.scrollview.scrollbar_opacity()
    }

    pub fn set_scrollbar_pointer(&mut self, x: i32, y: i32) -> Cmd {
        self.scrollview.set_scrollbar_pointer(x, y)
    }

    pub fn scrollbar_view(&self) -> &scrollview::Model {
        &self.scrollview
    }

    pub fn scrollbar_view_mut(&mut self) -> &mut scrollview::Model {
        &mut self.scrollview
    }

    pub fn clear_scrollbar_pointer(&mut self) {
        self.scrollview.clear_scrollbar_pointer();
    }

    pub(crate) fn set_scroll_offset(&mut self, offset: usize) {
        let before = self.scroll_offset;
        let max_offset = self.total_scrollable_height().saturating_sub(self.height);
        self.scroll_offset = offset.min(max_offset);
        self.sync_transcript_scrollbar();
        if before != self.scroll_offset {
            self.invalidate_view();
        }
    }

    pub(crate) fn is_at_bottom(&self) -> bool {
        if self.messages.is_empty() {
            return true;
        }
        let max_scroll_offset = self.total_scrollable_height().saturating_sub(self.height);
        self.scroll_offset >= max_scroll_offset
    }

    pub(crate) fn is_selectable_message(&self, index: usize) -> bool {
        if index >= self.messages.len() || self.hidden_work_source(index) {
            return false;
        }
        if let Some((owner, true)) = self.compact_work_anchor(index) {
            return index == owner;
        }
        let guard = lock_msg(&self.messages[index]);
        match guard.kind {
            MessageType::Assistant | MessageType::AssistantReasoningBlock => true,
            MessageType::User => guard.session_position.is_some(),
            _ => false,
        }
    }

    fn find_last_selectable_message(&self) -> isize {
        self.find_previous_selectable_message(self.messages.len() as isize)
    }

    fn find_last_assistant_message(&self) -> isize {
        for position in (0..self.messages.len()).rev() {
            let i = self.display_source(position);
            if self.is_selectable_message(i)
                && lock_msg(&self.messages[i]).kind != MessageType::User
            {
                return i as isize;
            }
        }
        -1
    }

    fn find_previous_selectable_message(&self, from_index: isize) -> isize {
        if from_index < 0 {
            return -1;
        }
        let mut position = self.messages.len();
        if (from_index as usize) < position {
            position = self.display_position(from_index as usize);
        }
        for p in (0..position).rev() {
            let i = self.display_source(p);
            if self.is_selectable_message(i) {
                return i as isize;
            }
        }
        -1
    }

    fn find_next_selectable_message(&self, from_index: isize) -> isize {
        let mut position: isize = -1;
        if from_index >= 0 && (from_index as usize) < self.messages.len() {
            position = self.display_position(from_index as usize) as isize;
        }
        for p in ((position + 1) as usize)..self.messages.len() {
            let i = self.display_source(p);
            if self.is_selectable_message(i) {
                return i as isize;
            }
        }
        -1
    }

    fn select_previous_message(&mut self) -> Cmd {
        if self.messages.is_empty() {
            return Cmd::none();
        }
        if self.work.enabled {
            self.update_scroll_state();
        }
        let prev_index = self.find_previous_selectable_message(self.selected_message_index);
        if prev_index >= 0 {
            let old_index = self.selected_message_index;
            self.selected_message_index = prev_index;
            if old_index >= 0 {
                self.invalidate_item(old_index as usize);
            }
            self.invalidate_item(prev_index as usize);
            self.render_dirty = true;
            self.scroll_to_selected_message();
            if self.message_type_changed(old_index, prev_index) {
                return cmd_handler(InvalidateStatusBarMsg);
            }
        }
        Cmd::none()
    }

    fn select_next_message(&mut self) -> Cmd {
        if self.messages.is_empty() {
            return Cmd::none();
        }
        if self.work.enabled {
            self.update_scroll_state();
        }
        let next_index = self.find_next_selectable_message(self.selected_message_index);
        if next_index >= 0 {
            let old_index = self.selected_message_index;
            self.selected_message_index = next_index;
            if old_index >= 0 {
                self.invalidate_item(old_index as usize);
            }
            self.invalidate_item(next_index as usize);
            self.render_dirty = true;
            self.scroll_to_selected_message();
            if self.message_type_changed(old_index, next_index) {
                return cmd_handler(InvalidateStatusBarMsg);
            }
        }
        Cmd::none()
    }

    fn message_type_changed(&self, old_index: isize, new_index: isize) -> bool {
        if old_index < 0 || new_index < 0 {
            return true;
        }
        let old_u = old_index as usize;
        let new_u = new_index as usize;
        if old_u >= self.messages.len() || new_u >= self.messages.len() {
            return true;
        }
        lock_msg(&self.messages[old_u]).kind != lock_msg(&self.messages[new_u]).kind
    }

    fn scroll_to_selected_message(&mut self) {
        if self.selected_message_index < 0
            || (self.selected_message_index as usize) >= self.messages.len()
        {
            return;
        }
        self.update_scroll_state();
        let idx = self.selected_message_index as usize;
        if idx >= self.line_offsets.len() {
            return;
        }
        let mut start_line = self.line_offsets[idx];
        let selected_height = if let Some((owner, true)) = self.compact_work_anchor(idx) {
            start_line = self.line_offsets[owner];
            1
        } else if idx < self.views.len() {
            let view = Arc::clone(&self.views[idx]);
            self.render_item(idx, &view).height
        } else {
            0
        };
        let end_line = start_line + selected_height;
        if start_line < self.scroll_offset || end_line > self.scroll_offset + self.body_height() {
            self.set_scroll_offset(start_line);
        }
    }

    pub(crate) fn should_cache_message(&self, index: usize) -> bool {
        if index >= self.messages.len() {
            return false;
        }
        let guard = lock_msg(&self.messages[index]);
        match guard.kind {
            MessageType::ToolCall => matches!(
                guard.tool_status,
                ToolStatus::Completed | ToolStatus::Error | ToolStatus::Confirmation
            ),
            MessageType::ToolResult | MessageType::User => true,
            MessageType::Assistant => {
                !guard
                    .content
                    .trim_matches(['\r', '\n', '\t', ' '])
                    .is_empty()
                    || !guard.assistant_media.is_empty()
            }
            MessageType::AssistantReasoningBlock => {
                drop(guard);
                if index < self.views.len() {
                    with_reasoning_block(&self.views[index], |b| !b.needs_tick()).unwrap_or(false)
                } else {
                    false
                }
            }
            _ => false,
        }
    }

    pub(crate) fn render_item(&mut self, index: usize, view: &ChildView) -> RenderedItem {
        if index as isize == self.inline_edit_msg_index {
            let rendered = self.render_inline_edit_textarea();
            let lines = split_rendered(&rendered);
            let height = lines.len();
            return RenderedItem {
                lines,
                segments: None,
                height,
            };
        }

        let is_selected = self.focused && index as isize == self.selected_message_index;
        let is_hovered = index as isize == self.hovered_message_index;

        with_message_view(view, |mv| {
            mv.set_selected(is_selected);
            mv.set_hovered(is_hovered);
        });
        with_reasoning_block(view, |b| {
            b.set_selected(is_selected);
        });

        let should_cache = !is_selected && !is_hovered && self.should_cache_message(index);
        if should_cache {
            if let Some(cached) = self.rendered_items.get(&index) {
                return cached.clone();
            }
        }

        let content_width = self.content_width();
        if let Some((segments, true)) =
            with_message_view(view, |mv| mv.rendered_segments(content_width))
        {
            let height = segments.header.len() + segments.stable.len() + segments.tail.len();
            let item = RenderedItem {
                lines: Vec::new(),
                segments: Some(segments),
                height,
            };
            if should_cache {
                self.rendered_items.put(index, item.clone());
            }
            return item;
        }

        let rendered = view_view(view);
        let lines = split_rendered(&rendered);
        let height = lines.len();
        let item = RenderedItem {
            lines,
            segments: None,
            height,
        };
        if should_cache {
            self.rendered_items.put(index, item.clone());
        }
        item
    }

    fn render_inline_edit_textarea(&mut self) -> String {
        let s = styles::current();
        let edit_style = s.user_message_style.clone().border_foreground(&[s.accent]);
        let inner_width = self
            .content_width()
            .saturating_sub(edit_style.get_horizontal_frame_size());
        let view = if let Some(ref mut ta) = self.inline_edit_textarea {
            if inner_width > 0 {
                ta.set_width(inner_width);
            }
            trim_end_of_buffer_lines(&ta.view())
        } else {
            String::new()
        };
        let edit_hint = s.muted_style.render("[editing]");
        let content = format!("{view}\n\n{edit_hint}");
        edit_style.width(self.content_width()).render(&content)
    }

    pub(crate) fn needs_separator(&self, index: usize) -> bool {
        let next = self.next_ordinary_source(index);
        if next >= self.messages.len() {
            return false;
        }
        let cur_guard = lock_msg(&self.messages[index]);
        let next_guard = lock_msg(&self.messages[next]);
        let current_is_tool_call = cur_guard.kind == MessageType::ToolCall;
        let next_is_tool_call = next_guard.kind == MessageType::ToolCall;
        if next_is_tool_call
            && next_guard.tool_call.function.name == transfertask::TOOL_NAME_TRANSFER_TASK
        {
            return true;
        }
        !current_is_tool_call || !next_is_tool_call
    }

    fn refresh_palette_generations(&mut self) {
        let current = PaletteGenerations {
            theme: styles::theme_generation(),
            agent: styles::agent_color_generation(),
            captured: true,
        };
        if !self.palette.captured {
            self.palette = current;
            return;
        }
        if current.theme != self.palette.theme || current.agent != self.palette.agent {
            if current.theme != self.palette.theme {
                self.tool_renderers.invalidate_caches();
            }
            self.palette = current;
            self.invalidate_all_items();
        }
    }

    pub(crate) fn ensure_all_items_rendered(&mut self) {
        self.refresh_palette_generations();
        if self.inline_edit_blink_flag.swap(false, Ordering::SeqCst) {
            self.inline_edit_blink_dirty = true;
            self.visual_generation += 1;
        }
        if !self.render_dirty
            && (!self.rendered_lines.is_empty() || self.active_segments.is_some())
            && (!self.inline_edit_blink_dirty || self.refresh_inline_edit_blink())
        {
            return;
        }
        self.inline_edit_blink_dirty = false;
        self.inline_edit_blink_lines.clear();

        self.rendered_items.ensure_capacity(self.views.len());
        let anchor = if self.work.enabled {
            self.capture_compact_work_anchor()
        } else {
            Default::default()
        };
        self.sync_compact_work();
        let selected_work_pair = if self.selected_message_index >= 0 {
            self.compact_work_anchor(self.selected_message_index as usize)
        } else {
            None
        };
        self.work.ranges.clear();

        if self.views.is_empty() {
            self.rendered_lines.clear();
            self.total_height = 0;
            self.line_offsets.clear();
            self.render_dirty = false;
            return;
        }

        let mut line_capacity = self.views.len();
        let view_len = self.views.len();
        self.rendered_items.range(|index, item| {
            if item.segments.is_none() || *index + 1 != view_len {
                line_capacity += item.height;
            }
            true
        });
        let mut all_lines = Vec::with_capacity(line_capacity);
        self.active_segments = None;
        let mut offsets = vec![0usize; view_len];
        let mut virtual_height = 0usize;

        if self.work.enabled {
            self.work.ends.clear();
            self.work.ends.resize(view_len, 0);
            self.work.offsets.clear();
            if !self.work.order.is_empty() {
                self.work.offsets.resize(view_len, 0);
            }
        }

        for position in 0..view_len {
            let i = self.display_source(position);
            if !self.work.offsets.is_empty() {
                self.work.offsets[position] = virtual_height;
            }
            offsets[i] = virtual_height;
            if self.work.transient.is_some() && i as isize == self.work.transient_source {
                if let Some(ref transient) = self.work.transient {
                    all_lines.push(lock_block(transient).header_view());
                    virtual_height += 1;
                    offsets[i] = virtual_height;
                    if !self.work.offsets.is_empty() {
                        self.work.offsets[position] = virtual_height;
                    }
                }
            }
            if self.hidden_work_source(i) {
                continue;
            }
            let item = if let Some((anchor_idx, true)) = self.compact_work_anchor(i) {
                if anchor_idx != i {
                    continue;
                }
                let block = Arc::clone(&self.work.blocks[&i]);
                let selected =
                    self.focused && selected_work_pair.is_some_and(|(sw, g)| g && sw == i);
                let lines = {
                    let mut b = lock_block(&block);
                    b.set_selected(selected);
                    b.transcript_lines()
                };
                let height = lines.len();
                self.work.ranges.push(CompactWorkRange {
                    anchor: i,
                    start: virtual_height,
                    height,
                    block,
                });
                RenderedItem {
                    lines,
                    segments: None,
                    height,
                }
            } else {
                let view = Arc::clone(&self.views[i]);
                self.render_item(i, &view)
            };
            if item.height == 0 {
                continue;
            }
            let work = self.work_before_reply(position);
            if work >= 0
                && !self.is_work_preview_margin(i, 0, item.first_line())
                && all_lines.last().is_some_and(|l| !blank_transcript_line(l))
            {
                all_lines.push(String::new());
                virtual_height += 1;
                offsets[i] = virtual_height;
                if !self.work.offsets.is_empty() {
                    self.work.offsets[position] = virtual_height;
                }
            }
            if position + 1 == view_len {
                if let Some(seg) = item.segments {
                    self.active_segments = Some(ActiveTranscriptSegments {
                        index: i,
                        start: virtual_height,
                        header: seg.header,
                        stable: seg.stable,
                        tail: seg.tail,
                    });
                    virtual_height += item.height;
                } else {
                    all_lines.extend(item.lines);
                    virtual_height += item.height;
                }
            } else {
                if let Some(seg) = item.segments {
                    all_lines.extend(seg.header);
                    all_lines.extend(seg.stable);
                    all_lines.extend(seg.tail);
                } else {
                    all_lines.extend(item.lines);
                }
                virtual_height += item.height;
            }
            if self.work.enabled {
                self.work.ends[i] = virtual_height;
            }
            if self.display_needs_separator(position) {
                all_lines.push(String::new());
                virtual_height += 1;
            }
        }

        self.rendered_lines = all_lines;
        self.line_offsets = offsets;
        self.total_height = virtual_height;
        self.url_spans.clear();
        self.render_dirty = false;
        self.restore_compact_work_anchor(&anchor);
    }

    fn refresh_inline_edit_blink(&mut self) -> bool {
        let index = self.inline_edit_msg_index;
        if index < 0 || (index as usize) >= self.line_offsets.len() {
            return false;
        }
        let idx = index as usize;
        let start = self.line_offsets[idx];
        let mut end = self.rendered_lines.len();
        if self.work.enabled {
            end = self.work.ends.get(idx).copied().unwrap_or(0);
        } else if idx + 1 < self.line_offsets.len() {
            end = self.line_offsets[idx + 1].saturating_sub(1);
        }
        let view = Arc::clone(&self.views[idx]);
        let item = self.render_item(idx, &view);
        if item.height != end.saturating_sub(start) {
            return false;
        }
        self.inline_edit_blink_lines = item.lines;
        self.inline_edit_blink_dirty = false;
        true
    }

    pub(crate) fn refresh_rendered_item(&mut self, index: usize) -> bool {
        if self.work.enabled
            && index < self.work.sig.len()
            && index < self.messages.len()
            && index < self.views.len()
            && self.work.sig[index]
                != super::work_integration::compact_work_sig_of(
                    &self.messages[index],
                    Some(&self.views[index]),
                )
        {
            self.invalidate_item(index);
            return false;
        }
        let was_at_bottom = self.is_at_bottom();
        if self.compact_work_anchor(index).is_some_and(|(_, g)| g)
            || (self.work.transient.is_some() && index as isize == self.work.transient_source)
            || self.render_dirty
            || (self.rendered_lines.is_empty() && self.active_segments.is_none())
            || self.line_offsets.len() != self.views.len()
            || index >= self.views.len()
        {
            self.invalidate_item(index);
            return false;
        }
        let start = self.line_offsets[index];
        let mut end = self.total_height;
        let position = self.display_position(index);
        if self.work.enabled {
            end = self.work.ends.get(index).copied().unwrap_or(0);
        } else {
            let next = self.next_ordinary_source(index);
            if next < self.line_offsets.len() {
                end = self.line_offsets[next];
            }
            if self.needs_separator(index)
                && end > start
                && self.rendered_line(end as isize - 1).is_empty()
            {
                end -= 1;
            }
        }
        self.rendered_items.delete(&index);
        let view = Arc::clone(&self.views[index]);
        let item = self.render_item(index, &view);
        if index as isize == self.inline_edit_msg_index {
            self.inline_edit_blink_dirty = false;
            self.inline_edit_blink_lines.clear();
        }
        let work = self.work_before_reply(position);
        if work >= 0 {
            let work_end = self.work.ends.get(work as usize).copied().unwrap_or(0);
            let had_gap = work_end < start;
            let needs_gap = item.height > 0
                && !self.is_work_preview_margin(index, 0, item.first_line())
                && !blank_transcript_line(&self.rendered_line(work_end as isize - 1));
            if had_gap != needs_gap {
                self.render_dirty = true;
                return false;
            }
        }
        if position + 1 == self.views.len() {
            if let Some(seg) = item.segments {
                if start > self.rendered_lines.len() {
                    self.render_dirty = true;
                    return false;
                }
                self.rendered_lines.truncate(start);
                self.active_segments = Some(ActiveTranscriptSegments {
                    index,
                    start,
                    header: seg.header,
                    stable: seg.stable,
                    tail: seg.tail,
                });
                self.total_height = start + item.height;
                if self.work.enabled {
                    self.work.ends[index] = self.total_height;
                }
                let max_off = self.total_scrollable_height().saturating_sub(self.height);
                if was_at_bottom && !self.user_has_scrolled {
                    self.scroll_offset = max_off;
                } else {
                    self.scroll_offset = self.scroll_offset.min(max_off);
                }
                self.sync_transcript_scrollbar();
                self.hovered_url = None;
                self.url_spans.clear();
                return true;
            }
        }
        if end < start || end > self.rendered_lines.len() {
            self.render_dirty = true;
            return false;
        }
        if let Some(seg) = self.active_segments.take() {
            if seg.index == index {
                self.rendered_lines.extend(seg.header);
                self.rendered_lines.extend(seg.stable);
                self.rendered_lines.extend(seg.tail);
                end = self.rendered_lines.len();
            } else {
                self.active_segments = Some(seg);
            }
        }
        let item_lines = rendered_item_lines(item);
        let item_height = item_lines.len();
        if index + 1 == self.views.len() && end == self.rendered_lines.len() {
            self.rendered_lines.truncate(start);
            self.rendered_lines.extend(item_lines);
        } else {
            self.rendered_lines.splice(start..end, item_lines);
        }
        let delta = item_height as isize - (end - start) as isize;
        if self.work.enabled {
            self.work.ends[index] = (self.work.ends[index] as isize + delta).max(0) as usize;
        }
        for p in (position + 1)..self.line_offsets.len() {
            let i = self.display_source(p);
            self.line_offsets[i] = (self.line_offsets[i] as isize + delta).max(0) as usize;
            if self.work.enabled && self.work.ends[i] != 0 {
                self.work.ends[i] = (self.work.ends[i] as isize + delta).max(0) as usize;
            }
            if !self.work.offsets.is_empty() {
                self.work.offsets[p] = (self.work.offsets[p] as isize + delta).max(0) as usize;
            }
        }
        for range in &mut self.work.ranges {
            if range.start > start {
                range.start = (range.start as isize + delta).max(0) as usize;
            }
        }
        if let Some(ref mut seg) = self.active_segments {
            if seg.start > start {
                seg.start = (seg.start as isize + delta).max(0) as usize;
            }
        }
        self.total_height = (self.total_height as isize + delta).max(0) as usize;
        let max_off = self.total_scrollable_height().saturating_sub(self.height);
        if was_at_bottom && !self.user_has_scrolled {
            self.scroll_offset = max_off;
        } else {
            self.scroll_offset = self.scroll_offset.min(max_off);
        }
        self.sync_transcript_scrollbar();
        self.hovered_url = None;
        self.url_spans.clear();
        true
    }

    fn refresh_hover_items(&mut self, indices: &[isize]) {
        for &index in indices {
            if index >= 0 {
                self.refresh_rendered_item(index as usize);
            }
        }
    }

    pub(crate) fn invalidate_item(&mut self, index: usize) {
        self.rendered_items.delete(&index);
        self.invalidate_compact_work_source(index);
        self.render_dirty = true;
        self.invalidate_view();
    }

    pub(crate) fn invalidate_all_items(&mut self) {
        self.rendered_items.clear();
        for block in self.work.identities.values() {
            lock_block(block).invalidate();
        }
        self.invalidate_lines();
    }

    pub(crate) fn invalidate_lines(&mut self) {
        self.rendered_lines.clear();
        self.line_offsets.clear();
        self.total_height = 0;
        self.url_spans.clear();
        self.render_dirty = true;
        self.invalidate_view();
    }

    fn finalize_previous_message_view(&mut self) {
        let index = self.last_ordinary_source();
        if index >= 0 && (index as usize) < self.views.len() {
            with_message_view(&self.views[index as usize], |mv| mv.finalize());
        }
    }

    pub fn add_user_message(&mut self, content: &str) -> Cmd {
        self.add_message(types::user(content))
    }

    pub fn add_loading_message(&mut self, description: &str) -> Cmd {
        self.add_message(types::loading(description))
    }

    pub fn replace_loading_with_user(&mut self, content: &str, session_pos: isize) -> Cmd {
        for i in (0..self.messages.len()).rev() {
            if lock_msg(&self.messages[i]).kind != MessageType::Loading {
                continue;
            }
            if i < self.group_start {
                self.group_start -= 1;
            }
            self.messages.remove(i);
            if i < self.views.len() {
                self.views.remove(i);
            }
            self.invalidate_all_items();
            break;
        }
        let mut msg = types::user(content);
        if session_pos >= 0 {
            msg.session_position = Some(session_pos as usize);
        }
        self.add_message(msg)
    }

    pub fn add_error_message(&mut self, content: &str) -> Cmd {
        self.remove_spinner();
        self.add_message(types::error(content))
    }

    pub fn add_shell_output_message(&mut self, content: &str) -> Cmd {
        self.add_message(types::shell_output(content))
    }

    pub fn add_agent_return(&mut self, from_agent: &str, to_agent: &str) -> Cmd {
        if from_agent.is_empty() || to_agent.is_empty() {
            return Cmd::none();
        }
        if self.work.enabled {
            self.finish_reasoning_preview(from_agent, "", "");
        }
        self.add_before_pending_spinner(types::agent_return(from_agent, to_agent))
    }

    pub fn add_routing_decision(&mut self, decision: Option<&RoutingDecision>) -> Cmd {
        if let Some(msg) = handoff_message(decision) {
            let d = decision.unwrap();
            let cmd = self.add_before_pending_spinner(msg);
            self.add_work_transition(MessageType::AgentHandoff, &d.from_agent, &d.to_agent);
            return cmd;
        }
        Cmd::none()
    }

    fn add_before_pending_spinner(&mut self, msg: Message) -> Cmd {
        let trailing_spinner = self.last_message().and_then(|last| {
            let guard = lock_msg(&last);
            if guard.kind == MessageType::Spinner {
                Some((guard.sender.clone(), guard.content.clone()))
            } else {
                None
            }
        });
        if trailing_spinner.is_some() {
            self.remove_spinner();
        }
        let mut cmds = vec![self.add_message(msg)];
        if let Some((sender, content)) = trailing_spinner {
            cmds.push(self.add_message(types::spinner_labeled(&sender, &content)));
        }
        tea::batch(cmds)
    }

    pub fn add_assistant_message(&mut self, sender: &str, label: &str) -> Cmd {
        self.remove_spinner();
        if label.is_empty() {
            self.add_message(types::spinner())
        } else {
            self.add_message(types::spinner_labeled(sender, label))
        }
    }

    pub fn add_cancelled_message(&mut self) -> Cmd {
        self.finalize_previous_message_view();
        let msg = shared_message(types::cancelled());
        let view = self.create_message_view(&msg);
        self.messages.push(msg);
        self.views.push(Arc::clone(&view));
        self.render_dirty = true;
        view_init(&view)
    }

    pub fn add_welcome_message(&mut self, content: &str) -> Cmd {
        if content.is_empty() || !self.views.is_empty() {
            return Cmd::none();
        }
        let msg = shared_message(types::welcome(content));
        let view = self.create_message_view(&msg);
        self.messages.push(msg);
        self.views.push(Arc::clone(&view));
        self.render_dirty = true;
        view_init(&view)
    }

    fn add_message(&mut self, msg: Message) -> Cmd {
        if msg.kind == MessageType::User {
            self.finish_reasoning_preview("", "", "");
        }
        self.clear_selection();
        let should_auto_scroll = !self.user_has_scrolled;

        self.finalize_previous_message_view();
        self.session_state.set_previous_message(Some(msg.clone()));
        let shared = shared_message(msg);
        let view = self.create_message_view(&shared);
        self.messages.push(shared);
        self.views.push(Arc::clone(&view));
        self.render_dirty = true;
        self.invalidate_view();

        let mut cmds = Vec::new();
        let init_cmd = view_init(&view);
        if !init_cmd.is_none() {
            cmds.push(init_cmd);
        }
        if should_auto_scroll {
            cmds.push(cmd_handler(ScrollToBottomMsg));
        }
        tea::batch(cmds)
    }

    pub fn load_from_session(
        &mut self,
        sess: &Session,
        generated_media: Option<&HashMap<usize, Vec<AssistantMedia>>>,
    ) -> Cmd {
        self.group_start = 0;
        self.stop_animations();
        self.release_compact_work();
        let enabled = self.work.enabled;
        let replies = self.work.replies;
        self.work = CompactWork::new(Arc::clone(&self.ar));
        self.work.enabled = enabled;
        self.work.replies = replies;
        self.messages.clear();
        self.views.clear();
        self.ordinary_only.clear();
        self.active_segments = None;
        self.invalidate_all_items();
        self.scroll_offset = 0;
        self.bottom_slack = 0;
        self.selected_message_index = -1;
        self.hovered_message_index = -1;
        self.hovered_url = None;

        let mut tool_results: HashMap<String, ToolCallResult> = HashMap::new();
        for item in &sess.messages {
            if let Some(ref smsg) = item.message {
                if smsg.message.role == MessageRole::Tool && !smsg.message.tool_call_id.is_empty() {
                    tool_results.insert(
                        smsg.message.tool_call_id.clone(),
                        ToolCallResult {
                            output: smsg.message.content.clone(),
                            is_error: smsg.message.is_error,
                            meta: smsg.message.tool_result_meta.clone(),
                            ..Default::default()
                        },
                    );
                }
            }
        }

        let mut replay_boundary: Option<SharedMessage> = None;
        let mut ordinary_reasoning: Option<ChildView> = None;
        let mut compact_reasoning: Option<ChildView> = None;

        for (pos, item) in sess.messages.iter().enumerate() {
            if let Some(ref err) = item.error {
                let msg = shared_message(types::error(&err.message));
                let view = self.create_message_view(&msg);
                self.append_session_message(msg, view);
                continue;
            }
            let Some(ref smsg) = item.message else {
                continue;
            };
            if smsg.implicit {
                continue;
            }
            match smsg.message.role {
                MessageRole::User => {
                    replay_boundary = None;
                    let mut msg = types::user(&smsg.message.content);
                    msg.session_position = Some(pos);
                    let shared = shared_message(msg);
                    let view = self.create_message_view(&shared);
                    self.append_session_message(shared, view);
                }
                MessageRole::Assistant => {
                    let has_reasoning = !smsg.message.reasoning_content.is_empty();
                    let visible_content = visible_assistant_content(&smsg.message.content);
                    let has_content = !visible_content.is_empty();
                    let has_tool_calls = !smsg.message.tool_calls.is_empty();
                    let mut reasoning_view: Option<ChildView> = None;

                    if has_reasoning {
                        let view = self.get_or_create_replay_reasoning_block(
                            &smsg.agent_name,
                            &replay_boundary,
                            &mut ordinary_reasoning,
                            &mut compact_reasoning,
                        );
                        with_reasoning_block(&view, |b| {
                            b.append_reasoning(&smsg.message.reasoning_content);
                        });
                        let last_idx = self.last_ordinary_source();
                        if last_idx >= 0 {
                            let mut guard = lock_msg(&self.messages[last_idx as usize]);
                            if !guard.content.is_empty() {
                                guard.content.push_str("\n\n");
                            }
                            guard.content.push_str(&smsg.message.reasoning_content);
                        }
                        if ordinary_reasoning.as_ref().is_some_and(|or| {
                            super::common::view_ptr(or) == super::common::view_ptr(&view)
                        }) {
                            if let Some(ref cr) = compact_reasoning {
                                let text = with_reasoning_block(cr, |b| {
                                    b.append_reasoning(&smsg.message.reasoning_content);
                                    b.reasoning()
                                })
                                .unwrap_or_default();
                                if let Some(last) = self.last_message() {
                                    lock_msg(&last).content = text;
                                }
                            }
                        }
                        reasoning_view = Some(view);
                    }

                    let restored_media = generated_media
                        .and_then(|gm| gm.get(&pos))
                        .cloned()
                        .unwrap_or_default();
                    if has_content || !restored_media.is_empty() {
                        let mut msg = types::agent(
                            MessageType::Assistant,
                            &smsg.agent_name,
                            &visible_content,
                        );
                        msg.session_id = sess.id.clone();
                        msg.message_id = smsg.message.message_id.clone();
                        msg.assistant_media = restored_media;
                        let shared = shared_message(msg);
                        let view = self.create_message_view(&shared);
                        self.append_session_message(shared, view);
                    }

                    if has_tool_calls {
                        let attach_to_reasoning = reasoning_view.is_some() && !has_content;
                        for (i, tc) in smsg.message.tool_calls.iter().enumerate() {
                            let mut tool_def = smsg
                                .message
                                .tool_definitions
                                .get(i)
                                .cloned()
                                .unwrap_or_default();
                            if tool_def.name.is_empty()
                                && tc.function.name == handoff::TOOL_NAME_HANDOFF
                            {
                                tool_def.name = tc.function.name.clone();
                            }
                            let result = tool_results.get(&tc.id);
                            if attach_to_reasoning {
                                if let Some(ref rv) = reasoning_view {
                                    add_replay_reasoning_tool(
                                        rv,
                                        &smsg.agent_name,
                                        tc,
                                        &tool_def,
                                        result,
                                    );
                                    if ordinary_reasoning.as_ref().is_some_and(|or| {
                                        super::common::view_ptr(or) == super::common::view_ptr(rv)
                                    }) {
                                        if let Some(ref cr) = compact_reasoning {
                                            add_replay_reasoning_tool(
                                                cr,
                                                &smsg.agent_name,
                                                tc,
                                                &tool_def,
                                                result,
                                            );
                                        }
                                    }
                                }
                            } else {
                                let mut tool_msg = types::tool_call_message(
                                    &smsg.agent_name,
                                    tc.clone(),
                                    tool_def,
                                    ToolStatus::Completed,
                                );
                                if let Some(res) = result {
                                    tool_msg.content = res.output.replace('\t', "    ");
                                    tool_msg.tool_result = Some(res.without_payload());
                                    if res.is_error {
                                        tool_msg.tool_status = ToolStatus::Error;
                                    }
                                }
                                let shared = shared_message(tool_msg);
                                let view = self.create_tool_call_view(&shared);
                                self.append_session_message(shared, view);
                            }
                        }
                        for tc in &smsg.message.tool_calls {
                            if let Some((typ, target)) = work_transition_for_tool(tc) {
                                if let Some(res) = tool_results.get(&tc.id) {
                                    if !res.is_error
                                        && !target.is_empty()
                                        && target != smsg.agent_name
                                    {
                                        self.add_work_transition(typ, &smsg.agent_name, &target);
                                        replay_boundary = self.last_message();
                                    }
                                }
                            }
                        }
                    }
                }
                MessageRole::Tool => {}
                _ => {}
            }
        }

        let mut cmds: Vec<Cmd> = self.views.iter().map(view_init).collect();
        for i in 0..self.views.len().saturating_sub(1) {
            with_message_view(&self.views[i], |mv| mv.finalize());
        }
        cmds.push(self.scroll_to_bottom());
        tea::batch(cmds)
    }

    fn append_session_message(&mut self, msg: SharedMessage, view: ChildView) {
        let is_compact = compact_only(&lock_msg(&msg));
        if !is_compact {
            let snapshot = lock_msg(&msg).clone();
            self.session_state.set_previous_message(Some(snapshot));
        }
        self.messages.push(msg);
        self.views.push(view);
    }

    fn get_or_create_replay_reasoning_block(
        &mut self,
        agent_name: &str,
        replay_boundary: &Option<SharedMessage>,
        ordinary_reasoning: &mut Option<ChildView>,
        compact_reasoning: &mut Option<ChildView>,
    ) -> ChildView {
        let last_idx = self.last_ordinary_source();
        if last_idx >= 0 {
            let idx = last_idx as usize;
            let matches = {
                let guard = lock_msg(&self.messages[idx]);
                guard.kind == MessageType::AssistantReasoningBlock && guard.sender == agent_name
            };
            if matches {
                let is_rb = super::common::view_is_reasoning(&self.views[idx]);
                if is_rb {
                    let view = Arc::clone(&self.views[idx]);
                    let at_boundary = replay_boundary
                        .as_ref()
                        .zip(self.last_message())
                        .is_some_and(|(rb, last)| Arc::ptr_eq(rb, &last));
                    if at_boundary {
                        let (ord, cmp) = self.split_replay_reasoning(idx, &view);
                        *ordinary_reasoning = Some(ord);
                        *compact_reasoning = Some(cmp);
                    }
                    return view;
                }
            }
        }

        *ordinary_reasoning = None;
        *compact_reasoning = None;
        let id = next_block_id(&mut self.block_id_counter);
        let mut block = ReasoningBlock::new(
            Arc::clone(&self.ar),
            id,
            agent_name.to_string(),
            Arc::clone(&self.session_reader),
        )
        .with_tool_renderers(Arc::clone(&self.tool_renderers));
        block.set_size(self.content_width(), 0);
        let view = wrap_view(block);
        let msg = shared_message(Message {
            kind: MessageType::AssistantReasoningBlock,
            sender: agent_name.to_string(),
            ..Default::default()
        });
        self.append_session_message(msg, Arc::clone(&view));
        view
    }

    pub fn add_or_update_tool_call(
        &mut self,
        agent_name: &str,
        tool_call: ToolCall,
        tool_def: Tool,
        status: ToolStatus,
    ) -> Cmd {
        for i in (0..self.messages.len()).rev() {
            if lock_msg(&self.messages[i]).kind == MessageType::AssistantReasoningBlock {
                if let Some(true) =
                    with_reasoning_block(&self.views[i], |b| b.has_tool_call(&tool_call.id))
                {
                    with_reasoning_block(&self.views[i], |b| {
                        b.update_tool_call(&tool_call.id, status, &tool_call.function.arguments);
                    });
                    self.invalidate_item(i);
                    return Cmd::none();
                }
            }
        }

        for i in (0..self.messages.len()).rev() {
            let matched = {
                let mut guard = lock_msg(&self.messages[i]);
                if guard.kind == MessageType::ToolCall && guard.tool_call.id == tool_call.id {
                    guard.set_tool_status(status);
                    if !tool_call.function.arguments.is_empty() {
                        if status == ToolStatus::Pending {
                            guard
                                .tool_call
                                .function
                                .arguments
                                .push_str(&tool_call.function.arguments);
                        } else {
                            guard.tool_call.function.arguments =
                                tool_call.function.arguments.clone();
                        }
                    }
                    true
                } else {
                    false
                }
            };
            if matched {
                self.invalidate_item(i);
                return Cmd::none();
            }
        }

        self.remove_spinner();

        if let Some((block_view, block_idx)) = self.get_active_reasoning_block(agent_name) {
            let msg = types::tool_call_message(agent_name, tool_call, tool_def, status);
            let cmd = with_reasoning_block(&block_view, |b| b.add_tool_call(msg))
                .unwrap_or_else(Cmd::none);
            self.invalidate_item(block_idx);
            return cmd;
        }

        self.finalize_previous_message_view();
        let msg = shared_message(types::tool_call_message(
            agent_name, tool_call, tool_def, status,
        ));
        let view = self.create_tool_call_view(&msg);
        self.messages.push(msg);
        self.views.push(Arc::clone(&view));
        self.render_dirty = true;
        view_init(&view)
    }

    pub fn append_tool_output(&mut self, msg: &ToolCallOutputEvent) -> Cmd {
        if msg.output.is_empty() {
            return Cmd::none();
        }
        for i in (0..self.messages.len()).rev() {
            if lock_msg(&self.messages[i]).kind == MessageType::AssistantReasoningBlock {
                if let Some(true) = with_reasoning_block(&self.views[i], |b| {
                    b.append_tool_output(&msg.tool_call_id, &msg.output)
                }) {
                    self.invalidate_item(i);
                    return Cmd::none();
                }
            }
        }
        for i in (0..self.messages.len()).rev() {
            let matched = {
                let mut guard = lock_msg(&self.messages[i]);
                if guard.kind == MessageType::ToolCall && guard.tool_call.id == msg.tool_call_id {
                    guard.append_tool_output(&msg.output);
                    if guard.tool_status == ToolStatus::Pending {
                        guard.set_tool_status(ToolStatus::Running);
                    }
                    true
                } else {
                    false
                }
            };
            if matched {
                self.invalidate_item(i);
                return Cmd::none();
            }
        }
        Cmd::none()
    }

    pub fn add_tool_result(&mut self, msg: &ToolCallResponseEvent, status: ToolStatus) -> Cmd {
        for i in (0..self.messages.len()).rev() {
            if lock_msg(&self.messages[i]).kind == MessageType::AssistantReasoningBlock {
                let hit = with_reasoning_block(&self.views[i], |b| {
                    let prev = b.tool_call(&msg.tool_call_id)?;
                    let was_completed = prev.tool_status == ToolStatus::Completed;
                    let cmd = b.update_tool_result(
                        &msg.tool_call_id,
                        &msg.response,
                        status,
                        msg.result.as_ref(),
                    );
                    let call = b.tool_call(&msg.tool_call_id).unwrap_or(prev);
                    Some((call, was_completed, cmd))
                })
                .flatten();
                if let Some((call, was_completed, cmd)) = hit {
                    self.invalidate_item(i);
                    self.note_work_tool_result(&call, msg.result.as_ref(), was_completed);
                    return cmd;
                }
            }
        }
        for i in (0..self.messages.len()).rev() {
            let hit = {
                let mut guard = lock_msg(&self.messages[i]);
                if guard.kind == MessageType::ToolCall && guard.tool_call.id == msg.tool_call_id {
                    let was_completed = guard.tool_status == ToolStatus::Completed;
                    guard.content = msg.response.replace('\t', "    ");
                    guard.set_tool_status(status);
                    guard.tool_result = msg.result.as_ref().map(|r| r.without_payload());
                    guard.images = tuiimage::from_tool_result(msg.result.as_ref());
                    Some((guard.clone(), was_completed))
                } else {
                    None
                }
            };
            if let Some((snapshot, was_completed)) = hit {
                self.invalidate_item(i);
                super::common::view_stop_animation(&self.views[i]);
                let view = self.create_tool_call_view(&self.messages[i]);
                self.views[i] = Arc::clone(&view);
                self.note_work_tool_result(&snapshot, msg.result.as_ref(), was_completed);
                return view_init(&view);
            }
        }
        Cmd::none()
    }

    pub fn break_message_group(&mut self) {
        self.group_start = self.messages.len();
        if let Some(last) = self.last_message() {
            if lock_msg(&last).kind == MessageType::Spinner {
                self.group_start = self.group_start.saturating_sub(1);
            }
        }
    }

    pub fn append_to_last_message(&mut self, agent_name: &str, content: &str) -> Cmd {
        if has_visible_work_prose(content) {
            self.finish_reasoning_preview(agent_name, "", "");
        }
        self.append_to_last_message_inner(agent_name, content)
    }

    pub(crate) fn append_to_last_message_inner(&mut self, agent_name: &str, content: &str) -> Cmd {
        self.remove_spinner();
        if self.messages.is_empty() {
            return self.add_streaming_reply(agent_name, content);
        }
        let last_idx = self.messages.len() - 1;
        let same_group = last_idx >= self.group_start && {
            let guard = lock_msg(&self.messages[last_idx]);
            guard.kind == MessageType::Assistant && guard.sender == agent_name
        };
        if same_group {
            if self.user_has_scrolled {
                let mut materialize_cmd = Cmd::none();
                if self.deferred_tail.is_empty() || self.deferred_tail_index != last_idx as isize {
                    materialize_cmd = self.materialize_deferred_tail();
                    self.deferred_tail_index = last_idx as isize;
                }
                self.deferred_tail.push(content.to_string());
                return materialize_cmd;
            }
            let materialize_cmd = self.materialize_deferred_tail();
            lock_msg(&self.messages[last_idx]).content.push_str(content);
            let cmd = with_message_view(&self.views[last_idx], |mv| mv.append_content(content))
                .unwrap_or_else(Cmd::none);
            self.refresh_rendered_item(last_idx);
            self.visual_generation += 1;
            return tea::batch(vec![materialize_cmd, cmd]);
        }
        self.add_streaming_reply(agent_name, content)
    }

    fn add_streaming_reply(&mut self, agent_name: &str, content: &str) -> Cmd {
        let cmd = self.add_message(types::agent(MessageType::Assistant, agent_name, content));
        if let Some(last) = self.views.last() {
            with_message_view(last, |mv| mv.set_streaming(true));
        }
        cmd
    }

    pub fn append_assistant_media(&mut self, agent_name: &str, media: Vec<AssistantMedia>) -> Cmd {
        if media.is_empty() {
            return Cmd::none();
        }
        self.remove_spinner();
        if !self.messages.is_empty() {
            let last_idx = self.messages.len() - 1;
            let same_group = last_idx >= self.group_start && {
                let guard = lock_msg(&self.messages[last_idx]);
                guard.kind == MessageType::Assistant && guard.sender == agent_name
            };
            if same_group {
                let updated = {
                    let mut guard = lock_msg(&self.messages[last_idx]);
                    guard.assistant_media.extend(media);
                    guard.clone()
                };
                let cmd = with_message_view(&self.views[last_idx], |mv| mv.set_message(updated))
                    .unwrap_or_else(Cmd::none);
                self.invalidate_item(last_idx);
                return cmd;
            }
        }
        let mut msg = types::agent(MessageType::Assistant, agent_name, "");
        msg.assistant_media = media;
        self.add_message(msg)
    }

    pub fn update_assistant_media(&mut self, media: &[AssistantMedia]) -> Cmd {
        let mut by_id = HashMap::with_capacity(media.len());
        for item in media {
            if item.id != 0 {
                by_id.insert(item.id, item.clone());
            }
        }
        if by_id.is_empty() {
            return Cmd::none();
        }
        let mut cmds = Vec::new();
        for i in 0..self.messages.len() {
            let updated_opt = {
                let mut guard = lock_msg(&self.messages[i]);
                let mut changed = false;
                for item in &mut guard.assistant_media {
                    if let Some(resolved) = by_id.get(&item.id) {
                        let mut r = resolved.clone();
                        r.key = item.key.clone();
                        *item = r;
                        changed = true;
                    }
                }
                if changed {
                    Some(guard.clone())
                } else {
                    None
                }
            };
            let Some(updated) = updated_opt else {
                continue;
            };
            if let Some(cmd) = with_message_view(&self.views[i], |mv| mv.set_message(updated)) {
                if !cmd.is_none() {
                    cmds.push(cmd);
                }
            }
            self.invalidate_item(i);
        }
        tea::batch(cmds)
    }

    pub fn append_reasoning(&mut self, agent_name: &str, content: &str) -> Cmd {
        self.remove_spinner();
        if self.messages.is_empty() {
            return self.add_reasoning_block(agent_name, content);
        }
        let last_idx = self.messages.len() - 1;
        let same_group = last_idx >= self.group_start && {
            let guard = lock_msg(&self.messages[last_idx]);
            guard.kind == MessageType::AssistantReasoningBlock && guard.sender == agent_name
        };
        if same_group && super::common::view_is_reasoning(&self.views[last_idx]) {
            let view = Arc::clone(&self.views[last_idx]);
            self.mark_live_reasoning(&view);
            with_reasoning_block(&view, |b| b.append_reasoning(content));
            lock_msg(&self.messages[last_idx]).content.push_str(content);
            self.invalidate_item(last_idx);
            return Cmd::none();
        }
        self.add_reasoning_block(agent_name, content)
    }

    pub(crate) fn last_message(&self) -> Option<SharedMessage> {
        self.messages.last().cloned()
    }

    fn add_reasoning_block(&mut self, agent_name: &str, content: &str) -> Cmd {
        self.clear_selection();
        let should_auto_scroll = !self.user_has_scrolled;

        let msg = shared_message(Message {
            kind: MessageType::AssistantReasoningBlock,
            sender: agent_name.to_string(),
            content: content.to_string(),
            ..Default::default()
        });
        let id = next_block_id(&mut self.block_id_counter);
        let mut block = ReasoningBlock::new(
            Arc::clone(&self.ar),
            id,
            agent_name.to_string(),
            Arc::clone(&self.session_reader),
        )
        .with_tool_renderers(Arc::clone(&self.tool_renderers));
        block.set_reasoning(content);
        block.set_size(self.content_width(), 0);
        let view = wrap_view(block);

        self.session_state
            .set_previous_message(Some(lock_msg(&msg).clone()));
        self.messages.push(msg);
        self.views.push(Arc::clone(&view));
        self.mark_live_reasoning(&view);
        self.render_dirty = true;

        let mut cmds = Vec::new();
        let init_cmd = view_init(&view);
        if !init_cmd.is_none() {
            cmds.push(init_cmd);
        }
        if should_auto_scroll {
            cmds.push(cmd_handler(ScrollToBottomMsg));
        }
        tea::batch(cmds)
    }

    fn get_active_reasoning_block(&self, agent_name: &str) -> Option<(ChildView, usize)> {
        if self.messages.is_empty() {
            return None;
        }
        let last_idx = self.messages.len() - 1;
        if last_idx >= self.group_start {
            let guard = lock_msg(&self.messages[last_idx]);
            if guard.kind == MessageType::AssistantReasoningBlock
                && guard.sender == agent_name
                && super::common::view_is_reasoning(&self.views[last_idx])
            {
                return Some((Arc::clone(&self.views[last_idx]), last_idx));
            }
        }
        None
    }

    pub fn scroll_to_bottom(&self) -> Cmd {
        cmd_handler(ScrollToBottomMsg)
    }

    pub fn adjust_bottom_slack(&mut self, delta: isize) {
        if delta == 0 {
            return;
        }
        if self.bottom_slack == 0 {
            self.slack_remainder = Duration::ZERO;
        }
        let next = self.bottom_slack as isize + delta;
        self.bottom_slack = next.max(0).min(self.max_bottom_slack() as isize) as usize;
    }

    pub(crate) fn content_width(&self) -> usize {
        self.scrollview.content_width()
    }

    pub(crate) fn total_scrollable_height(&self) -> usize {
        let total = self.total_height + self.bottom_slack;
        total + self.sticky_work_bottom_reserve(total)
    }

    pub(crate) fn create_tool_call_view(&self, msg: &SharedMessage) -> ChildView {
        lock_msg(msg).compact_work_tool = self.work.enabled;
        let mut view = self.tool_renderers.new_view(
            Arc::clone(&self.ar),
            Arc::clone(msg),
            Arc::clone(&self.session_reader),
        );
        view.set_size(self.content_width(), 0);
        Arc::new(Mutex::new(view))
    }

    pub(crate) fn create_message_view(&self, msg: &SharedMessage) -> ChildView {
        if lock_msg(msg).kind == MessageType::ToolCall {
            return self.create_tool_call_view(msg);
        }
        let snapshot = lock_msg(msg).clone();
        let mut view = match self.markdown {
            Some(ref display) => MessageView::new(Arc::clone(&self.ar), snapshot)
                .with_markdown_display(Arc::clone(display)),
            None => MessageView::new(Arc::clone(&self.ar), snapshot),
        };
        view.set_size(self.content_width(), 0);
        wrap_view(view)
    }

    pub fn remove_spinner(&mut self) {
        if self.messages.is_empty() {
            return;
        }
        let last_idx = self.messages.len() - 1;
        if lock_msg(&self.messages[last_idx]).kind == MessageType::Spinner {
            if last_idx < self.views.len() {
                super::common::view_stop_animation(&self.views[last_idx]);
                self.views.truncate(last_idx);
            }
            self.messages.truncate(last_idx);
            self.rendered_lines.clear();
            self.line_offsets.clear();
            self.total_height = 0;
            self.url_spans.clear();
            self.render_dirty = true;
            self.invalidate_view();
        }
    }

    pub(crate) fn remove_pending_tool_call_messages(&mut self) {
        self.remove_tool_call_messages(|msg| {
            matches!(msg.tool_status, ToolStatus::Pending | ToolStatus::Running)
        });
    }

    pub fn remove_tool_calls(&mut self, tool_call_ids: &[String]) {
        for i in 0..self.messages.len() {
            if lock_msg(&self.messages[i]).kind != MessageType::AssistantReasoningBlock
                || i >= self.views.len()
            {
                continue;
            }
            let mut removed_any = false;
            with_reasoning_block(&self.views[i], |b| {
                for id in tool_call_ids {
                    if b.remove_tool_call(id) {
                        removed_any = true;
                    }
                }
            });
            if removed_any {
                self.invalidate_item(i);
            }
        }
        self.remove_tool_call_messages(|msg| tool_call_ids.contains(&msg.tool_call.id));
    }

    fn remove_tool_call_messages(&mut self, matcher: impl Fn(&Message) -> bool) {
        let mut kept_msgs = Vec::with_capacity(self.messages.len());
        let mut kept_views = Vec::with_capacity(self.views.len());
        let mut removed_before_group = 0usize;
        let orig_len = self.messages.len();

        for (i, msg) in self.messages.drain(..).enumerate() {
            let is_match = {
                let guard = lock_msg(&msg);
                guard.kind == MessageType::ToolCall && matcher(&guard)
            };
            if is_match {
                if i < self.group_start {
                    removed_before_group += 1;
                }
                if i < self.views.len() {
                    super::common::view_stop_animation(&self.views[i]);
                }
                continue;
            }
            kept_msgs.push(msg);
            if i < self.views.len() {
                kept_views.push(Arc::clone(&self.views[i]));
            }
        }
        self.messages = kept_msgs;
        self.views = kept_views;
        if self.messages.len() != orig_len {
            self.group_start = self.group_start.saturating_sub(removed_before_group);
            self.invalidate_all_items();
        }
    }

    fn stop_reasoning_block_animations(&mut self) {
        self.finish_reasoning_preview("", "", "");
        for i in 0..self.messages.len() {
            if lock_msg(&self.messages[i]).kind != MessageType::AssistantReasoningBlock
                || i >= self.views.len()
            {
                continue;
            }
            if super::common::view_is_reasoning(&self.views[i]) {
                super::common::view_stop_animation(&self.views[i]);
                self.invalidate_item(i);
            }
        }
    }

    fn label_hit(&mut self, msg_idx: usize, local_line: usize, col: usize, label: &str) -> bool {
        if msg_idx >= self.messages.len() || msg_idx >= self.views.len() {
            return false;
        }
        let view = Arc::clone(&self.views[msg_idx]);
        let item = self.render_item(msg_idx, &view);
        let lines = rendered_item_lines(item);
        if local_line >= lines.len() {
            return false;
        }
        let plain = ansi::strip(&lines[local_line]);
        let Some((before, _)) = plain.split_once(label) else {
            return false;
        };
        let label_start = ansi::string_width(before);
        col >= label_start && col < label_start + ansi::string_width(label)
    }

    fn is_action_row_visible(&self, msg_idx: usize) -> bool {
        msg_idx as isize == self.hovered_message_index
            || (self.focused && msg_idx as isize == self.selected_message_index)
    }

    fn is_edit_label_click(&mut self, msg_idx: usize, local_line: usize, col: usize) -> bool {
        if msg_idx >= self.messages.len() {
            return false;
        }
        {
            let guard = lock_msg(&self.messages[msg_idx]);
            if guard.kind != MessageType::User || guard.session_position.is_none() {
                return false;
            }
        }
        if local_line != 0 || !self.is_action_row_visible(msg_idx) {
            return false;
        }
        self.label_hit(msg_idx, local_line, col, types::USER_MESSAGE_EDIT_LABEL)
    }

    fn code_block_at(&mut self, msg_idx: usize, local_line: usize, col: usize) -> Option<String> {
        if msg_idx >= self.messages.len() || msg_idx >= self.views.len() {
            return None;
        }
        let blocks = with_message_view(&self.views[msg_idx], |mv| mv.code_blocks().to_vec())?;
        if blocks.is_empty() {
            return None;
        }
        let view = Arc::clone(&self.views[msg_idx]);
        let item = self.render_item(msg_idx, &view);
        let lines = rendered_item_lines(item);
        let rendered_line = lines.get(local_line)?;
        code_block_copy_at(&blocks, local_line, col, rendered_line)
    }

    fn is_copy_label_click(&mut self, msg_idx: usize, local_line: usize, col: usize) -> bool {
        if msg_idx >= self.messages.len() || !self.is_action_row_visible(msg_idx) {
            return false;
        }
        let kind = lock_msg(&self.messages[msg_idx]).kind;
        match kind {
            MessageType::User => {
                if local_line != 0 {
                    return false;
                }
            }
            MessageType::Assistant => {}
            _ => return false,
        }
        self.label_hit(msg_idx, local_line, col, types::MESSAGE_COPY_LABEL)
    }

    fn is_retry_label_click(&mut self, msg_idx: usize, local_line: usize, col: usize) -> bool {
        if msg_idx >= self.messages.len()
            || lock_msg(&self.messages[msg_idx]).kind != MessageType::Error
        {
            return false;
        }
        self.label_hit(msg_idx, local_line, col, types::ERROR_RETRY_LABEL)
    }

    fn copy_message_to_clipboard(&self, msg_idx: usize) -> Cmd {
        if msg_idx >= self.messages.len() {
            return Cmd::none();
        }
        let content = lock_msg(&self.messages[msg_idx]).content.clone();
        if content.is_empty() {
            return Cmd::none();
        }
        copy_text_to_clipboard_silent(&content)
    }

    pub(crate) fn mouse_to_line_col(&mut self, x: i32, y: i32) -> (isize, usize) {
        self.update_scroll_state();
        let adjusted_x = (x - self.x_pos).max(0) as usize;
        let adjusted_y = y - self.y_pos;
        let inset = self.sticky_work_inset() as i32;
        if adjusted_y >= 0
            && adjusted_y < inset
            && x >= self.x_pos
            && x < self.x_pos + self.content_width() as i32
        {
            return (-1, 0);
        }
        let line = self.scroll_offset as isize + (adjusted_y - inset).max(0) as isize;
        if adjusted_y >= inset && self.work_preview_gap_reply_at(line) >= 0 {
            return (-1, 0);
        }
        (line, adjusted_x)
    }

    fn is_mouse_on_scrollbar(&self, x: i32, y: i32) -> bool {
        if self.total_scrollable_height() <= self.height {
            return false;
        }
        x == self.scrollview.scrollbar_x() && y >= self.y_pos && y < self.y_pos + self.height as i32
    }

    pub fn is_scrollbar_dragging(&self) -> bool {
        self.scrollview.is_dragging()
    }

    pub fn is_selecting(&self) -> bool {
        self.selection.mouse_button_down && self.selection.active
    }

    pub fn is_mouse_on_scrollbar_at(&self, x: i32, y: i32) -> bool {
        self.is_mouse_on_scrollbar(x, y)
    }

    fn handle_scrollview_update(&mut self, msg: Msg) -> Cmd {
        let mut materialize_cmd = Cmd::none();
        if self.scrollview.is_dragging() {
            materialize_cmd = self.materialize_deferred_tail_for_interaction();
        }
        self.update_scroll_state();
        self.sync_transcript_scrollbar();
        let (_, cmd) = self.scrollview.update_mouse(&msg);
        self.scroll_offset = self.scrollview.scroll_offset();
        if self.is_at_bottom() {
            self.user_has_scrolled = false;
        } else {
            self.user_has_scrolled = true;
            self.bottom_slack = 0;
        }
        tea::batch(vec![materialize_cmd, cmd])
    }

    pub(crate) fn has_animated_content(&self) -> bool {
        for (i, msg) in self.messages.iter().enumerate() {
            let guard = lock_msg(msg);
            match guard.kind {
                MessageType::Spinner | MessageType::Loading => return true,
                MessageType::ToolCall => {
                    if matches!(guard.tool_status, ToolStatus::Pending | ToolStatus::Running) {
                        return true;
                    }
                }
                MessageType::AssistantReasoningBlock => {
                    drop(guard);
                    if i < self.views.len()
                        && with_reasoning_block(&self.views[i], |b| b.needs_tick()).unwrap_or(false)
                    {
                        return true;
                    }
                }
                _ => {}
            }
        }
        false
    }

    pub fn empty(&self) -> bool {
        self.messages.is_empty()
    }

    pub fn message_type_count(&self, kind: MessageType) -> usize {
        self.messages
            .iter()
            .enumerate()
            .filter(|(i, msg)| lock_msg(msg).kind == kind && !self.hidden_work_source(*i))
            .count()
    }

    pub fn start_inline_edit(
        &mut self,
        msg_index: usize,
        session_position: usize,
        content: &str,
    ) -> Cmd {
        if msg_index >= self.messages.len() {
            return Cmd::none();
        }
        if lock_msg(&self.messages[msg_index]).kind != MessageType::User {
            return Cmd::none();
        }
        self.inline_edit_prev_selection = self.selected_message_index;
        self.focused = true;
        self.selected_message_index = -1;
        self.inline_edit_msg_index = msg_index as isize;
        self.inline_edit_session_pos = session_position as isize;

        let mut ta = input::Area::new_area();
        ta.set_value(content);
        let s = styles::current();
        let inner_width = self
            .content_width()
            .saturating_sub(s.user_message_style.get_horizontal_frame_size());
        if inner_width > 0 {
            ta.set_width(inner_width);
        }
        ta.set_height(self.height.max(1));
        ta.prompt = String::new();
        ta.show_line_numbers = false;
        ta.char_limit = -1;
        ta.set_styles(inline_edit_textarea_styles());
        ta.insert_newline_enabled = true;
        ta.focus();
        let flag = Arc::clone(&self.inline_edit_blink_flag);
        ta.on_cursor_change(move || {
            flag.store(true, Ordering::SeqCst);
        });
        self.inline_edit_textarea = Some(ta);
        self.invalidate_item(msg_index);
        self.render_dirty = true;
        cmd_handler(InvalidateStatusBarMsg)
    }

    pub fn cancel_inline_edit(&mut self) -> Cmd {
        if self.inline_edit_msg_index < 0 {
            return Cmd::none();
        }
        let msg_index = self.inline_edit_msg_index as usize;
        let prev_selection = self.inline_edit_prev_selection;

        self.inline_edit_msg_index = -1;
        self.inline_edit_session_pos = -1;
        self.inline_edit_textarea = None;
        self.inline_edit_prev_selection = -1;

        if prev_selection >= 0 {
            self.selected_message_index = prev_selection;
            self.focused = true;
        } else {
            self.focused = false;
            self.selected_message_index = -1;
        }

        self.invalidate_item(msg_index);
        self.invalidate_all_items();
        self.render_dirty = true;

        tea::batch(vec![
            cmd_handler(InlineEditCancelledMsg {
                was_in_selection_mode: prev_selection >= 0,
            }),
            cmd_handler(InvalidateStatusBarMsg),
        ])
    }

    pub fn is_inline_editing(&self) -> bool {
        self.inline_edit_msg_index >= 0
    }

    /// Go `CursorInput`: the inline-edit textarea while editing.
    pub fn cursor_input(&mut self) -> Option<&mut dyn input::Cursor> {
        if !self.is_inline_editing() {
            return None;
        }
        self.inline_edit_textarea
            .as_mut()
            .map(|ta| ta as &mut dyn input::Cursor)
    }

    fn commit_inline_edit(&mut self) -> Cmd {
        if self.inline_edit_msg_index < 0 {
            return Cmd::none();
        }
        let content = self
            .inline_edit_textarea
            .as_ref()
            .map(|ta| ta.value().trim().to_string())
            .unwrap_or_default();
        let session_pos = self.inline_edit_session_pos.max(0) as usize;

        self.inline_edit_msg_index = -1;
        self.inline_edit_session_pos = -1;
        self.inline_edit_textarea = None;
        self.invalidate_all_items();

        let invalidate_cmd = cmd_handler(InvalidateStatusBarMsg);
        if content.is_empty() {
            return tea::batch(vec![
                cmd_handler(InlineEditCancelledMsg {
                    was_in_selection_mode: false,
                }),
                invalidate_cmd,
            ]);
        }
        tea::batch(vec![
            cmd_handler(InlineEditCommittedMsg {
                session_position: session_pos,
                content,
            }),
            invalidate_cmd,
        ])
    }

    pub fn stop_animations(&mut self) {
        self.clear_scrollbar_pointer();
        self.slack_animation_sub.stop();
        self.work.activity.stop();
        for block in self.work.identities.values() {
            lock_block(block).stop_animation();
        }
        for v in &self.views {
            super::common::view_stop_animation(v);
        }
    }
}

impl Sizeable for Model {
    fn set_size(&mut self, width: usize, height: usize) -> Cmd {
        if self.width == width && self.height == height {
            return Cmd::none();
        }
        let anchor = if self.work.enabled {
            self.capture_compact_work_anchor()
        } else {
            Default::default()
        };
        let width_changed = self.width != width;
        self.width = width;
        self.height = height;
        self.scrollview.set_size(width, height);
        let content_width = self.content_width();
        for i in 0..self.views.len() {
            let w = if self.compact_work_anchor(i).is_some_and(|(_, g)| g) {
                workblock::source_content_width(content_width)
            } else {
                content_width
            };
            let _ = view_set_size(&self.views[i], w, 0);
        }
        if width_changed {
            self.rendered_items.clear();
        }
        self.invalidate_lines();
        if anchor.source.is_some() {
            self.update_scroll_state();
            self.restore_compact_work_anchor(&anchor);
        }
        self.visual_generation += 1;
        Cmd::none()
    }
}

impl Positionable for Model {
    fn set_position(&mut self, x: i32, y: i32) -> Cmd {
        if self.x_pos == x && self.y_pos == y {
            return Cmd::none();
        }
        self.x_pos = x;
        self.y_pos = y;
        self.scrollview.set_position(x, y);
        self.visual_generation += 1;
        Cmd::none()
    }
}

impl Focusable for Model {
    fn focus(&mut self) -> Cmd {
        self.focused = true;
        if self.work.enabled {
            self.update_scroll_state();
        }
        self.selected_message_index = self.find_last_assistant_message();
        if self.selected_message_index < 0 {
            self.selected_message_index = self.find_last_selectable_message();
        }
        if self.selected_message_index >= 0 {
            self.invalidate_item(self.selected_message_index as usize);
        }
        self.render_dirty = true;
        Cmd::none()
    }

    fn blur(&mut self) -> Cmd {
        let old_index = self.selected_message_index;
        self.focused = false;
        self.selected_message_index = -1;
        if old_index >= 0 {
            self.invalidate_item(old_index as usize);
        }
        self.render_dirty = true;
        Cmd::none()
    }
}

impl Help for Model {
    fn bindings(&self) -> Vec<Binding> {
        if self.inline_edit_msg_index >= 0 {
            return self.inline_edit_bindings();
        }
        let mut bindings = vec![
            key::Binding::new()
                .with_keys(&["up"])
                .with_help("↑", "select prev"),
            key::Binding::new()
                .with_keys(&["down"])
                .with_help("↓", "select next"),
            key::Binding::new()
                .with_keys(&["c"])
                .with_help("c", "copy message"),
        ];
        if self.work.enabled {
            bindings.push(message_keys().toggle_work);
        }
        if self.selected_message_index >= 0
            && (self.selected_message_index as usize) < self.messages.len()
        {
            let guard = lock_msg(&self.messages[self.selected_message_index as usize]);
            if guard.kind == MessageType::User && guard.session_position.is_some() {
                bindings.push(
                    key::Binding::new()
                        .with_keys(&["e"])
                        .with_help("e", "edit message"),
                );
            }
        }
        bindings
    }

    fn help(&self) -> Box<dyn HelpKeyMap> {
        new_simple_help(self.bindings())
    }
}

impl LayoutModel for Model {
    fn init(&mut self) -> Cmd {
        let cmds: Vec<Cmd> = self.views.iter().map(view_init).collect();
        tea::batch(cmds)
    }

    fn update(&mut self, msg: Msg) -> Cmd {
        let animated_before_tick = if msg.is::<TickMsg>() {
            self.has_animated_content()
        } else {
            false
        };

        if let Some(target_id) = crate::components::message::image_load_target(&msg) {
            return self.update_image_target(target_id, msg);
        }

        if msg.is::<SessionRecoveredEvent>() || msg.is::<StreamCancelledMsg>() {
            let finalize_cmd = self.finalize_stream();
            self.remove_spinner();
            self.remove_pending_tool_call_messages();
            self.stop_reasoning_block_animations();
            return finalize_cmd;
        }
        if let Some(ws) = msg.downcast_ref::<WindowSizeMsg>() {
            return self.set_size(ws.width, ws.height);
        }
        if let Some(mc) = msg.downcast_ref::<MouseClickMsg>() {
            return self.handle_mouse_click(*mc);
        }
        if let Some(mm) = msg.downcast_ref::<MouseMotionMsg>() {
            return self.handle_mouse_motion(*mm);
        }
        if let Some(mr) = msg.downcast_ref::<MouseReleaseMsg>() {
            return self.handle_mouse_release(*mr);
        }
        if let Some(wm) = msg.downcast_ref::<WheelCoalescedMsg>() {
            if self.work.enabled
                && wm.delta != 0
                && wm.x >= self.x_pos
                && wm.x < self.x_pos + self.content_width() as i32
                && wm.y >= self.y_pos
                && wm.y < self.y_pos + self.height as i32
            {
                let (line, col) = self.mouse_to_line_col(wm.x, wm.y);
                if let Some(row) = self.compact_work_row_at(line) {
                    let wheel_delta =
                        wm.delta as isize * WHEEL_SCROLL_AMOUNT * DEFAULT_SCROLL_AMOUNT;
                    if lock_block(&row.block).wheel_at(row.local, col, wheel_delta) {
                        if row.source >= 0 {
                            self.invalidate_item(row.source as usize);
                        }
                        return lock_block(&row.block).take_animation_cmd();
                    }
                }
            }
            let before = self.scroll_offset;
            let cmd = self.scroll_by_wheel(wm.delta as isize);
            return self.reveal_after_scroll(before, cmd);
        }
        if msg.is::<AutoScrollTickMsg>() {
            if self.selection.mouse_button_down && self.selection.active {
                return self.auto_scroll();
            }
            return Cmd::none();
        }
        if let Some(dc) = msg.downcast_ref::<DebouncedCopyMsg>() {
            return self.handle_debounced_copy(*dc);
        }
        if let Some(cf) = msg.downcast_ref::<CopiedFlashExpiredMsg>() {
            self.handle_copied_flash_expired(*cf);
            return Cmd::none();
        }
        if msg.is::<ScrollToBottomMsg>() {
            if !self.user_has_scrolled {
                return self.scroll_to_bottom_now();
            }
            return Cmd::none();
        }
        if msg.is::<ToggleDiffViewMsg>() {
            self.invalidate_all_items();
            return Cmd::none();
        }
        if msg.is::<ToggleHideToolResultsMsg>() {
            self.session_state.toggle_hide_tool_results();
            self.invalidate_all_items();
            return Cmd::none();
        }
        if msg.is::<ImageRenderingChangedMsg>() {
            self.invalidate_all_items();
        }
        if msg.is::<ThemeChangedMsg>() {
            self.invalidate_all_items();
            self.tool_renderers.invalidate_caches();
            if self.inline_edit_msg_index >= 0 {
                if let Some(ref mut ta) = self.inline_edit_textarea {
                    ta.set_styles(inline_edit_textarea_styles());
                }
            }
            let mut cmds = Vec::new();
            for view in &self.views {
                let cmd = view_update(view, tea::msg(ThemeChangedMsg));
                if !cmd.is_none() {
                    cmds.push(cmd);
                }
            }
            return tea::batch(cmds);
        }
        if let Some(tick) = msg.downcast_ref::<TickMsg>() {
            self.scrollview.update_scrollbar_animation(tick);
        }
        if let Some(paste) = msg.downcast_ref::<PasteMsg>() {
            if self.inline_edit_msg_index >= 0 {
                let idx = self.inline_edit_msg_index as usize;
                if let Some(ref mut ta) = self.inline_edit_textarea {
                    ta.insert_string(&paste.content);
                }
                self.invalidate_item(idx);
                self.render_dirty = true;
            }
            return Cmd::none();
        }
        if let Some(kp) = msg.downcast_ref::<KeyPressMsg>() {
            let before = self.scroll_offset;
            let cmd = self.handle_key_press(kp.clone());
            return self.reveal_after_scroll(before, cmd);
        }

        let mut cmds = Vec::new();
        let tick_opt = msg.downcast_ref::<TickMsg>().cloned();
        let mut original = Some(msg);
        if self.views.len() == 1 {
            let work_animating = tick_opt
                .as_ref()
                .is_some_and(|_| self.compact_work_source_animating(0));
            let forwarded = original.take().unwrap_or_else(|| Box::new(()) as Msg);
            let cmd = view_update(&self.views[0], forwarded);
            if !cmd.is_none() || (work_animating && tick_opt.as_ref().is_some_and(|t| t.is_dirty()))
            {
                self.invalidate_compact_work_source(0);
                self.render_dirty = true;
            }
            if !cmd.is_none() {
                cmds.push(cmd);
            }
        } else if !self.views.is_empty() {
            let dummy = original.take().unwrap_or_else(|| Box::new(()) as Msg);
            let child_cmds = super::common::forward_msg_to_views(&self.views, &dummy, None);
            for (i, cmd) in child_cmds.into_iter().enumerate() {
                let work_animating = tick_opt
                    .as_ref()
                    .is_some_and(|_| self.compact_work_source_animating(i));
                if !cmd.is_none()
                    || (work_animating && tick_opt.as_ref().is_some_and(|t| t.is_dirty()))
                {
                    self.invalidate_compact_work_source(i);
                    self.render_dirty = true;
                }
                if !cmd.is_none() {
                    cmds.push(cmd);
                }
            }
        }

        if let Some(ref tick) = tick_opt {
            if self.work.enabled {
                cmds.push(self.update_compact_work(tick));
            }
            cmds.push(self.handle_animation_tick(tick));
            if tick.is_dirty() && (animated_before_tick || self.has_animated_content()) {
                self.render_dirty = true;
            }
        }

        tea::batch(cmds)
    }

    fn view(&mut self) -> String {
        if self.messages.is_empty() {
            return String::new();
        }
        self.update_scroll_state();
        if self.bottom_slack == 0 {
            self.slack_animation_sub.stop();
        }
        if self.total_height == 0 {
            return String::new();
        }
        let total_lines = self.total_height + self.bottom_slack;
        if total_lines == 0 {
            return String::new();
        }
        let start_line = self.scroll_offset;
        let sticky_rows = self.sticky_work_at_offset(start_line);
        let inset = sticky_rows.as_ref().map_or(0, |r| r.inset);
        let end_line = (start_line + self.height.saturating_sub(inset)).min(total_lines);
        if start_line >= end_line {
            return String::new();
        }
        let mut visible_lines = vec![String::new(); end_line - start_line + inset];
        let mut body = Vec::with_capacity(end_line - start_line);
        for i in start_line..end_line {
            body.push(self.rendered_line(i as isize));
        }
        if self.selection.active {
            body = self.apply_selection_highlight(&body, start_line);
        }
        body = self.apply_url_underline(body, start_line);
        body = self.apply_copied_flash(body, start_line);
        visible_lines[inset..].clone_from_slice(&body);

        self.sync_transcript_scrollbar();
        let pinned_top = self.sticky_user_message_row(start_line);
        self.scrollview.set_pinned_top(pinned_top);
        if inset > 0 {
            if let Some(ref rows) = sticky_rows {
                if let Some(ref block) = rows.block {
                    visible_lines[0] = lock_block(block).header_view();
                }
                let end = if rows.spacer { inset - 1 } else { inset };
                for (row, slot) in visible_lines.iter_mut().enumerate().take(end).skip(1) {
                    *slot = self.rendered_line((self.line_offsets[rows.anchor] + row) as isize);
                }
            }
        }
        if self.active_segments.is_some()
            && !self.selection.active
            && self.hovered_url.is_none()
            && self.copied_flash.is_none()
        {
            let cw = self.content_width();
            for line in &mut visible_lines {
                let w = ansi::string_width(line);
                if w > cw {
                    *line = ansi::truncate(line, cw, "");
                } else if w < cw {
                    line.push_str(&" ".repeat(cw - w));
                }
            }
            return self.scrollview.view_with_padded_lines(&visible_lines);
        }
        self.scrollview.view_with_restyled_lines(&visible_lines)
    }

    fn stop_animation(&mut self) {
        self.stop_animations();
    }
}

fn split_rendered(rendered: &str) -> Vec<String> {
    if rendered.is_empty() {
        Vec::new()
    } else {
        rendered
            .strip_suffix('\n')
            .unwrap_or(rendered)
            .split('\n')
            .map(String::from)
            .collect()
    }
}

fn rendered_item_lines(item: RenderedItem) -> Vec<String> {
    match item.segments {
        None => item.lines,
        Some(seg) => {
            let mut out = Vec::with_capacity(seg.header.len() + seg.stable.len() + seg.tail.len());
            out.extend(seg.header);
            out.extend(seg.stable);
            out.extend(seg.tail);
            out
        }
    }
}

fn inline_edit_textarea_styles() -> InputStyles {
    let s = styles::current();
    InputStyles {
        focused: styles::InputStyleState {
            base: s.base_style.clone().background(s.background_alt),
            placeholder: s
                .base_style
                .clone()
                .background(s.background_alt)
                .foreground(s.placeholder_color),
        },
        blurred: styles::InputStyleState {
            base: s.base_style.clone().background(s.background_alt),
            placeholder: s
                .base_style
                .clone()
                .background(s.background_alt)
                .foreground(s.placeholder_color),
        },
        cursor_color: s.accent,
    }
}

pub(crate) fn trim_end_of_buffer_lines(view: &str) -> String {
    let mut cur = view;
    while let Some((before, last)) = cur.rsplit_once('\n') {
        if !ansi::strip(last).trim().is_empty() {
            return cur.to_string();
        }
        cur = before;
    }
    cur.to_string()
}

pub(crate) fn code_block_copy_at(
    blocks: &[markdown::CodeBlock],
    local_line: usize,
    col: usize,
    rendered_line: &str,
) -> Option<String> {
    for block in blocks {
        if block.line != local_line {
            continue;
        }
        let plain = ansi::strip(rendered_line);
        let (before, _) = plain.split_once(markdown::CODE_BLOCK_COPY_ICON)?;
        let start = ansi::string_width(before);
        if col >= start && col < start + ansi::string_width(markdown::CODE_BLOCK_COPY_ICON) {
            return Some(block.content.clone());
        }
        break;
    }
    None
}

fn handoff_message(d: Option<&RoutingDecision>) -> Option<Message> {
    let d = d?;
    if d.from_agent.is_empty() || d.to_agent.is_empty() || d.from_agent == d.to_agent {
        return None;
    }
    let args = serde_json::json!({ "agent": d.to_agent }).to_string();
    let call = ToolCall {
        id: format!("route:{}", d.id),
        function: ruagent_core::tools::FunctionCall {
            name: handoff::TOOL_NAME_HANDOFF.to_string(),
            arguments: args,
        },
        ..Default::default()
    };
    Some(types::tool_call_message(
        &d.from_agent,
        call,
        Tool {
            name: handoff::TOOL_NAME_HANDOFF.to_string(),
            ..Default::default()
        },
        ToolStatus::Completed,
    ))
}

impl input::CursorOwner for Model {
    fn cursor_input(&mut self) -> Option<&mut dyn input::Cursor> {
        Model::cursor_input(self)
    }
}
