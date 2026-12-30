//! Port of `docker-agent/pkg/tui/dialog/dialog.go` and
//! `docker-agent/pkg/tui/dialog/scrollbar.go`.

use std::sync::Arc;

use ruagent_runtime::runtime::Event;

use crate::animation::{self, TickMsg};
use crate::core::layout::{Model, Sizeable};
use crate::dialog::common::dialog::{CloseAllDialogsMsg, CloseDialogMsg, Dialog, OpenDialogMsg};
use crate::dialog::side_query::{SideQueryTickMsg, SideQueryUpdateMsg};
use crate::lipgloss;
use crate::messages::{self, ThemeChangedMsg, WheelCoalescedMsg};
use crate::tea::{
    self, Cmd, KeyPressMsg, MouseButton, MouseClickMsg, MouseMotionMsg, MouseReleaseMsg,
    MouseWheelMsg, Msg, WindowSizeMsg,
};

const TITLE_ZONE_HEIGHT: i32 = 4;

/// Closes a plan detail dialog only when it is showing `plan_ref`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClosePlanDetailMsg {
    pub plan_ref: String,
}

/// Closes a login dialog only when it matches `owner` (raw pointer address).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CloseLoginDialogMsg {
    pub owner: usize,
}

/// Closes a logout dialog only when it matches `owner` (raw pointer address).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CloseLogoutDialogMsg {
    pub owner: usize,
}

/// Wrapper for messages that should be broadcast to every dialog in the stack.
pub struct BroadcastMsg(pub Box<dyn Fn() -> Msg + Send + Sync>);

/// Manages the dialog stack and rendering (`dialog.Manager`).
pub trait Manager: Model {
    fn get_layers(&mut self) -> Vec<lipgloss::Layer>;
    fn open(&self) -> bool;
    fn top_is_exit_confirmation(&self) -> bool;
    fn top_is_background(&self) -> bool;
    fn contains_top(&mut self, x: i32, y: i32) -> bool;
    fn top_background_event(&self) -> Option<&Msg>;
    fn top_dialog(&mut self) -> Option<&mut (dyn Dialog + 'static)>;
    fn has_dialog(&self, pred: &dyn Fn(&dyn Dialog) -> bool) -> bool;
    /// Like `has_dialog`, with mutable access for `as_any_mut` type checks.
    fn has_dialog_mut(&mut self, pred: &mut dyn FnMut(&mut dyn Dialog) -> bool) -> bool;
    fn take_background_dialogs(&mut self, pred: &dyn Fn(&Msg) -> bool) -> Vec<OpenDialogMsg>;
    fn clear_scrollbar_pointer(&mut self);
    fn as_any_mut(&mut self) -> &mut dyn std::any::Any;
}

pub(crate) struct DialogEntry {
    pub(crate) dialog: Box<dyn Dialog>,
    pub(crate) offset_x: i32,
    pub(crate) offset_y: i32,
    pub(crate) originating_event: Option<Msg>,
}

#[derive(Debug, Clone, Copy, Default)]
pub(crate) struct DragState {
    pub(crate) active: bool,
    pub(crate) start_x: i32,
    pub(crate) start_y: i32,
    pub(crate) orig_dx: i32,
    pub(crate) orig_dy: i32,
}

pub(crate) struct DialogManager {
    clock: Option<Arc<animation::Runtime>>,
    width: usize,
    height: usize,
    pub(crate) stack: Vec<DialogEntry>,
    pub(crate) drag: DragState,
}

/// Creates a new dialog component manager (`dialog.New`).
pub fn new() -> Box<dyn Manager> {
    Box::new(DialogManager::new_inner(None))
}

/// Creates a manager with the program-owned scrollbar clock
/// (`dialog.NewWithAnimation`).
pub fn new_with_animation(clock: Arc<animation::Runtime>) -> Box<dyn Manager> {
    Box::new(DialogManager::new_inner(Some(clock)))
}

/// Reports whether `d` is currently showing a borderless plain-text copy
/// surface requiring terminal mouse reporting to be disabled.
pub fn uses_native_text_selection(d: Option<&dyn Dialog>) -> bool {
    d.is_some_and(Dialog::uses_native_text_selection)
}

fn dialog_offset(entry: &DialogEntry) -> (i32, i32) {
    if entry.dialog.fixed_position() {
        (0, 0)
    } else {
        (entry.offset_x, entry.offset_y)
    }
}

fn clear_dialog_scrollbar(d: &mut dyn Dialog) {
    if let Some(sv) = d.active_scrollview() {
        sv.clear_scrollbar_pointer();
    } else {
        d.clear_scrollbar_pointer();
    }
}

fn discard_dialog(d: &mut dyn Dialog) {
    d.close();
    d.stop_animation();
}

impl DialogManager {
    pub(crate) fn new_inner(clock: Option<Arc<animation::Runtime>>) -> Self {
        Self {
            clock,
            width: 0,
            height: 0,
            stack: Vec::new(),
            drag: DragState::default(),
        }
    }

    fn broadcast_to_all(&mut self, make_msg: impl Fn() -> Msg) -> Cmd {
        let mut cmds = Vec::with_capacity(self.stack.len());
        for entry in &mut self.stack {
            cmds.push(entry.dialog.update(make_msg()));
        }
        if let Some(top) = self.stack.last() {
            if top.dialog.fixed_position() {
                self.drag.active = false;
            }
        }
        tea::batch(cmds)
    }

    fn update_top_animation(&mut self, tick: &TickMsg) -> Cmd {
        let Some(top) = self.stack.last_mut() else {
            return Cmd::none();
        };
        if let Some(sv) = top.dialog.active_scrollview() {
            sv.update_scrollbar_animation(tick);
            return Cmd::none();
        }
        if top.dialog.receives_animation_ticks() {
            return self.forward_to_top(Box::new(tick.clone()));
        }
        Cmd::none()
    }

    fn bind_top_scrollbar(&mut self) {
        let clock = self.clock.clone();
        if let Some(top) = self.stack.last_mut() {
            if let Some(sv) = top.dialog.active_scrollview() {
                sv.set_animation_runtime(clock);
            }
        }
    }

    fn forward_to_top(&mut self, msg: Msg) -> Cmd {
        let Some(top) = self.stack.last_mut() else {
            return Cmd::none();
        };

        let is_key = msg.is::<KeyPressMsg>();
        let pointer_xy = mouse_pointer_coords(&msg);

        let mut prev_ptr = 0usize;
        let mut before = 0usize;
        let mut pointer_cmd = Cmd::none();
        if let Some(sv) = top.dialog.active_scrollview() {
            prev_ptr = sv as *const _ as usize;
            before = sv.scroll_offset();
            if let Some((x, y)) = pointer_xy {
                pointer_cmd = sv.set_scrollbar_pointer(x, y);
            }
        }

        let mut cmd = top.dialog.update(msg);
        if top.dialog.fixed_position() {
            self.drag.active = false;
        }

        let clock = self.clock.clone();
        let current_ptr = top
            .dialog
            .active_scrollview()
            .map_or(0, |sv| sv as *const _ as usize);
        if current_ptr != prev_ptr {
            if let Some(sv) = top.dialog.active_scrollview() {
                sv.set_animation_runtime(clock);
            }
        } else if is_key && prev_ptr != 0 {
            if let Some(sv) = top.dialog.active_scrollview() {
                if sv.scroll_offset() != before {
                    cmd = tea::batch(vec![cmd, sv.reveal_scrollbar()]);
                }
            }
        }

        tea::batch(vec![pointer_cmd, cmd])
    }

    fn handle_drag_start(&mut self, x: i32, y: i32) -> bool {
        let Some(top) = self.stack.last_mut() else {
            return false;
        };
        if top.dialog.fixed_position() {
            return false;
        }

        let (mut row, mut col) = top.dialog.position();
        let (ox, oy) = dialog_offset(top);
        row += oy;
        col += ox;
        let w = lipgloss::width(&top.dialog.view()) as i32;

        if x < col || x >= col + w {
            return false;
        }
        let zone_height = top.dialog.title_zone_height().unwrap_or(TITLE_ZONE_HEIGHT);
        if y < row || y >= row + zone_height {
            return false;
        }

        self.drag = DragState {
            active: true,
            start_x: x,
            start_y: y,
            orig_dx: top.offset_x,
            orig_dy: top.offset_y,
        };
        true
    }

    fn handle_drag_motion(&mut self, x: i32, y: i32) {
        let Some(top) = self.stack.last_mut() else {
            return;
        };
        if top.dialog.fixed_position() {
            self.drag.active = false;
            return;
        }
        top.offset_x = self.drag.orig_dx + (x - self.drag.start_x);
        top.offset_y = self.drag.orig_dy + (y - self.drag.start_y);
    }

    fn adjust_mouse_msg(&self, msg: Msg) -> Msg {
        let Some(top) = self.stack.last() else {
            return msg;
        };
        let (ox, oy) = dialog_offset(top);
        messages::local_mouse(msg, ox, oy)
    }

    pub(crate) fn handle_open(&mut self, mut msg: OpenDialogMsg) -> Cmd {
        if (msg.model.is_login_dialog() && self.has_dialog(&|d| d.is_logout_dialog()))
            || (msg.model.is_logout_dialog() && self.has_dialog(&|d| d.is_login_dialog()))
        {
            discard_dialog(msg.model.as_mut());
            return Cmd::none();
        }
        self.clear_scrollbar_pointer();
        let init_cmd = msg.model.init();
        let size_cmd = msg.model.update(Box::new(WindowSizeMsg {
            width: self.width,
            height: self.height,
        }));
        self.stack.push(DialogEntry {
            dialog: msg.model,
            offset_x: 0,
            offset_y: 0,
            originating_event: msg.originating_event,
        });
        self.bind_top_scrollbar();
        tea::batch(vec![init_cmd, size_cmd])
    }

    pub(crate) fn handle_close(&mut self) -> Cmd {
        self.clear_scrollbar_pointer();
        if let Some(mut entry) = self.stack.pop() {
            discard_dialog(entry.dialog.as_mut());
        }
        self.bind_top_scrollbar();
        self.drag.active = false;
        Cmd::none()
    }

    fn handle_close_plan_detail(&mut self, msg: &ClosePlanDetailMsg) -> Cmd {
        if let Some(top) = self.stack.last() {
            if top.dialog.plan_ref() == Some(msg.plan_ref.as_str()) {
                return self.handle_close();
            }
        }
        Cmd::none()
    }

    fn handle_close_owned(&mut self, owner: usize) -> Cmd {
        if owner == 0 {
            return Cmd::none();
        }
        let Some(idx) = self
            .stack
            .iter()
            .rposition(|e| std::ptr::addr_of!(*e.dialog) as *const () as usize == owner)
        else {
            return Cmd::none();
        };
        let was_top = idx + 1 == self.stack.len();
        if was_top {
            self.clear_scrollbar_pointer();
            self.drag.active = false;
        }
        let mut removed = self.stack.remove(idx);
        discard_dialog(removed.dialog.as_mut());
        if was_top {
            self.bind_top_scrollbar();
        }
        Cmd::none()
    }

    fn handle_close_all(&mut self) -> Cmd {
        self.clear_scrollbar_pointer();
        for mut entry in self.stack.drain(..) {
            discard_dialog(entry.dialog.as_mut());
        }
        self.drag.active = false;
        Cmd::none()
    }
}

fn mouse_pointer_coords(msg: &Msg) -> Option<(i32, i32)> {
    if let Some(m) = msg.downcast_ref::<MouseClickMsg>() {
        Some((m.0.x, m.0.y))
    } else if let Some(m) = msg.downcast_ref::<MouseMotionMsg>() {
        Some((m.0.x, m.0.y))
    } else if let Some(m) = msg.downcast_ref::<MouseReleaseMsg>() {
        Some((m.0.x, m.0.y))
    } else if let Some(m) = msg.downcast_ref::<MouseWheelMsg>() {
        Some((m.0.x, m.0.y))
    } else {
        msg.downcast_ref::<WheelCoalescedMsg>().map(|m| (m.x, m.y))
    }
}

impl Sizeable for DialogManager {
    fn set_size(&mut self, width: usize, height: usize) -> Cmd {
        self.width = width;
        self.height = height;
        Cmd::none()
    }
}

impl Model for DialogManager {
    fn init(&mut self) -> Cmd {
        Cmd::none()
    }

    fn update(&mut self, msg: Msg) -> Cmd {
        if let Some(tick) = msg.downcast_ref::<TickMsg>() {
            return self.update_top_animation(tick);
        }
        if let Some(ws) = msg.downcast_ref::<WindowSizeMsg>() {
            self.width = ws.width;
            self.height = ws.height;
            let ws_copy = *ws;
            return self.broadcast_to_all(|| Box::new(ws_copy));
        }
        if msg.is::<ThemeChangedMsg>() {
            return self.broadcast_to_all(|| Box::new(ThemeChangedMsg));
        }
        if msg.is::<OpenDialogMsg>() {
            let open = *msg.downcast::<OpenDialogMsg>().unwrap();
            return self.handle_open(open);
        }
        if let Some(close) = msg.downcast_ref::<CloseDialogMsg>() {
            if !close.elicitation_id.is_empty() {
                let matches = self
                    .top_background_event()
                    .and_then(|ev| ev.downcast_ref::<Event>())
                    .is_some_and(|ev| {
                        matches!(
                            ev,
                            Event::ElicitationRequest { elicitation_id, .. }
                                if elicitation_id == &close.elicitation_id
                        )
                    });
                if !matches {
                    return Cmd::none();
                }
            }
            return self.handle_close();
        }
        if let Some(close_plan) = msg.downcast_ref::<ClosePlanDetailMsg>() {
            let close_plan = close_plan.clone();
            return self.handle_close_plan_detail(&close_plan);
        }
        if let Some(close_login) = msg.downcast_ref::<CloseLoginDialogMsg>() {
            return self.handle_close_owned(close_login.owner);
        }
        if let Some(close_logout) = msg.downcast_ref::<CloseLogoutDialogMsg>() {
            return self.handle_close_owned(close_logout.owner);
        }
        if msg.is::<CloseAllDialogsMsg>() {
            return self.handle_close_all();
        }
        if let Some(click) = msg.downcast_ref::<MouseClickMsg>() {
            if click.0.button == MouseButton::Left && self.handle_drag_start(click.0.x, click.0.y) {
                return Cmd::none();
            }
            let adjusted = self.adjust_mouse_msg(msg);
            return self.forward_to_top(adjusted);
        }
        if let Some(motion) = msg.downcast_ref::<MouseMotionMsg>() {
            if self.drag.active {
                self.handle_drag_motion(motion.0.x, motion.0.y);
                return Cmd::none();
            }
            let adjusted = self.adjust_mouse_msg(msg);
            return self.forward_to_top(adjusted);
        }
        if msg.is::<MouseReleaseMsg>() {
            if self.drag.active {
                self.drag.active = false;
                return Cmd::none();
            }
            let adjusted = self.adjust_mouse_msg(msg);
            return self.forward_to_top(adjusted);
        }
        if msg.is::<MouseWheelMsg>() || msg.is::<WheelCoalescedMsg>() {
            let adjusted = self.adjust_mouse_msg(msg);
            return self.forward_to_top(adjusted);
        }
        if let Some(upd) = msg.downcast_ref::<SideQueryUpdateMsg>() {
            let upd = upd.clone();
            return self.broadcast_to_all(|| Box::new(upd.clone()));
        }
        if let Some(tick) = msg.downcast_ref::<SideQueryTickMsg>() {
            let tick = *tick;
            return self.broadcast_to_all(|| Box::new(tick));
        }
        if let Some(broadcast) = msg.downcast_ref::<BroadcastMsg>() {
            let mut cmds = Vec::with_capacity(self.stack.len());
            for entry in &mut self.stack {
                cmds.push(entry.dialog.update((broadcast.0)()));
            }
            if let Some(top) = self.stack.last() {
                if top.dialog.fixed_position() {
                    self.drag.active = false;
                }
            }
            return tea::batch(cmds);
        }

        self.forward_to_top(msg)
    }

    fn view(&mut self) -> String {
        let Some(top) = self.stack.last_mut() else {
            return String::new();
        };
        top.dialog.view()
    }
}

impl Manager for DialogManager {
    fn get_layers(&mut self) -> Vec<lipgloss::Layer> {
        if self.stack.is_empty() {
            return Vec::new();
        }
        let mut layers = Vec::with_capacity(self.stack.len());
        for entry in &mut self.stack {
            let view = entry.dialog.view();
            let (row, col) = entry.dialog.position();
            let (ox, oy) = dialog_offset(entry);
            let mut layer = lipgloss::new_layer(view).x(col + ox).y(row + oy);
            if let Some(id) = entry.dialog.layer_id() {
                layer = layer.id(id);
            }
            layers.push(layer);
        }
        layers
    }

    fn open(&self) -> bool {
        !self.stack.is_empty()
    }

    fn top_is_exit_confirmation(&self) -> bool {
        // `as_any_mut` requires &mut; check via type-id-free helper or wait:
        // we can check `top_dialog` or add a helper, or check `ExitConfirmationDialog`.
        self.stack
            .last()
            .is_some_and(|e| e.dialog.is_exit_confirmation())
    }

    fn top_is_background(&self) -> bool {
        self.stack
            .last()
            .is_some_and(|e| e.originating_event.is_some())
    }

    fn contains_top(&mut self, x: i32, y: i32) -> bool {
        let Some(top) = self.stack.last_mut() else {
            return false;
        };
        let (row, col) = top.dialog.position();
        let (ox, oy) = dialog_offset(top);
        let view = top.dialog.view();
        let w = lipgloss::width(&view) as i32;
        let h = lipgloss::height(&view) as i32;
        x >= col + ox && x < col + ox + w && y >= row + oy && y < row + oy + h
    }

    fn top_background_event(&self) -> Option<&Msg> {
        self.stack.last().and_then(|e| e.originating_event.as_ref())
    }

    fn top_dialog(&mut self) -> Option<&mut (dyn Dialog + 'static)> {
        self.stack.last_mut().map(|e| e.dialog.as_mut())
    }

    fn has_dialog(&self, pred: &dyn Fn(&dyn Dialog) -> bool) -> bool {
        self.stack.iter().any(|e| pred(e.dialog.as_ref()))
    }

    fn has_dialog_mut(&mut self, pred: &mut dyn FnMut(&mut dyn Dialog) -> bool) -> bool {
        self.stack.iter_mut().any(|e| pred(e.dialog.as_mut()))
    }

    fn take_background_dialogs(&mut self, pred: &dyn Fn(&Msg) -> bool) -> Vec<OpenDialogMsg> {
        let mut removed = Vec::new();
        let mut kept = Vec::with_capacity(self.stack.len());
        for mut entry in self.stack.drain(..) {
            if let Some(ev) = entry.originating_event.as_ref() {
                if pred(ev) {
                    clear_dialog_scrollbar(entry.dialog.as_mut());
                    removed.push(OpenDialogMsg {
                        model: entry.dialog,
                        originating_event: entry.originating_event,
                    });
                    continue;
                }
            }
            kept.push(entry);
        }
        self.stack = kept;
        if !removed.is_empty() {
            self.drag.active = false;
        }
        removed
    }

    fn clear_scrollbar_pointer(&mut self) {
        if let Some(top) = self.stack.last_mut() {
            clear_dialog_scrollbar(top.dialog.as_mut());
        }
    }

    fn as_any_mut(&mut self) -> &mut dyn std::any::Any {
        self
    }
}

#[cfg(test)]
#[path = "manager_test.rs"]
mod manager_test;
