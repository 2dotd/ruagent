//! Port of `docker-agent/pkg/tui/page/chat/input_handlers.go`.

use std::sync::Arc;

use crate::bubbles::key;
use crate::clipboard;
use crate::components::notification;
use crate::core::cmd_handler;
use crate::core::layout::{Model as _, Sizeable};
use crate::messages::{
    FocusPanel, RefreshPlansMsg, RequestFocusMsg, ShowAgentDetailsMsg, ShowContextDialogMsg,
    ShowCostDialogMsg, ShowPlanBrowserMsg, SwitchAgentMsg, ToggleDiffViewMsg, ToggleSessionStarMsg,
    ToggleSidebarMsg, WheelCoalescedMsg,
};
use crate::styles;
use crate::tea::{
    self, sequence, set_clipboard, Cmd, KeyMod, KeyPressMsg, MouseButton, MouseClickMsg,
    MouseMotionMsg, MouseReleaseMsg, KEY_ENTER, KEY_ESCAPE,
};

use super::async_input::{route_input_result, InputScope};
use super::chat::{ChatPage, SidebarLayoutMode};
use super::hittest::{HitTest, MouseTarget};
use super::sidebar_grip::{cancel_sidebar_drag, DRAG_THRESHOLD};

#[derive(Debug, Clone)]
pub(crate) struct TitlePersistFailedMsg {
    pub(crate) scope: Arc<InputScope>,
    pub(crate) edit_id: u64,
    pub(crate) failed_title: String,
    pub(crate) is_title_generating: bool,
    pub(crate) err_message: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum WheelTarget {
    Messages,
    Sidebar,
}

pub(crate) fn copy_working_dir_to_clipboard(wd: &str) -> Cmd {
    let wd_str = wd.to_string();
    let wd_clip = wd_str.clone();
    sequence(vec![
        Cmd::from_fn(move || {
            let _ = clipboard::write(&wd_str);
            None
        }),
        set_clipboard(wd_clip),
        notification::success_cmd("Working directory copied to clipboard."),
    ])
}

impl ChatPage {
    pub(crate) fn handle_key_press(&mut self, msg: &KeyPressMsg) -> Cmd {
        if self.is_dragging_sidebar && msg.key().code == KEY_ESCAPE {
            return cancel_sidebar_drag(self);
        }

        if self.sidebar.is_editing_title() {
            match msg.key().code {
                KEY_ENTER => {
                    let prev_edit_id = self.sidebar.pending_title_edit_id();
                    let new_title = self.sidebar.commit_title_edit();
                    let edit_id = self.sidebar.pending_title_edit_id();
                    let focus_cmd = cmd_handler(RequestFocusMsg {
                        target: FocusPanel::Editor,
                        ..Default::default()
                    });
                    if edit_id == 0 || edit_id == prev_edit_id {
                        return focus_cmd;
                    }
                    let cmd = self.persist_session_title(new_title, edit_id);
                    return tea::batch(vec![cmd, focus_cmd]);
                }
                KEY_ESCAPE => {
                    self.sidebar.cancel_title_edit();
                    return cmd_handler(RequestFocusMsg {
                        target: FocusPanel::Editor,
                        ..Default::default()
                    });
                }
                _ => {
                    return self.sidebar.update_title_input(&tea::msg(msg.clone()));
                }
            }
        }

        let alt_up = key::Binding::new().with_keys(&["alt+up"]);
        if key::matches(msg, &[&alt_up]) {
            return self.restore_pending_messages();
        }

        let cancel_binding = self.key_map.cancel.clone();
        if key::matches(msg, &[&cancel_binding]) {
            if self.messages.is_inline_editing() {
                return self.messages.cancel_inline_edit();
            }
            if self.working || self.msg_cancel.is_some() {
                return self.handle_interrupt();
            }
            return self.messages.update(tea::msg(msg.clone()));
        }

        let split_binding = self.key_map.toggle_split_diff.clone();
        if key::matches(msg, &[&split_binding]) {
            self.session_state.toggle_split_diff_view();
            return self.messages.update(tea::msg(ToggleDiffViewMsg));
        }

        let sidebar_binding = self.key_map.toggle_sidebar.clone();
        if key::matches(msg, &[&sidebar_binding]) {
            self.sidebar.toggle_collapsed();
            let cmd = self.set_size(self.width, self.height);
            return tea::batch(vec![cmd, cmd_handler(ToggleSidebarMsg)]);
        }

        self.messages.update(tea::msg(msg.clone()))
    }

    fn persist_session_title(&self, new_title: String, edit_id: u64) -> Cmd {
        let Some(application) = self.app.clone() else {
            return Cmd::none();
        };
        let scope = Arc::clone(&self.input_scope);
        let ctx = self.ctx();
        let routing_id = self.routing_id.clone();
        Cmd::from_fn(move || {
            if let Err(err) = application.update_session_title(&ctx, &new_title) {
                return Some(route_input_result(
                    &routing_id,
                    TitlePersistFailedMsg {
                        scope,
                        edit_id,
                        failed_title: new_title,
                        is_title_generating: err.is_title_generating,
                        err_message: err.message,
                    },
                ));
            }
            None
        })
    }

    pub(crate) fn handle_mouse_click(&mut self, msg: MouseClickMsg) -> Cmd {
        let m = msg.0;
        let (target, agent_name, plan_name) = {
            let mut hit = HitTest::from_page(self);
            let target = hit.at(m.x, m.y);
            (target, hit.agent_name, hit.plan_name)
        };

        match target {
            MouseTarget::SidebarToggle => {
                if m.button == MouseButton::Left {
                    self.sidebar.toggle_collapsed();
                    let cmd = self.set_size(self.width, self.height);
                    return tea::batch(vec![cmd, cmd_handler(ToggleSidebarMsg)]);
                }
            }
            MouseTarget::SidebarResizeHandle => {
                if m.button == MouseButton::Left {
                    self.start_sidebar_drag(m.x);
                    return self.messages.fade_out_scrollbar();
                }
            }
            MouseTarget::SidebarStar => {
                if m.button == MouseButton::Left {
                    if let Some(sess) = self.app.as_ref().and_then(|a| a.session()) {
                        let id = sess.read().unwrap().id.clone();
                        return cmd_handler(ToggleSessionStarMsg { session_id: id });
                    }
                    return Cmd::none();
                }
            }
            MouseTarget::SidebarTitle => {
                if m.button == MouseButton::Left {
                    if self.sidebar.handle_title_click() {
                        self.sidebar.begin_title_edit();
                        return cmd_handler(RequestFocusMsg {
                            target: FocusPanel::SidebarTitle,
                            ..Default::default()
                        });
                    }
                    return Cmd::none();
                }
            }
            MouseTarget::SidebarWorkingDir => {
                if m.button == MouseButton::Left {
                    let wd = self.sidebar.working_directory().to_string();
                    return copy_working_dir_to_clipboard(&wd);
                }
            }
            MouseTarget::SidebarAgent => {
                let cmd = self.agent_click_cmd(&agent_name, m.button, m.modifiers);
                if !cmd.is_none() {
                    return cmd;
                }
            }
            MouseTarget::SidebarPlan => {
                if m.button == MouseButton::Left {
                    return self.sidebar.edit_plan(&plan_name, &self.routing_id);
                }
            }
            MouseTarget::SidebarPlanBrowser => {
                if m.button == MouseButton::Left {
                    return cmd_handler(ShowPlanBrowserMsg);
                }
            }
            MouseTarget::SidebarPlanRefresh => {
                if m.button == MouseButton::Left {
                    return cmd_handler(RefreshPlansMsg);
                }
            }
            MouseTarget::SidebarUsageContext => {
                if m.button == MouseButton::Left {
                    return cmd_handler(ShowContextDialogMsg);
                }
            }
            MouseTarget::SidebarUsage => {
                if m.button == MouseButton::Left {
                    return cmd_handler(ShowCostDialogMsg);
                }
            }
            MouseTarget::Messages => {
                if !self.messages.is_mouse_on_scrollbar_at(m.x, m.y) {
                    let cmd = self.route_mouse_event(m.x, tea::msg(msg));
                    let focus_cmd = cmd_handler(RequestFocusMsg {
                        target: FocusPanel::Messages,
                        click_x: m.x,
                        click_y: m.y,
                    });
                    return tea::batch(vec![cmd, focus_cmd]);
                }
            }
            MouseTarget::None | MouseTarget::Sidebar => {}
        }

        self.route_mouse_event(m.x, tea::msg(msg))
    }

    pub(crate) fn agent_click_cmd(
        &self,
        agent_name: &str,
        button: MouseButton,
        modifier: KeyMod,
    ) -> Cmd {
        if agent_name.is_empty() {
            return Cmd::none();
        }
        if button == MouseButton::Right || (button == MouseButton::Left && modifier == KeyMod::CTRL)
        {
            return cmd_handler(ShowAgentDetailsMsg {
                agent_name: agent_name.to_string(),
            });
        }
        if button == MouseButton::Left {
            return cmd_handler(SwitchAgentMsg {
                agent_name: agent_name.to_string(),
            });
        }
        Cmd::none()
    }

    pub(crate) fn handle_mouse_motion(&mut self, msg: MouseMotionMsg) -> Cmd {
        let m = msg.0;
        if self.is_dragging_sidebar {
            if m.button == MouseButton::None {
                return cancel_sidebar_drag(self);
            }
            if m.button == MouseButton::Left {
                let delta = m.x - self.sidebar_drag_start_x;
                self.sidebar_drag_moved = self.sidebar_drag_moved || delta.abs() >= DRAG_THRESHOLD;
                if !self.sidebar_drag_moved {
                    return Cmd::none();
                }
                let applied = self.applied_layout;
                let drop = self.sidebar_drop_width(m.x, &applied);
                let width = Self::sidebar_min_width().max(drop.max(0) as usize);
                if width != self.sidebar_drag_width {
                    self.sidebar_drag_width = width;
                    return self.set_size_internal(self.width, self.height, true);
                }
            }
            return Cmd::none();
        }

        if self.is_scrollbar_dragging() {
            let grip_cmd = self.set_sidebar_grip(false, false);
            let messages_cmd = self.messages.update(tea::msg(msg));
            let sidebar_cmd = self.sidebar.update(tea::msg(msg));
            return tea::batch(vec![grip_cmd, messages_cmd, sidebar_cmd]);
        }

        if self.messages.is_selecting() {
            let cmd = self.messages.update(tea::msg(msg));
            let grip_cmd = self.set_sidebar_grip(false, false);
            return tea::batch(vec![cmd, grip_cmd]);
        }

        let grip_cmd = self.update_sidebar_grip(m.x, m.y);
        let cmd = self.route_mouse_event(m.x, tea::msg(msg));
        tea::batch(vec![grip_cmd, cmd])
    }

    pub(crate) fn handle_mouse_release(&mut self, msg: MouseReleaseMsg) -> Cmd {
        let m = msg.0;
        if self.is_dragging_sidebar {
            if m.button != MouseButton::Left && m.button != MouseButton::None {
                return Cmd::none();
            }
            let applied = self.applied_layout;
            let drop_width = self.sidebar_drop_width(m.x, &applied).max(0) as usize;
            let drop = self.finish_sidebar_drag(drop_width);
            let ptr = self.set_scrollbar_pointer(m.x, m.y);
            let grip = self.update_sidebar_grip(m.x, m.y);
            return tea::batch(vec![drop, ptr, grip]);
        }

        let messages_cmd = self.messages.update(tea::msg(msg));
        let sidebar_cmd = self.sidebar.update(tea::msg(msg));
        tea::batch(vec![messages_cmd, sidebar_cmd])
    }

    pub fn is_scrollbar_dragging(&self) -> bool {
        self.messages.is_scrollbar_dragging() || self.sidebar.is_scrollbar_dragging()
    }

    pub(crate) fn handle_wheel_coalesced(&mut self, msg: WheelCoalescedMsg) -> Cmd {
        if msg.delta == 0 {
            return Cmd::none();
        }
        match self.wheel_target(msg.x, msg.y) {
            WheelTarget::Sidebar => self.sidebar.update(tea::msg(msg)),
            WheelTarget::Messages => self.messages.update(tea::msg(msg)),
        }
    }

    fn wheel_target(&mut self, x: i32, _y: i32) -> WheelTarget {
        let sl = self.compute_sidebar_layout();
        if sl.mode == SidebarLayoutMode::Vertical && !self.sidebar.is_collapsed() {
            let adjusted_x = x - styles::APP_PADDING as i32;
            if sl.is_in_sidebar(adjusted_x) {
                return WheelTarget::Sidebar;
            }
        }
        WheelTarget::Messages
    }
}
