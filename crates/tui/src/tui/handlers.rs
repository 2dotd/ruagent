//! Port of `docker-agent/pkg/tui/handlers.go`.

use std::sync::Arc;

use crate::clipboard;
use crate::components::editor::Editor as _;
use crate::components::notification;
use crate::core::cmd_handler;
use crate::dialog::common::dialog::OpenDialogMsg;
use crate::dialog::{
    new_command_palette_dialog, new_exit_confirmation_dialog, new_help_dialog,
    new_permissions_dialog, new_skills_dialog, new_snapshots_dialog, new_theme_picker_dialog,
    new_tools_dialog, ExitConfirmedMsg, HelpSection,
};
use crate::messages::{
    AskSideQuestionMsg, AttachFileMsg, BranchFromEditMsg, ChangeModelMsg, ClearQueueMsg,
    ClearSessionMsg, CompactSessionMsg, CopyLastResponseToClipboardMsg, CopySessionToClipboardMsg,
    ExitAfterFirstResponseMsg, ExitSessionMsg, FocusPanel, LoadSessionMsg, NewSessionMsg,
    OpenModelPickerMsg, OpenSessionBrowserMsg, OpenSettingsDialogMsg, OpenURLMsg,
    RegenerateTitleMsg, RequestFocusMsg, SendMsg, SetSessionTitleMsg, SetThinkingLevelMsg,
    ShowContextDialogMsg, ShowCostDialogMsg, ShowPermissionsDialogMsg, ShowPlanBrowserMsg,
    ShowSkillsDialogMsg, ShowSnapshotsDialogMsg, ShowToolsDialogMsg, SpawnSessionMsg,
    StartShellMsg, StartupPromptsMsg, SwitchAgentMsg, ThemeChangedMsg, ToggleSessionStarMsg,
    ToggleYoloMsg,
};
use crate::page::chat::ChatApp;
use crate::service::SessionState;
use crate::styles;
use crate::tea::{self, Cmd, QuitMsg};

use super::model::{AppModel, FocusedPanel};

impl AppModel {
    pub(crate) fn handle_action_msg(&mut self, msg: &tea::Msg) -> Option<Cmd> {
        if let Some(send) = msg.downcast_ref::<SendMsg>() {
            let mut cmds = Vec::new();
            if let Some(tab) = self.tabs.get_mut(&self.active_tab_id) {
                let effects = tab.chat_page.update_effects(tea::msg(send.clone()));
                cmds.push(self.dispatch_effects(effects, true));
            }
            cmds.push(self.relayout_active_tab());
            return Some(tea::batch(cmds));
        }

        if msg.is::<ExitSessionMsg>() {
            let is_working = self.active_tab().is_some_and(|t| t.chat_page.is_working());
            if is_working {
                return Some(cmd_handler(OpenDialogMsg {
                    model: new_exit_confirmation_dialog(),
                    originating_event: None,
                }));
            }
            self.cleanup_on_exit();
            return Some(tea::quit());
        }

        if msg.is::<ExitConfirmedMsg>() || msg.is::<ExitAfterFirstResponseMsg>() {
            self.cleanup_on_exit();
            return Some(tea::quit());
        }

        if msg.is::<ClearQueueMsg>() {
            return Some(self.update_active_tab(tea::msg(ClearQueueMsg)));
        }

        if msg.is::<ClearSessionMsg>() {
            self.application.new_session();
            let app = Arc::clone(&self.application);
            let ss = Arc::new(SessionState::new(
                app.session().as_ref().map(|s| s.read().unwrap()).as_deref(),
            ));
            let wd = self
                .active_tab()
                .map(|t| t.working_dir.clone())
                .unwrap_or_default();
            let id = self.active_tab_id.clone();
            if let Some(mut old) = self.tabs.remove(&id) {
                crate::page::chat::cleanup(old.chat_page.as_mut());
                old.editor.cleanup();
            }
            let mut new_tab = self.build_tab(id.clone(), app, ss, wd, false);
            let init_cmd = new_tab.chat_page.init();
            let ed_cmd = new_tab.editor.init();
            self.tabs.insert(id, new_tab);
            self.sync_tabs_to_bar();
            return Some(tea::batch(vec![
                init_cmd,
                ed_cmd,
                self.relayout_active_tab(),
            ]));
        }

        if let Some(ns) = msg.downcast_ref::<NewSessionMsg>() {
            return Some(self.handle_spawn_session(&ns.working_dir));
        }

        if let Some(sp) = msg.downcast_ref::<SpawnSessionMsg>() {
            return Some(self.handle_spawn_session(&sp.working_dir));
        }

        if let Some(sw) = msg.downcast_ref::<SwitchAgentMsg>() {
            if let Err(err) = self.application.switch_agent(&sw.agent_name) {
                return Some(notification::warning_cmd(format!(
                    "Failed to switch agent: {err}"
                )));
            }
            if let Some(tab) = self.tabs.get(&self.active_tab_id) {
                tab.session_state.set_current_agent_name(&sw.agent_name);
            }
            return Some(notification::info_cmd(format!(
                "Switched to agent {}",
                sw.agent_name
            )));
        }

        if let Some(cm) = msg.downcast_ref::<ChangeModelMsg>() {
            if let Err(err) = self
                .application
                .set_current_agent_model(&self.ctx(), &cm.model_ref)
            {
                return Some(notification::error_cmd(format!(
                    "Failed to change model: {err}"
                )));
            }
            return Some(notification::success_cmd(format!(
                "Switched model to {}",
                cm.model_ref
            )));
        }

        if let Some(tl) = msg.downcast_ref::<SetThinkingLevelMsg>() {
            let level = ruagent_support::effort::parse(&tl.level)
                .unwrap_or(ruagent_support::effort::Level::Medium);
            match self
                .application
                .set_agent_thinking_level(&self.ctx(), level)
            {
                Ok(new_level) => {
                    return Some(notification::info_cmd(format!(
                        "Reasoning effort set to {new_level}"
                    )));
                }
                Err(err) => {
                    return Some(notification::warning_cmd(err));
                }
            }
        }

        if let Some(cs) = msg.downcast_ref::<CompactSessionMsg>() {
            if let Some(tab) = self.tabs.get_mut(&self.active_tab_id) {
                return Some(tab.chat_page.compact_session(&cs.additional_prompt));
            }
            return Some(Cmd::none());
        }

        if msg.is::<RegenerateTitleMsg>() {
            if let Err(err) = self.application.regenerate_session_title(&self.ctx()) {
                return Some(notification::warning_cmd(err));
            }
            return Some(Cmd::none());
        }

        if let Some(st) = msg.downcast_ref::<SetSessionTitleMsg>() {
            if let Err(err) = self
                .application
                .update_session_title(&self.ctx(), &st.title)
            {
                return Some(notification::warning_cmd(err.message));
            }
            return Some(Cmd::none());
        }

        if msg.is::<ToggleSessionStarMsg>() {
            if let Some(sess) = self.application.session() {
                let starred = {
                    let mut g = sess.write().unwrap();
                    g.starred = !g.starred;
                    g.starred
                };
                if let Some(tab) = self.tabs.get_mut(&self.active_tab_id) {
                    tab.chat_page.set_session_starred(starred);
                }
            }
            return Some(Cmd::none());
        }

        if msg.is::<CopySessionToClipboardMsg>() {
            let transcript = self.application.plain_text_transcript();
            let _ = clipboard::write(&transcript);
            return Some(notification::success_cmd("Session copied to clipboard."));
        }

        if msg.is::<CopyLastResponseToClipboardMsg>() {
            let text = self
                .application
                .session()
                .and_then(|s| {
                    let g = s.read().unwrap();
                    g.messages
                        .iter()
                        .rev()
                        .filter_map(|i| i.message.as_ref())
                        .find(|m| {
                            m.message.role == ruagent_core::chat::MessageRole::Assistant
                                && !m.message.content.is_empty()
                        })
                        .map(|m| m.message.content.clone())
                })
                .unwrap_or_default();
            if text.is_empty() {
                return Some(notification::info_cmd("No assistant response to copy."));
            }
            let _ = clipboard::write(&text);
            return Some(notification::success_cmd(
                "Last response copied to clipboard.",
            ));
        }

        if msg.is::<ToggleYoloMsg>() {
            let yolo = self.application.toggle_yolo();
            if let Some(tab) = self.tabs.get(&self.active_tab_id) {
                tab.session_state.set_yolo_mode(yolo);
            }
            let label = if yolo { "enabled" } else { "disabled" };
            return Some(notification::info_cmd(format!(
                "Auto-approve (YOLO) {label}"
            )));
        }

        if msg.is::<ShowToolsDialogMsg>() {
            let tools = self
                .application
                .current_agent_tools(&self.ctx())
                .unwrap_or_default();
            return Some(cmd_handler(OpenDialogMsg {
                model: new_tools_dialog(Vec::new(), tools),
                originating_event: None,
            }));
        }

        if msg.is::<ShowSkillsDialogMsg>() {
            let skills = ChatApp::current_agent_skills(&*self.application, &self.ctx());
            return Some(cmd_handler(OpenDialogMsg {
                model: new_skills_dialog(skills),
                originating_event: None,
            }));
        }

        if msg.is::<ShowPermissionsDialogMsg>() {
            return Some(cmd_handler(OpenDialogMsg {
                model: new_permissions_dialog(None, false),
                originating_event: None,
            }));
        }

        if msg.is::<ShowSnapshotsDialogMsg>() {
            return Some(cmd_handler(OpenDialogMsg {
                model: new_snapshots_dialog(Vec::new()),
                originating_event: None,
            }));
        }

        if let Some(req) = msg.downcast_ref::<RequestFocusMsg>() {
            let target = match req.target {
                FocusPanel::Messages => FocusedPanel::Content,
                FocusPanel::Editor => FocusedPanel::Editor,
                FocusPanel::SidebarTitle => FocusedPanel::Content,
            };
            return Some(self.set_panel_focus(target));
        }

        if msg.is::<ThemeChangedMsg>() {
            styles::apply_theme(Some(styles::current_theme()));
            self.status_bar.invalidate_cache();
            return Some(self.update_active_tab(tea::msg(ThemeChangedMsg)));
        }

        if let Some(sp) = msg.downcast_ref::<StartupPromptsMsg>() {
            if let Some(first) = sp.prompts.first() {
                let send = SendMsg {
                    content: first.clone(),
                    ..Default::default()
                };
                return Some(self.update_active_tab(tea::msg(send)));
            }
            return Some(Cmd::none());
        }

        // Unhandled optional dialogs -> polite info notice rather than silent drop
        if msg.is::<OpenModelPickerMsg>()
            || msg.is::<OpenSettingsDialogMsg>()
            || msg.is::<OpenSessionBrowserMsg>()
            || msg.is::<LoadSessionMsg>()
            || msg.is::<ShowContextDialogMsg>()
            || msg.is::<ShowCostDialogMsg>()
            || msg.is::<ShowPlanBrowserMsg>()
            || msg.is::<AskSideQuestionMsg>()
            || msg.is::<StartShellMsg>()
            || msg.is::<OpenURLMsg>()
            || msg.is::<AttachFileMsg>()
            || msg.is::<BranchFromEditMsg>()
        {
            return Some(Cmd::none());
        }

        None
    }

    #[allow(dead_code)]
    pub(crate) fn open_command_palette(&self) -> Cmd {
        let cats = crate::commands::defaults::build_command_categories(
            &self.ctx(),
            Arc::new(super::app::CommandSourceBox(
                Arc::clone(&self.application).as_command_source(),
            )),
        );
        cmd_handler(OpenDialogMsg {
            model: new_command_palette_dialog(cats),
            originating_event: None,
        })
    }

    #[allow(dead_code)]
    pub(crate) fn open_help_dialog(&self) -> Cmd {
        cmd_handler(OpenDialogMsg {
            model: new_help_dialog(Vec::<HelpSection>::new()),
            originating_event: None,
        })
    }

    #[allow(dead_code)]
    pub(crate) fn open_theme_picker(&self) -> Cmd {
        cmd_handler(OpenDialogMsg {
            model: new_theme_picker_dialog(Vec::new(), ""),
            originating_event: None,
        })
    }

    pub(crate) fn cleanup_on_exit(&mut self) {
        let cleanup = self.exit_cleanup.take();
        self.cleanup_all_tabs(cleanup);
        let _ = QuitMsg;
    }

    pub(crate) fn relayout_active_tab(&mut self) -> Cmd {
        if self.width == 0 || self.height == 0 {
            return Cmd::none();
        }
        let chrome = self.composer_chrome_rows();
        self.composer.chrome_rows = chrome;
        let width = self.width;
        let height = self.height;
        let content_h = height.saturating_sub(chrome + 3).max(1);
        self.content_height = content_h;

        let mut cmds = Vec::new();
        self.tab_bar.set_width(self.composer_dock().tab_width());
        self.status_bar.set_width(width);
        self.context_bar
            .set_width(self.composer_dock().strip_width());
        self.notification.set_size(width as i32, height as i32);
        let _ = self.dialog_mgr.set_size(width, height);

        if let Some(tab) = self.tabs.get_mut(&self.active_tab_id) {
            cmds.push(tab.chat_page.set_size(width, content_h));
            tab.editor.set_size(width, 3);
        }
        tea::batch(cmds)
    }
}
