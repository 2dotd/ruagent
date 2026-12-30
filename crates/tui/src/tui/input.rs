//! Keyboard and pointer routing of `docker-agent/pkg/tui/tui.go`
//! (`handleKeyPress`, `switchFocus`, `handleMouse*`, `hitTestRegion`,
//! `handleEditorResize`, `helpCovers`).

use crate::bubbles::key::{self, Binding};
use crate::components::editor::Editor as _;
use crate::core::layout::Model as _;
use crate::core::{cmd_handler, get_keys, is_navigation_key};
use crate::dialog::common::dialog::OpenDialogMsg;
use crate::dialog::{is_help_dialog, new_attachment_preview_dialog, new_exit_confirmation_dialog};
use crate::messages::{ClearQueueMsg, ToggleHideToolResultsMsg, ToggleYoloMsg, WheelCoalescedMsg};
use crate::page::chat;
use crate::tea::{
    self, Cmd, KeyMod, KeyPressMsg, MouseButton, MouseClickMsg, MouseMotionMsg, MouseReleaseMsg,
    KEY_ESCAPE,
};

use super::model::{AppModel, FocusedPanel};

/// Go `layoutRegion`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum LayoutRegion {
    Content,
    Attachments,
    ResizeHandle,
    TabBar,
    Editor,
    StatusBar,
    Outside,
    ComposerStrip,
}

/// Go `lockModifiers`: Caps/Num/Scroll Lock never affect shortcut matching.
const LOCK_MODIFIERS: u16 = KeyMod::CAPS_LOCK.0 | KeyMod::NUM_LOCK.0 | KeyMod::SCROLL_LOCK.0;

/// Go `parseCtrlNumberKey`: ctrl+1..ctrl+9 → 0..8, from the key code (the
/// text of an enhanced key is the bare digit).
pub(crate) fn parse_ctrl_number_key(msg: &KeyPressMsg) -> Option<usize> {
    let k = msg.key();
    if k.modifiers.0 & !LOCK_MODIFIERS != KeyMod::CTRL.0 {
        return None;
    }
    let code: u32 = if k.base_code != 0 {
        k.base_code
    } else {
        k.code
    };
    let c = code;
    if (u32::from('1')..=u32::from('9')).contains(&c) {
        return Some((c - u32::from('1')) as usize);
    }
    None
}

fn binding(keys: &[&str]) -> Binding {
    Binding::new().with_keys(keys)
}

impl AppModel {
    /// Go `handleKeyPress`: priority routing of every key.
    pub(crate) fn handle_key_press(&mut self, msg: KeyPressMsg) -> Cmd {
        let resizing = self
            .active_tab()
            .is_some_and(|t| chat::is_resizing_sidebar(t.chat_page.as_ref()));
        if msg.key().code == KEY_ESCAPE && (self.is_dragging || resizing) {
            self.is_dragging = false;
            self.composer_grip.reset();
            return self
                .tabs
                .get_mut(&self.active_tab_id)
                .map_or_else(Cmd::none, |t| {
                    chat::cancel_sidebar_drag(t.chat_page.as_mut())
                });
        }
        if key::matches(&msg, &[&binding(&["esc"])]) && self.sidebar_plan_edit_in_flight {
            self.cancel_sidebar_plan_edit();
            return Cmd::none();
        }

        let keys = get_keys();
        // Quit is intercepted before dialogs so every dialog reacts the same.
        if key::matches(&msg, &[&keys.quit]) {
            if self.dialog_mgr.top_is_exit_confirmation() {
                return self.dialog_mgr.update(tea::msg(msg));
            }
            return cmd_handler(OpenDialogMsg {
                model: new_exit_confirmation_dialog(),
                originating_event: None,
            });
        }

        let history = self
            .active_tab()
            .is_some_and(|t| t.editor.is_history_search_active());
        if self.dialog_mgr.open() {
            // Only F1 is intercepted in modals: Ctrl+H is also a text-editing key.
            if !self.lean_mode && msg.to_string() == "f1" {
                return self.open_help_dialog();
            }
            if self.dialog_mgr.top_is_background() && !self.lean_mode && !history {
                let cmd = self.tab_bar.update(tea::msg(msg.clone()));
                if !cmd.is_none() {
                    return cmd;
                }
            }
            return self.dialog_mgr.update(tea::msg(msg));
        }

        // Tab keys are suppressed during history search (ctrl+n/p cycle matches).
        if !self.lean_mode
            && !history
            && (self.focused_panel != FocusedPanel::Editor
                || !key::matches(&msg, &[&keys.close_tab]))
        {
            let cmd = self.tab_bar.update(tea::msg(msg.clone()));
            if !cmd.is_none() {
                return cmd;
            }
        }

        // Help is available without dismissing the completion popup.
        if self.completions.open() {
            if !self.lean_mode && key::matches(&msg, &[&keys.help]) {
                return self.open_help_dialog();
            }
            if is_navigation_key(&msg) {
                return self.completions.update(tea::msg(msg));
            }
            let c = self.completions.update(tea::msg(msg.clone()));
            let e = self.update_active_editor(tea::msg(msg));
            return tea::batch(vec![c, e]);
        }

        // Global shortcuts (active even during history search).
        if key::matches(&msg, &[&keys.suspend]) {
            return tea::suspend();
        }
        if key::matches(&msg, &[&keys.commands]) {
            return self.open_command_palette();
        }
        if key::matches(&msg, &[&keys.toggle_yolo]) {
            return cmd_handler(ToggleYoloMsg);
        }
        if key::matches(&msg, &[&keys.toggle_hide_tool_results]) {
            return cmd_handler(ToggleHideToolResultsMsg);
        }
        if key::matches(&msg, &[&keys.cycle_agent]) {
            return self.handle_cycle_agent();
        }
        if key::matches(&msg, &[&keys.model_picker]) {
            return self.handle_open_model_picker();
        }
        if key::matches(&msg, &[&keys.clear_queue]) {
            return self.update_active_tab(tea::msg(ClearQueueMsg));
        }
        if key::matches(&msg, &[&keys.help]) {
            return self.open_help_dialog();
        }

        // History search captures all remaining keys.
        if self.focused_panel == FocusedPanel::Editor && history {
            return self.update_active_editor(tea::msg(msg));
        }

        if let Some(cmd) = self.handle_tour_key(&msg) {
            return cmd;
        }

        if key::matches(&msg, &[&keys.edit_external]) {
            return self.open_external_editor();
        }
        if key::matches(&msg, &[&keys.history_search]) {
            if self.focused_panel == FocusedPanel::Editor {
                let cmd = self
                    .tabs
                    .get_mut(&self.active_tab_id)
                    .map_or_else(Cmd::none, |t| t.editor.enter_history_search());
                return tea::batch(vec![cmd, self.sync_composer_height()]);
            }
        } else if key::matches(&msg, &[&keys.toggle_sidebar]) {
            if self.lean_mode || self.hide_sidebar {
                return Cmd::none();
            }
            let cmd = self.update_active_tab(tea::msg(msg));
            return tea::batch(vec![cmd, self.sync_composer_height()]);
        } else if key::matches(&msg, &[&binding(&["shift+tab"])]) {
            return self.handle_cycle_thinking_level();
        } else if key::matches(&msg, &[&keys.switch_focus]) {
            return self.switch_focus();
        } else if key::matches(&msg, &[&binding(&["esc"])]) {
            if self.focused_panel == FocusedPanel::Attachments {
                return self.set_panel_focus(FocusedPanel::Editor);
            }
            return self.update_active_tab(tea::msg(msg));
        } else if let Some(index) = parse_ctrl_number_key(&msg) {
            return self.handle_switch_to_agent_by_index(index);
        }

        match self.focused_panel {
            FocusedPanel::Editor => self.update_active_editor(tea::msg(msg)),
            FocusedPanel::Content => self.update_active_tab(tea::msg(msg)),
            FocusedPanel::Attachments => {
                if key::matches(&msg, &[&keys.editor_send]) {
                    if let Some(tab) = self.tabs.get_mut(&self.active_tab_id) {
                        tab.editor.banner_mut().toggle();
                    }
                    return self.sync_composer_height();
                }
                Cmd::none()
            }
        }
    }

    pub(crate) fn update_active_editor(&mut self, msg: tea::Msg) -> Cmd {
        self.tabs
            .get_mut(&self.active_tab_id)
            .map_or_else(Cmd::none, |t| t.editor.update(msg))
    }

    /// Go `switchFocus`.
    pub(crate) fn switch_focus(&mut self) -> Cmd {
        match self.focused_panel {
            FocusedPanel::Editor => {
                // Argument completion wins over accepting a stale suggestion.
                let Some(tab) = self.tabs.get_mut(&self.active_tab_id) else {
                    return Cmd::none();
                };
                let line = tab.editor.value();
                let cmd = tab.editor.try_start_argument_completion(&line);
                if !cmd.is_none() {
                    return cmd;
                }
                if tab.editor.accept_suggestion() {
                    return self.sync_composer_height();
                }
                if tab.editor.banner_mut().can_expand() {
                    return self.set_panel_focus(FocusedPanel::Attachments);
                }
                self.set_panel_focus(FocusedPanel::Content)
            }
            FocusedPanel::Attachments => self.set_panel_focus(FocusedPanel::Content),
            FocusedPanel::Content => self.set_panel_focus(FocusedPanel::Editor),
        }
    }

    /// Go `helpCovers`: uses the painted bounds, including drag offsets.
    pub(crate) fn help_covers(&mut self, x: i32, y: i32) -> bool {
        if self.lean_mode || !self.ready || self.err.is_some() {
            return false;
        }
        let top_is_help = self.dialog_mgr.top_dialog().is_some_and(is_help_dialog);
        top_is_help && self.foreground.help_bounds.contains(x, y)
    }

    /// Go `hitTestRegion`.
    pub(crate) fn hit_test_region(&self, y: i32) -> LayoutRegion {
        if y < 0 {
            return LayoutRegion::Outside;
        }
        let y = y as usize;
        let d = self.composer_dock();
        if y < d.banner_top {
            LayoutRegion::Content
        } else if y < d.separator_top {
            LayoutRegion::Attachments
        } else if y < d.tabs_top {
            LayoutRegion::ResizeHandle
        } else if y < d.editor_top {
            if self.composer.indicator_rows > 0 {
                LayoutRegion::ComposerStrip
            } else {
                LayoutRegion::TabBar
            }
        } else if y < d.strip_top {
            LayoutRegion::Editor
        } else if y < d.footer_top {
            LayoutRegion::ComposerStrip
        } else {
            LayoutRegion::StatusBar
        }
    }

    /// Go `handleMouseClick`.
    pub(crate) fn handle_mouse_click(&mut self, msg: MouseClickMsg) -> Cmd {
        let mut banner_cmd = Cmd::none();
        if msg.0.button == MouseButton::Left && msg.0.modifiers == KeyMod::NONE {
            banner_cmd = self.point_banner(msg.0.x, msg.0.y, true);
        }
        let cmd = self.handle_mouse_click_inner(msg);
        tea::batch(vec![banner_cmd, cmd])
    }

    fn handle_mouse_click_inner(&mut self, msg: MouseClickMsg) -> Cmd {
        let (x, y) = (msg.0.x, msg.0.y);
        if self.help_covers(x, y) {
            return self.dialog_mgr.update(tea::msg(msg));
        }
        if !self.lean_mode && self.ready && self.err.is_none() {
            let cmd = self.notification.handle_click(x, y);
            if !cmd.is_none() {
                return cmd;
            }
            if let Some((id, text)) = self.notification.copy_hit(x, y) {
                return super::notification_clipboard::copy_notification_to_clipboard(id, text);
            }
            // An unhovered body does not copy, but still covers controls behind it.
            if self.notification.body_hit(x, y).is_some() && msg.0.button == MouseButton::Left {
                return Cmd::none();
            }
        }

        let d = self.composer_dock();
        if self.dialog_mgr.open() {
            // Background dialogs let tab-bar clicks pass through.
            if self.dialog_mgr.top_is_background()
                && self.hit_test_region(y) == LayoutRegion::TabBar
                && d.contains_tab_x(x)
                && !self.dialog_mgr.contains_top(x, y)
            {
                let mut adjusted = msg;
                adjusted.0.x -= d.tab_origin() as i32;
                adjusted.0.y -= d.tabs_top as i32;
                return self.tab_bar.update(tea::msg(adjusted));
            }
            return self.dialog_mgr.update(tea::msg(msg));
        }

        match self.hit_test_region(y) {
            LayoutRegion::Content => self.update_active_tab(tea::msg(msg)),
            LayoutRegion::Attachments => {
                if !d.contains_x(x) || msg.0.button != MouseButton::Left {
                    return Cmd::none();
                }
                let (bx, by) = (x.max(0) as usize, (y as usize).saturating_sub(d.banner_top));
                let render_images = self
                    .image_writer
                    .as_ref()
                    .is_some_and(|w| w.rendering_enabled());
                let lean = self.lean_mode;
                let Some(tab) = self.tabs.get_mut(&self.active_tab_id) else {
                    return Cmd::none();
                };
                if let Some(preview) = tab.editor.attachment_at_position(bx, by) {
                    if !lean {
                        return self.dialog_mgr.update(tea::msg(OpenDialogMsg {
                            model: new_attachment_preview_dialog(preview, render_images),
                            originating_event: None,
                        }));
                    }
                }
                if tab.editor.banner_mut().toggle_at(bx, by) {
                    let was_content = self.focused_panel == FocusedPanel::Content;
                    let cmd = self.set_panel_focus(FocusedPanel::Attachments);
                    if let Some(tab) = self.tabs.get_mut(&self.active_tab_id) {
                        tab.editor.banner_mut().toggle();
                    }
                    return tea::batch(vec![cmd, self.sync_composer_height_for_focus(was_content)]);
                }
                Cmd::none()
            }
            LayoutRegion::ResizeHandle => {
                let blocked = self.active_tab().is_some_and(|t| {
                    t.chat_page.is_selecting() || chat::is_resizing_sidebar(t.chat_page.as_ref())
                });
                if msg.0.button == MouseButton::Left
                    && self.composer_resize_hit(x, y)
                    && !blocked
                    && !self.tab_bar.is_dragging()
                {
                    self.is_dragging = true;
                    return self.update_composer_grip(x, y);
                }
                Cmd::none()
            }
            LayoutRegion::TabBar => {
                if d.contains_tab_x(x) {
                    let mut adjusted = msg;
                    adjusted.0.x -= d.tab_origin() as i32;
                    adjusted.0.y -= d.tabs_top as i32;
                    return self.tab_bar.update(tea::msg(adjusted));
                }
                Cmd::none()
            }
            LayoutRegion::Editor => {
                if d.contains_x(x) {
                    let focus = self.set_panel_focus(FocusedPanel::Editor);
                    let mut adjusted = msg;
                    (adjusted.0.x, adjusted.0.y) = self.editor_mouse(x, y);
                    return tea::batch(vec![focus, self.update_active_editor(tea::msg(adjusted))]);
                }
                Cmd::none()
            }
            LayoutRegion::ComposerStrip => {
                if !self.lean_mode && d.contains_x(x) {
                    let limit = self
                        .active_tab()
                        .map_or(0, |t| t.chat_page.active_context_usage().1);
                    if msg.0.button == MouseButton::Left && limit > 0 {
                        return self.handle_show_context_dialog();
                    }
                }
                Cmd::none()
            }
            LayoutRegion::StatusBar => {
                if self.ready
                    && self.err.is_none()
                    && self.composer.footer_rows > 0
                    && y as usize == d.footer_top
                    && msg.0.button == MouseButton::Left
                    && self.status_bar.clicked_new_tab(x as isize)
                {
                    return self.handle_spawn_session("");
                }
                Cmd::none()
            }
            LayoutRegion::Outside => Cmd::none(),
        }
    }

    /// Go `updateTabHover`.
    fn update_tab_hover(&mut self, region: LayoutRegion, x: i32) -> Cmd {
        let d = self.composer_dock();
        let selecting = self
            .active_tab()
            .is_some_and(|t| t.chat_page.is_selecting());
        let dialog_ok = !self.dialog_mgr.open()
            || (self.dialog_mgr.top_is_background()
                && !self.dialog_mgr.contains_top(x, d.tabs_top as i32));
        if region == LayoutRegion::TabBar
            && d.contains_tab_x(x)
            && !self.is_dragging
            && !selecting
            && dialog_ok
        {
            return self
                .tab_bar
                .update_hover((x - d.tab_origin() as i32) as isize);
        }
        self.tab_bar.update_hover(-1)
    }

    /// Go `handleMouseMotion`.
    pub(crate) fn handle_mouse_motion(&mut self, msg: MouseMotionMsg) -> Cmd {
        let banner_cmd = if msg.0.button == MouseButton::None {
            self.point_banner(msg.0.x, msg.0.y, false)
        } else {
            self.tabs
                .get_mut(&self.active_tab_id)
                .map_or_else(Cmd::none, |t| chat::leave_banner(t.chat_page.as_mut()))
        };
        let cmd = self.handle_mouse_motion_inner(msg);
        tea::batch(vec![banner_cmd, cmd])
    }

    fn handle_mouse_motion_inner(&mut self, msg: MouseMotionMsg) -> Cmd {
        if self.is_dragging {
            match msg.0.button {
                MouseButton::Left => return self.handle_editor_resize(msg.0.y),
                MouseButton::None => self.reset_resize_grips(),
                _ => return Cmd::none(),
            }
        }
        if self
            .active_tab()
            .is_some_and(|t| chat::is_resizing_sidebar(t.chat_page.as_ref()))
        {
            return self.update_active_tab(tea::msg(msg));
        }

        let mut cmds = Vec::new();
        if !self.lean_mode {
            let (mut x, mut y) = (msg.0.x, msg.0.y);
            let covered = self.help_covers(x, y);
            if covered {
                // Moving from a visible toast into Help is a hover leave.
                (x, y) = (-1, -1);
            }
            cmds.push(self.notification.handle_mouse_motion(x, y));
            if covered {
                cmds.push(self.dialog_mgr.update(tea::msg(msg)));
                return tea::batch(cmds);
            }
        }

        let d = self.composer_dock();
        let region = self.hit_test_region(msg.0.y);
        cmds.push(self.update_tab_hover(region, msg.0.x));
        let dialog_open = self.dialog_mgr.open();
        if let Some(tab) = self.tabs.get_mut(&self.active_tab_id) {
            let (hx, hy) = if dialog_open {
                (usize::MAX, usize::MAX)
            } else {
                (
                    msg.0.x.max(0) as usize,
                    (msg.0.y.max(0) as usize).wrapping_sub(d.banner_top),
                )
            };
            if dialog_open || msg.0.x < 0 || (msg.0.y as isize) < d.banner_top as isize {
                tab.editor.banner_mut().clear_hover();
            } else {
                cmds.push(tab.editor.banner_mut().hover(hx, hy));
            }
        }

        if self.tab_bar.is_dragging() {
            cmds.push(self.composer_grip.set(false, false, false));
            if let Some(tab) = self.tabs.get_mut(&self.active_tab_id) {
                cmds.push(chat::clear_sidebar_grip_hover(tab.chat_page.as_mut()));
            }
            let mut adjusted = msg;
            adjusted.0.x -= d.tab_origin() as i32;
            cmds.push(self.tab_bar.update(tea::msg(adjusted)));
            return tea::batch(cmds);
        }

        if dialog_open {
            cmds.push(self.dialog_mgr.update(tea::msg(msg)));
            return tea::batch(cmds);
        }

        // A captured thumb and a text selection keep receiving motion
        // outside the chat region.
        let capture = self
            .active_tab()
            .is_some_and(|t| t.chat_page.is_scrollbar_dragging() || t.chat_page.is_selecting());
        if capture {
            cmds.push(self.composer_grip.set(false, false, false));
            cmds.push(self.update_active_tab(tea::msg(msg)));
            return tea::batch(cmds);
        }

        cmds.push(self.update_composer_grip(msg.0.x, msg.0.y));
        if region != LayoutRegion::Content || msg.0.y < 0 {
            if let Some(tab) = self.tabs.get_mut(&self.active_tab_id) {
                cmds.push(chat::clear_sidebar_grip_hover(tab.chat_page.as_mut()));
            }
        }
        if region == LayoutRegion::Content {
            cmds.push(self.update_active_tab(tea::msg(msg)));
        }
        tea::batch(cmds)
    }

    /// Go `handleMouseRelease`.
    pub(crate) fn handle_mouse_release(&mut self, msg: MouseReleaseMsg) -> Cmd {
        if self.is_dragging {
            if msg.0.button != MouseButton::Left && msg.0.button != MouseButton::None {
                return Cmd::none();
            }
            self.is_dragging = false;
            return self.update_composer_grip(msg.0.x, msg.0.y);
        }
        if self
            .active_tab()
            .is_some_and(|t| chat::is_resizing_sidebar(t.chat_page.as_ref()))
        {
            return self.update_active_tab(tea::msg(msg));
        }
        if self.tab_bar.is_dragging() {
            let mut adjusted = msg;
            adjusted.0.x -= self.composer_dock().tab_origin() as i32;
            return self.tab_bar.update(tea::msg(adjusted));
        }
        let region = self.hit_test_region(msg.0.y);
        let hover = self.update_tab_hover(region, msg.0.x);
        if self.dialog_mgr.open() {
            return tea::batch(vec![hover, self.dialog_mgr.update(tea::msg(msg))]);
        }
        let capture = self
            .active_tab()
            .is_some_and(|t| t.chat_page.is_selecting() || t.chat_page.is_scrollbar_dragging());
        if capture || region == LayoutRegion::Content {
            return tea::batch(vec![hover, self.update_active_tab(tea::msg(msg))]);
        }
        if region == LayoutRegion::Editor {
            let mut adjusted = msg;
            (adjusted.0.x, adjusted.0.y) = self.editor_mouse(msg.0.x, msg.0.y);
            return tea::batch(vec![hover, self.update_active_editor(tea::msg(adjusted))]);
        }
        hover
    }

    /// Go `handleWheelCoalesced`.
    pub(crate) fn handle_wheel_coalesced(&mut self, msg: WheelCoalescedMsg) -> Cmd {
        if msg.delta == 0 {
            return Cmd::none();
        }
        if self.dialog_mgr.open() {
            return self.dialog_mgr.update(tea::msg(msg));
        }
        match self.hit_test_region(msg.y) {
            LayoutRegion::Content => self.update_active_tab(tea::msg(msg)),
            LayoutRegion::Editor => {
                if self.composer_dock().contains_x(msg.x) {
                    if let Some(tab) = self.tabs.get_mut(&self.active_tab_id) {
                        tab.editor.scroll_by_wheel(msg.delta);
                    }
                }
                Cmd::none()
            }
            _ => Cmd::none(),
        }
    }

    /// Go `handleEditorResize`: moves by the delta from the painted separator.
    pub(crate) fn handle_editor_resize(&mut self, y: i32) -> Cmd {
        let chrome = self.composer_chrome_rows();
        let extra = self.composer_extra_rows();
        let (floor, ceiling) = self.composer_row_limits(chrome, extra);
        let sep = self.composer_dock().separator_top as i64;
        let rows = (self.composer.rows as i64 + (sep - y as i64))
            .max(floor as i64)
            .min(ceiling as i64) as usize;
        if self.composer.rows == rows {
            return Cmd::none();
        }
        let focus = if self.focused_panel == FocusedPanel::Content {
            self.set_panel_focus(FocusedPanel::Editor)
        } else {
            Cmd::none()
        };
        self.composer.motion.cancel();
        self.composer.manual_rows = rows;
        let width = self.composer_editor_width();
        let target = self.composer_text_target(width, floor, ceiling);
        tea::batch(vec![
            focus,
            self.resize_composer(chrome, extra, target, ceiling, false),
        ])
    }
}
