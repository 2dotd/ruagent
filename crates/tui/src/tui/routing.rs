//! Root message routing ported from `docker-agent/pkg/tui/tui.go`,
//! `dispatch.go` and `handlers.go`: input that belongs to the editor
//! (paste, clipboard results, file attachments, restored drafts), tab
//! closing, session loading and the dialogs opened from commands.

use std::sync::{Arc, RwLock};

use ruagent_runtime::session::{Session, SharedSession};

use crate::components::editor::clipboard_image::ClipboardMsg;
use crate::components::editor::Editor as _;
use crate::components::notification;
use crate::core::cmd_handler;
use crate::dialog::common::dialog::OpenDialogMsg;
use crate::dialog::{
    new_cost_dialog, new_file_picker_dialog, new_model_picker_dialog, new_session_browser_dialog,
};
use crate::messages::{
    AttachFileMsg, CloseTabMsg, ElicitationResponseMsg, InsertFileRefMsg, LoadSessionMsg,
    OpenModelPickerMsg, OpenSessionBrowserMsg, OpenURLMsg, RestorePendingMessagesMsg,
    SessionToggleChangedMsg, ShowCostDialogMsg, ToggleDiffViewMsg, ToggleSplitDiffMsg,
};
use crate::service::SessionState;
use crate::tea::{self, Cmd, Msg};

use super::model::{AppModel, FocusedPanel};

/// Result of the async store lookup behind `LoadSessionMsg`.
pub(crate) struct SessionLoadedMsg {
    session: Session,
}

impl AppModel {
    /// Handles editor-bound input and the command-opened dialogs. Returns
    /// `Err(msg)` to give the message back when it is not one of them.
    pub(crate) fn handle_routing_msg(&mut self, msg: Msg) -> Result<Cmd, Msg> {
        if msg.is::<tea::PasteMsg>() {
            // Go `case tea.PasteMsg`: dialog, then inline edit, then editor.
            if self.dialog_mgr.open() {
                return Ok(self.dialog_mgr.update(msg));
            }
            if self
                .active_tab()
                .is_some_and(|t| t.chat_page.is_inline_editing())
            {
                return Ok(self.update_active_tab(msg));
            }
            return Ok(self.update_active_editor(msg));
        }
        let msg = match msg.downcast::<ClipboardMsg>() {
            Ok(clip) => return Ok(self.route_clipboard(*clip)),
            Err(m) => m,
        };
        if let Some(insert) = msg.downcast_ref::<InsertFileRefMsg>() {
            return Ok(self.handle_insert_file_ref(&insert.file_path));
        }
        if let Some(attach) = msg.downcast_ref::<AttachFileMsg>() {
            return Ok(self.handle_attach_file(&attach.file_path));
        }
        let msg = match msg.downcast::<RestorePendingMessagesMsg>() {
            Ok(restore) => return Ok(self.restore_pending_draft(*restore)),
            Err(m) => m,
        };
        if let Some(close) = msg.downcast_ref::<CloseTabMsg>() {
            return Ok(self.close_tab(&close.session_id));
        }
        if msg.is::<ToggleSplitDiffMsg>() {
            return Ok(self.handle_toggle_split_diff());
        }
        if let Some(resp) = msg.downcast_ref::<ElicitationResponseMsg>() {
            return Ok(self.handle_elicitation_response(resp));
        }
        if let Some(open) = msg.downcast_ref::<OpenURLMsg>() {
            return Ok(self.handle_open_url(&open.url));
        }
        if msg.is::<OpenModelPickerMsg>() {
            return Ok(self.handle_open_model_picker());
        }
        if msg.is::<ShowCostDialogMsg>() {
            return Ok(self.handle_show_cost_dialog());
        }
        if msg.is::<OpenSessionBrowserMsg>() {
            return Ok(self.handle_open_session_browser());
        }
        if let Some(load) = msg.downcast_ref::<LoadSessionMsg>() {
            return Ok(self.handle_load_session(&load.session_id));
        }
        match msg.downcast::<SessionLoadedMsg>() {
            Ok(loaded) => Ok(self.handle_session_loaded(loaded.session)),
            Err(m) => Err(m),
        }
    }

    fn update_active_editor(&mut self, msg: Msg) -> Cmd {
        self.tabs
            .get_mut(&self.active_tab_id)
            .map_or_else(Cmd::none, |t| t.editor.update(msg))
    }

    /// Go `routeClipboard`: a paste belongs to the editor that started it,
    /// even after a tab switch or while a dialog is open.
    fn route_clipboard(&mut self, msg: ClipboardMsg) -> Cmd {
        let target = msg.target;
        self.tabs
            .values_mut()
            .find(|t| t.editor.instance_id == target)
            .map_or_else(Cmd::none, |t| t.editor.update(tea::msg(msg)))
    }

    /// Go `case messages.InsertFileRefMsg`.
    fn handle_insert_file_ref(&mut self, path: &str) -> Cmd {
        let Some(tab) = self.tabs.get_mut(&self.active_tab_id) else {
            return Cmd::none();
        };
        if let Err(err) = tab.editor.try_attach_file(path) {
            tracing::warn!(path, error = %err, "failed to attach file");
            return Cmd::none();
        }
        tea::batch(vec![
            notification::success_cmd(format!("File attached: {path}")),
            self.relayout_active_tab(),
        ])
    }

    /// Go `handleAttachFile`: attach directly, or open the file picker when
    /// no path was given or attaching failed.
    fn handle_attach_file(&mut self, path: &str) -> Cmd {
        let picker = || {
            cmd_handler(OpenDialogMsg {
                model: new_file_picker_dialog(path),
                originating_event: None,
            })
        };
        if path.is_empty() {
            return picker();
        }
        let Some(tab) = self.tabs.get_mut(&self.active_tab_id) else {
            return Cmd::none();
        };
        if let Err(err) = tab.editor.try_attach_file(path) {
            tracing::warn!(path, error = %err, "failed to attach file");
            return tea::batch(vec![
                notification::error_cmd(format!("Failed to attach {path}")),
                picker(),
            ]);
        }
        tea::batch(vec![
            notification::success_cmd(format!("File attached: {path}")),
            self.relayout_active_tab(),
        ])
    }

    /// Go `restorePendingDraft` for the active tab.
    fn restore_pending_draft(&mut self, msg: RestorePendingMessagesMsg) -> Cmd {
        let Some(tab) = self.tabs.get_mut(&self.active_tab_id) else {
            return Cmd::none();
        };
        let _ = tab.editor.update(tea::msg(msg));
        tea::batch(vec![
            self.set_panel_focus(FocusedPanel::Editor),
            self.relayout_active_tab(),
        ])
    }

    /// Go `handleCloseTab`: closing the last tab first spawns a replacement
    /// so the TUI never ends up without tabs.
    fn close_tab(&mut self, session_id: &str) -> Cmd {
        if !self.tabs.contains_key(session_id) {
            return Cmd::none();
        }
        let mut cmds = Vec::new();
        if self.tabs.len() <= 1 {
            let working_dir = self
                .tabs
                .get(session_id)
                .map(|t| t.working_dir.clone())
                .filter(|d| !d.is_empty())
                .or_else(|| {
                    std::env::current_dir()
                        .ok()
                        .map(|d| d.to_string_lossy().to_string())
                })
                .unwrap_or_else(|| ".".to_string());
            let before = self.tabs.len();
            cmds.push(self.handle_spawn_session(&working_dir));
            if self.tabs.len() == before {
                // No spawner: keep the only tab (the spawn already notified).
                return tea::batch(cmds);
            }
        }
        cmds.push(self.handle_close_tab(session_id));
        tea::batch(cmds)
    }

    /// Go `handleToggleSplitDiff`: flips the session toggle, persists it and
    /// re-renders the diffs.
    fn handle_toggle_split_diff(&mut self) -> Cmd {
        let Some(tab) = self.tabs.get(&self.active_tab_id) else {
            return Cmd::none();
        };
        tab.session_state.toggle_split_diff_view();
        let enabled = tab.session_state.split_diff_view();
        std::thread::spawn(move || {
            let res = ruagent_platform::userconfig::update(|cfg| {
                cfg.settings
                    .get_or_insert_with(Default::default)
                    .split_diff_view = Some(enabled);
                Ok(())
            });
            if let Err(err) = res {
                tracing::warn!(error = %err, "Failed to persist split diff setting to userconfig");
            }
        });
        tea::batch(vec![
            self.update_active_tab(tea::msg(ToggleDiffViewMsg)),
            self.update_active_tab(tea::msg(SessionToggleChangedMsg)),
        ])
    }

    /// Go `handleElicitationResponse`: resumes the blocked MCP request.
    fn handle_elicitation_response(&mut self, resp: &ElicitationResponseMsg) -> Cmd {
        let content = Some(resp.content.clone());
        if let Err(err) = self.application.resume_elicitation(
            &self.ctx(),
            resp.action,
            content,
            &resp.elicitation_id,
        ) {
            tracing::error!(action = ?resp.action, error = %err, "Failed to resume elicitation");
            return notification::error_cmd(format!("Failed to complete server request: {err}"));
        }
        Cmd::none()
    }

    /// Go `handleOpenURL` (`browser.Open` validates the scheme).
    fn handle_open_url(&mut self, url: &str) -> Cmd {
        if let Err(err) = ruagent_platform::chatgpt::open_browser(&self.ctx(), url) {
            tracing::warn!(url, error = %err, "Failed to open URL");
            return notification::error_cmd("Failed to open URL in browser");
        }
        Cmd::none()
    }

    /// Go `handleOpenModelPicker`.
    fn handle_open_model_picker(&mut self) -> Cmd {
        if !self.application.supports_model_switching() {
            return notification::info_cmd("Model switching is not supported with remote runtimes");
        }
        let models = self.application.available_models(&self.ctx());
        if models.is_empty() {
            return notification::info_cmd("No models available for selection");
        }
        cmd_handler(OpenDialogMsg {
            model: new_model_picker_dialog(models),
            originating_event: None,
        })
    }

    /// Go `handleShowCostDialog`.
    fn handle_show_cost_dialog(&mut self) -> Cmd {
        let Some(sess) = self.application.session() else {
            return Cmd::none();
        };
        cmd_handler(OpenDialogMsg {
            model: new_cost_dialog(sess),
            originating_event: None,
        })
    }

    /// Go `handleOpenSessionBrowser`; the store read runs off the update loop.
    fn handle_open_session_browser(&mut self) -> Cmd {
        let Some(store) = self.application.session_store() else {
            return notification::info_cmd("No session store configured");
        };
        let workspace_dir = self
            .active_tab()
            .map(|t| t.working_dir.clone())
            .filter(|d| !d.is_empty())
            .or_else(|| {
                std::env::current_dir()
                    .ok()
                    .map(|d| d.to_string_lossy().to_string())
            })
            .unwrap_or_default();
        Cmd::new(async move {
            let msg: Msg = match store.get_session_summaries().await {
                Err(err) => tea::msg(notification::ShowMsg {
                    text: format!("Failed to load sessions: {err}"),
                    kind: notification::Type::Error,
                }),
                Ok(sessions) if sessions.is_empty() => tea::msg(notification::ShowMsg {
                    text: ("No previous sessions found").into(),
                    kind: notification::Type::Info,
                }),
                Ok(sessions) => tea::msg(OpenDialogMsg {
                    model: new_session_browser_dialog(sessions, &workspace_dir),
                    originating_event: None,
                }),
            };
            Some(msg)
        })
    }

    /// Go `handleLoadSession` (store lookup half).
    fn handle_load_session(&mut self, session_id: &str) -> Cmd {
        let Some(store) = self.application.session_store() else {
            return notification::error_cmd("No session store configured");
        };
        // Already open in a tab: switch instead of duplicating.
        if self.tabs.contains_key(session_id) {
            return self.handle_switch_tab(&crate::messages::SwitchTabMsg {
                session_id: session_id.to_string(),
            });
        }
        let id = session_id.to_string();
        Cmd::new(async move {
            let msg: Msg = match store.get_session(&id).await {
                Ok(session) => tea::msg(SessionLoadedMsg { session }),
                Err(err) => tea::msg(notification::ShowMsg {
                    text: format!("Failed to load session: {err}"),
                    kind: notification::Type::Error,
                }),
            };
            Some(msg)
        })
    }

    /// Go `handleLoadSession` (replacement half): an empty current session is
    /// replaced in place, otherwise the session opens in a new tab.
    fn handle_session_loaded(&mut self, session: Session) -> Cmd {
        let current_empty = self.application.session().map_or(true, |s| {
            let s = s.read().unwrap();
            s.messages.is_empty() && s.title.is_empty()
        });
        let mut cmds = Vec::new();
        if !current_empty {
            let dir = if session.working_dir.is_empty() {
                self.active_tab()
                    .map(|t| t.working_dir.clone())
                    .unwrap_or_default()
            } else {
                session.working_dir.clone()
            };
            let before = self.active_tab_id.clone();
            cmds.push(self.handle_spawn_session(&dir));
            if self.active_tab_id == before {
                return tea::batch(cmds);
            }
        }
        cmds.push(self.replace_active_session(session));
        tea::batch(cmds)
    }

    /// Go `replaceActiveSession` without the workspace-runtime respawn.
    fn replace_active_session(&mut self, session: Session) -> Cmd {
        let id = self.active_tab_id.clone();
        let app = Arc::clone(&self.application);
        let shared: SharedSession = Arc::new(RwLock::new(session));
        app.replace_session(&self.ctx(), Arc::clone(&shared));
        let ss = Arc::new(SessionState::new(Some(&shared.read().unwrap())));
        let wd = {
            let guard = shared.read().unwrap();
            if guard.working_dir.is_empty() {
                self.active_tab()
                    .map(|t| t.working_dir.clone())
                    .unwrap_or_default()
            } else {
                guard.working_dir.clone()
            }
        };
        if let Some(mut old) = self.tabs.remove(&id) {
            crate::page::chat::cleanup(old.chat_page.as_mut());
            old.editor.cleanup();
        }
        let mut tab = self.build_tab(id.clone(), app, ss, wd, false);
        let init = tab.chat_page.init();
        let ed = tab.editor.init();
        self.tabs.insert(id, tab);
        self.sync_tabs_to_bar();
        tea::batch(vec![init, ed, self.relayout_active_tab()])
    }
}
