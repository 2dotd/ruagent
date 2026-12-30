//! Editor-bound and dialog-opening handlers ported from
//! `docker-agent/pkg/tui/tui.go`, `dispatch.go` and `handlers.go`: clipboard
//! routing, file attachments, restored drafts, split-diff toggle,
//! elicitation responses, URL opening, model picker and cost dialog.

use crate::components::editor::clipboard_image::ClipboardMsg;
use crate::components::editor::Editor as _;
use crate::components::notification;
use crate::core::cmd_handler;
use crate::dialog::common::dialog::OpenDialogMsg;
use crate::dialog::{new_cost_dialog, new_file_picker_dialog, new_model_picker_dialog};
use crate::messages::{
    ElicitationResponseMsg, RestorePendingMessagesMsg, SessionToggleChangedMsg, ToggleDiffViewMsg,
};
use crate::tea::{self, Cmd};

use super::model::{AppModel, FocusedPanel};

impl AppModel {
    /// Go `routeClipboard`: a paste belongs to the editor that started it,
    /// even after a tab switch or while a dialog is open.
    pub(crate) fn route_clipboard(&mut self, msg: ClipboardMsg) -> Cmd {
        let target = msg.target;
        let Some(tab_id) = self
            .tabs
            .iter()
            .find(|(_, t)| t.editor.instance_id == target)
            .map(|(id, _)| id.clone())
        else {
            return Cmd::none();
        };
        let cmd = self
            .tabs
            .get_mut(&tab_id)
            .map_or_else(Cmd::none, |t| t.editor.update(tea::msg(msg)));
        if tab_id == self.active_tab_id {
            return tea::batch(vec![cmd, self.sync_composer_height()]);
        }
        cmd
    }

    /// Go `case messages.InsertFileRefMsg`.
    pub(crate) fn handle_insert_file_ref(&mut self, path: &str) -> Cmd {
        let Some(tab) = self.tabs.get_mut(&self.active_tab_id) else {
            return Cmd::none();
        };
        if let Err(err) = tab.editor.try_attach_file(path) {
            tracing::warn!(path, error = %err, "failed to attach file");
            return Cmd::none();
        }
        tea::batch(vec![
            notification::success_cmd(format!("File attached: {path}")),
            self.sync_composer_height(),
        ])
    }

    /// Go `handleAttachFile`: attach directly, or open the file picker when
    /// no path was given or attaching failed.
    pub(crate) fn handle_attach_file(&mut self, path: &str) -> Cmd {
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
            self.sync_composer_height(),
        ])
    }

    /// Go `restorePendingDraft`: only the active tab takes focus.
    pub(crate) fn restore_pending_draft(
        &mut self,
        tab_id: &str,
        msg: RestorePendingMessagesMsg,
    ) -> Cmd {
        let Some(tab) = self.tabs.get_mut(tab_id) else {
            return Cmd::none();
        };
        let _ = tab.editor.update(tea::msg(msg));
        if tab_id != self.active_tab_id {
            return Cmd::none();
        }
        let focus = self.set_panel_focus(FocusedPanel::Editor);
        let ed = self
            .tabs
            .get_mut(tab_id)
            .map_or_else(Cmd::none, |t| t.editor.focus());
        tea::batch(vec![focus, ed, self.sync_composer_height()])
    }

    /// Go `handleToggleSplitDiff`: flips the session toggle, persists it in
    /// the background and re-renders the diffs.
    pub(crate) fn handle_toggle_split_diff(&mut self) -> Cmd {
        let Some(tab) = self.tabs.get(&self.active_tab_id) else {
            return Cmd::none();
        };
        tab.session_state.toggle_split_diff_view();
        let enabled = tab.session_state.split_diff_view();
        std::thread::spawn(move || persist_split_diff_view(enabled));
        tea::batch(vec![
            self.update_active_tab(tea::msg(ToggleDiffViewMsg)),
            self.update_active_tab(tea::msg(SessionToggleChangedMsg)),
        ])
    }

    /// Go `handleElicitationResponse`: resumes the blocked MCP request.
    pub(crate) fn handle_elicitation_response(&mut self, resp: &ElicitationResponseMsg) -> Cmd {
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
    pub(crate) fn handle_open_url(&mut self, url: &str) -> Cmd {
        if let Err(err) = ruagent_platform::chatgpt::open_browser(&self.ctx(), url) {
            tracing::warn!(url, error = %err, "Failed to open URL");
            return notification::error_cmd("Failed to open URL in browser");
        }
        Cmd::none()
    }

    /// Go `handleOpenModelPicker`.
    pub(crate) fn handle_open_model_picker(&mut self) -> Cmd {
        let start = std::time::Instant::now();
        if !self.application.supports_model_switching() {
            return notification::info_cmd("Model switching is not supported with remote runtimes");
        }
        let models = self.application.available_models(&self.ctx());
        tracing::debug!(duration = ?start.elapsed(), models = models.len(), "TUI model picker available models loaded");
        if models.is_empty() {
            return notification::info_cmd("No models available for selection");
        }
        cmd_handler(OpenDialogMsg {
            model: new_model_picker_dialog(models),
            originating_event: None,
        })
    }

    /// Go `handleShowCostDialog`.
    pub(crate) fn handle_show_cost_dialog(&mut self) -> Cmd {
        let Some(sess) = self.application.session() else {
            return Cmd::none();
        };
        cmd_handler(OpenDialogMsg {
            model: new_cost_dialog(sess),
            originating_event: None,
        })
    }
}

/// Go `persistSplitDiffView`: losing the persistence is non-fatal.
fn persist_split_diff_view(enabled: bool) {
    let res = ruagent_platform::userconfig::update(|cfg| {
        cfg.settings
            .get_or_insert_with(Default::default)
            .split_diff_view = Some(enabled);
        Ok(())
    });
    if let Err(err) = res {
        tracing::warn!(error = %err, "Failed to persist split diff setting to userconfig");
    }
}
