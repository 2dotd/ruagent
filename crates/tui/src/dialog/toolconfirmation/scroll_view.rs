//! Scrollable transcript adapter behind the tool confirmation dialog.
//!
//! Port of the scrollable-message slice of
//! `docker-agent/pkg/tui/components/messages/messages.go` that the dialog
//! uses: rendering the tool call into a scroll view, forwarding scroll keys
//! and wheel events, delegating scrollbar drags, and owning the scrollbar
//! animation lifecycle.

use std::sync::Arc;

use ruagent_core::tools::{Tool, ToolCall};
use ruagent_runtime::runtime::event::AgentDetails;

use crate::animation::Runtime;
use crate::components::scrollview;
use crate::components::transcript::{Transcript, TranscriptOption};
use crate::messages::WheelCoalescedMsg;
use crate::service::{PauseState, SessionStateReader};
use crate::tea::{
    Cmd, KeyPressMsg, MouseButton, MouseClickMsg, MouseMotionMsg, MouseReleaseMsg, Msg,
};
use crate::types::{Message, ToolStatus};

use super::tool_confirmation::ConfirmationSessionState;

/// The subset of `messages.Model` the confirmation dialog drives. Go's
/// interface lets the test substitute a recording model; Rust returns the
/// replacement model explicitly because `tea.Msg` is consumed by value.
pub(crate) trait ScrollableMessages: Send {
    fn init(&mut self) -> Cmd {
        Cmd::none()
    }

    fn update(&mut self, _msg: Msg) -> (Option<Box<dyn ScrollableMessages>>, Cmd) {
        (None, Cmd::none())
    }

    fn view(&mut self) -> String {
        String::new()
    }

    fn set_size(&mut self, _width: usize, _height: usize) -> Cmd {
        Cmd::none()
    }

    fn set_position(&mut self, _x: i32, _y: i32) -> Cmd {
        Cmd::none()
    }

    fn stop_animations(&mut self) {}

    fn scrollbar_view(&mut self) -> Option<&mut scrollview::Model> {
        None
    }

    fn is_scrollbar_dragging(&self) -> bool {
        false
    }

    fn is_mouse_on_scrollbar(&self, _x: i32, _y: i32) -> bool {
        false
    }

    #[cfg(test)]
    fn as_any(&self) -> &dyn std::any::Any;
}

/// Bridges [`ConfirmationSessionState`] to [`SessionStateReader`] (Rust has
/// no trait-object upcasting).
struct ReaderAdapter {
    inner: Arc<dyn ConfirmationSessionState>,
}

impl SessionStateReader for ReaderAdapter {
    fn split_diff_view(&self) -> bool {
        self.inner.split_diff_view()
    }

    fn expand_thinking(&self) -> bool {
        self.inner.expand_thinking()
    }

    fn yolo_mode(&self) -> bool {
        self.inner.yolo_mode()
    }

    fn hide_tool_results(&self) -> bool {
        self.inner.hide_tool_results()
    }

    fn current_agent_name(&self) -> String {
        self.inner.current_agent_name()
    }

    fn previous_message(&self) -> Option<Message> {
        self.inner.previous_message()
    }

    fn session_title(&self) -> String {
        self.inner.session_title()
    }

    fn available_agents(&self) -> Vec<AgentDetails> {
        self.inner.available_agents()
    }

    fn current_agent(&self) -> AgentDetails {
        self.inner.current_agent()
    }

    fn pause_state(&self) -> PauseState {
        self.inner.pause_state()
    }
}

/// `messages.NewScrollableView` specialized to the confirmation dialog's
/// single tool-call message. Deviation: Go's full `messages.Model` handles
/// deferred tails, sticky work, selection and group layout; the dialog only
/// renders a transcript, so this adapter wraps [`Transcript`] directly.
pub(crate) struct TranscriptScrollView {
    transcript: Transcript,
    scrollview: scrollview::Model,
    user_has_scrolled: bool,
    width: usize,
    height: usize,
    pending_init: Option<Cmd>,
}

impl TranscriptScrollView {
    pub(crate) fn new(
        ar: Arc<Runtime>,
        width: usize,
        height: usize,
        session_state: Arc<dyn ConfirmationSessionState>,
        opts: Vec<TranscriptOption>,
    ) -> Self {
        let mut scrollview = scrollview::Model::new().with_reserve_scrollbar_space(true);
        scrollview.set_size(width, height);
        scrollview.set_animation_runtime(Some(Arc::clone(&ar)));
        Self {
            transcript: Transcript::new(
                ar,
                Arc::new(ReaderAdapter {
                    inner: session_state,
                }),
                opts,
            ),
            scrollview,
            user_has_scrolled: false,
            width,
            height,
            pending_init: None,
        }
    }

    pub(crate) fn add_or_update_tool_call(
        &mut self,
        agent_name: &str,
        tool_call: ToolCall,
        tool_definition: Tool,
        status: ToolStatus,
    ) {
        // Go's messages.Init re-runs each child view's Init; Transcript has
        // no init hook, so keep the command returned when the view was built.
        let cmd =
            self.transcript
                .add_or_update_tool_call(agent_name, tool_call, tool_definition, status);
        if !cmd.is_none() {
            self.pending_init = Some(cmd);
        }
    }

    fn sync_content(&mut self) {
        let width = self.scrollview.content_width().max(1);
        let rendered = self.transcript.render(width);
        let lines = if rendered.is_empty() {
            Vec::new()
        } else {
            rendered.split('\n').map(str::to_string).collect()
        };
        let total = lines.len();
        self.scrollview.set_content(lines, total);
        if self.user_has_scrolled {
            let offset = self.scrollview.scroll_offset();
            self.scrollview.set_scroll_offset(offset);
        } else {
            self.scrollview.scroll_to_bottom();
        }
    }

    fn is_at_bottom(&self) -> bool {
        if self.transcript.messages().is_empty() {
            return true;
        }
        let max_offset = self.scrollview.total_height.saturating_sub(self.height);
        self.scrollview.scroll_offset() >= max_offset
    }

    fn handle_key(&mut self, key: &KeyPressMsg) -> Cmd {
        let keystroke = key.keystroke();
        if !matches!(
            keystroke.as_str(),
            "up" | "k" | "down" | "j" | "pgup" | "pgdown" | "home" | "g" | "end" | "G"
        ) {
            return Cmd::none();
        }
        self.sync_content();
        let before = self.scrollview.scroll_offset();
        match keystroke.as_str() {
            "up" | "k" => {
                if self.scrollview.scroll_offset() > 0 {
                    self.user_has_scrolled = true;
                    let offset = self.scrollview.scroll_offset().saturating_sub(1);
                    self.scrollview.set_scroll_offset(offset);
                }
            }
            "down" | "j" => {
                let offset = self.scrollview.scroll_offset().saturating_add(1);
                self.scrollview.set_scroll_offset(offset);
                if self.is_at_bottom() {
                    self.user_has_scrolled = false;
                }
            }
            "pgup" => {
                self.user_has_scrolled = true;
                let offset = self.scrollview.scroll_offset().saturating_sub(self.height);
                self.scrollview.set_scroll_offset(offset);
            }
            "pgdown" => {
                let offset = self.scrollview.scroll_offset().saturating_add(self.height);
                self.scrollview.set_scroll_offset(offset);
                if self.is_at_bottom() {
                    self.user_has_scrolled = false;
                }
            }
            "home" | "g" => {
                self.user_has_scrolled = true;
                self.scrollview.scroll_to_top();
            }
            "end" | "G" => {
                self.user_has_scrolled = false;
                self.scrollview.scroll_to_bottom();
            }
            _ => unreachable!(),
        }
        self.sync_content();
        if self.scrollview.scroll_offset() != before {
            self.scrollview.reveal_scrollbar()
        } else {
            Cmd::none()
        }
    }

    fn handle_wheel(&mut self, wheel: &WheelCoalescedMsg) -> Cmd {
        if wheel.delta == 0 {
            return Cmd::none();
        }
        self.sync_content();
        let before = self.scrollview.scroll_offset();
        let max_offset = self.scrollview.total_height.saturating_sub(self.height) as i64;
        let target = (before as i64 + wheel.delta as i64 * 2).clamp(0, max_offset) as usize;
        self.scrollview.set_scroll_offset(target);
        if self.scrollview.scroll_offset() == before {
            return Cmd::none();
        }
        if wheel.delta < 0 {
            self.user_has_scrolled = true;
        } else if self.is_at_bottom() {
            self.user_has_scrolled = false;
        }
        self.sync_content();
        self.scrollview.reveal_scrollbar()
    }

    fn handle_mouse(&mut self, msg: &Msg) -> (Option<Box<dyn ScrollableMessages>>, Cmd) {
        if let Some(click) = msg.downcast_ref::<MouseClickMsg>() {
            if click.0.button != MouseButton::Left {
                return (None, Cmd::none());
            }
            if self.scrollview.on_scrollbar(click.0.x, click.0.y) {
                return self.handle_scrollview_update(msg);
            }
            return (None, Cmd::none());
        }
        if (msg.is::<MouseMotionMsg>() || msg.is::<MouseReleaseMsg>())
            && self.scrollview.is_dragging()
        {
            return self.handle_scrollview_update(msg);
        }
        (None, Cmd::none())
    }

    fn handle_scrollview_update(
        &mut self,
        msg: &Msg,
    ) -> (Option<Box<dyn ScrollableMessages>>, Cmd) {
        self.sync_content();
        let (_, cmd) = self.scrollview.update_mouse(msg);
        self.user_has_scrolled = !self.is_at_bottom();
        (None, cmd)
    }
}

impl ScrollableMessages for TranscriptScrollView {
    fn init(&mut self) -> Cmd {
        self.pending_init.take().unwrap_or_else(Cmd::none)
    }

    fn update(&mut self, msg: Msg) -> (Option<Box<dyn ScrollableMessages>>, Cmd) {
        if let Some(key) = msg.downcast_ref::<KeyPressMsg>() {
            return (None, self.handle_key(key));
        }
        if let Some(wheel) = msg.downcast_ref::<WheelCoalescedMsg>() {
            return (None, self.handle_wheel(wheel));
        }
        if msg.is::<MouseClickMsg>() || msg.is::<MouseMotionMsg>() || msg.is::<MouseReleaseMsg>() {
            return self.handle_mouse(&msg);
        }
        (None, Cmd::none())
    }

    fn view(&mut self) -> String {
        if self.transcript.messages().is_empty() {
            return String::new();
        }
        self.sync_content();
        if self.scrollview.total_height == 0 {
            return String::new();
        }
        self.scrollview.view()
    }

    fn set_size(&mut self, width: usize, height: usize) -> Cmd {
        if self.width == width && self.height == height {
            return Cmd::none();
        }
        self.width = width;
        self.height = height;
        self.scrollview.set_size(width, height);
        Cmd::none()
    }

    fn set_position(&mut self, x: i32, y: i32) -> Cmd {
        self.scrollview.set_position(x, y);
        Cmd::none()
    }

    fn stop_animations(&mut self) {
        self.transcript.stop_animations();
        self.scrollview.clear_scrollbar_pointer();
    }

    fn scrollbar_view(&mut self) -> Option<&mut scrollview::Model> {
        Some(&mut self.scrollview)
    }

    fn is_scrollbar_dragging(&self) -> bool {
        self.scrollview.is_dragging()
    }

    fn is_mouse_on_scrollbar(&self, x: i32, y: i32) -> bool {
        self.scrollview.on_scrollbar(x, y)
    }

    #[cfg(test)]
    fn as_any(&self) -> &dyn std::any::Any {
        self
    }
}
