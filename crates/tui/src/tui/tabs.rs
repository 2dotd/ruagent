//! Port of `docker-agent/pkg/tui/tui.go` & `tabs.go` tab-management helpers.

use std::sync::Arc;

use tokio_util::sync::CancellationToken;

use crate::commands::defaults::build_command_categories;
use crate::components::editor::completions::file::NewFileCompletionAt;
use crate::components::editor::completions::Completion;
use crate::components::editor::{
    new as new_editor, with_completions, with_history, with_working_dir, Editor as _, EditorModel,
    EditorOption,
};
use crate::messages::SwitchTabMsg;
use crate::page::chat::{self, Page};
use crate::service::supervisor::CleanupFn;
use crate::service::{tabstate, SessionState};
use crate::tea::{self, Cmd};

use super::app::{CommandSourceBox, TuiApp};
use super::model::AppModel;

/// Per-tab UI state keyed by runtime tab ID (`tabModel`).
pub(crate) struct TabModel {
    #[allow(dead_code)]
    pub(crate) id: String,
    pub(crate) app: Arc<dyn TuiApp>,
    pub(crate) state: Option<Arc<tabstate::State>>,
    pub(crate) chat_page: Box<dyn Page>,
    pub(crate) editor: EditorModel,
    pub(crate) session_state: Arc<SessionState>,
    pub(crate) working_dir: String,
    pub(crate) needs_init: bool,
}

impl AppModel {
    pub(crate) fn editor_opts(
        &self,
        app: &Arc<dyn TuiApp>,
        working_dir: &str,
    ) -> Vec<EditorOption> {
        let mut opts = Vec::new();
        if let Some(h) = &self.history {
            opts.push(with_history(h.clone()));
        }
        if !working_dir.is_empty() {
            opts.push(with_working_dir(working_dir));
        }
        let cats = build_command_categories(
            &self.ctx(),
            Arc::new(CommandSourceBox(Arc::clone(app).as_command_source())),
        );
        let completions: Vec<Arc<dyn Completion>> = vec![
            Arc::new(crate::components::editor::completions::command::CommandCompletion::new(cats)),
            NewFileCompletionAt(CancellationToken::new(), working_dir),
        ];
        opts.push(with_completions(completions));
        opts
    }

    pub(crate) fn build_tab(
        &self,
        tab_id: String,
        app: Arc<dyn TuiApp>,
        session_state: Arc<SessionState>,
        working_dir: String,
        needs_init: bool,
    ) -> TabModel {
        let mut chat_page = chat::new(
            Arc::clone(&self.ar),
            &self.ctx(),
            Some(Arc::clone(&app).as_chat_app()),
            Arc::clone(&session_state),
            self.chat_page_opts(app.as_ref()),
        );
        chat_page.set_routing_id(tab_id.clone());
        let editor = new_editor(self.editor_opts(&app, &working_dir));
        let state = self
            .supervisor
            .get_runner(&tab_id)
            .map(|r| Arc::clone(&r.lock().unwrap().state));
        TabModel {
            id: tab_id,
            app,
            state,
            chat_page,
            editor,
            session_state,
            working_dir,
            needs_init,
        }
    }

    pub(crate) fn sync_tabs_to_bar(&mut self) {
        let (infos, active_idx) = self.supervisor.get_tabs();
        self.tab_bar.set_tabs(infos, active_idx);
        self.status_bar
            .set_show_new_tab(self.supervisor.spawner().is_some());
    }

    pub(crate) fn handle_switch_tab(&mut self, msg: &SwitchTabMsg) -> Cmd {
        if msg.session_id == self.active_tab_id() {
            return Cmd::none();
        }
        if !self.tabs.contains_key(&msg.session_id) {
            return Cmd::none();
        }
        let _ = self.supervisor.switch_to(&msg.session_id);
        self.active_tab_id = msg.session_id.clone();

        let mut cmds = Vec::new();
        if let Some(tab) = self.tabs.get_mut(&self.active_tab_id) {
            if tab.needs_init {
                tab.needs_init = false;
                cmds.push(tab.chat_page.init());
                cmds.push(tab.editor.init());
                cmds.push(chat::watch_git_branch(tab.chat_page.as_mut()));
            }
            let app = Arc::clone(&tab.app);
            self.application = app;
        }
        self.sync_tabs_to_bar();
        self.sync_context_bar();
        cmds.push(self.relayout_active_tab());
        tea::batch(cmds)
    }

    pub(crate) fn handle_spawn_session(&mut self, working_dir: &str) -> Cmd {
        let dir = if working_dir.is_empty() {
            if !self.default_new_session_dir.is_empty() {
                self.default_new_session_dir.clone()
            } else {
                self.active_tab()
                    .map(|t| t.working_dir.clone())
                    .unwrap_or_default()
            }
        } else {
            working_dir.to_string()
        };

        let Ok(tab_id) = self.supervisor.spawn_session(&dir) else {
            return crate::components::notification::warning_cmd(
                "New session spawning is not configured.",
            );
        };
        let app = Arc::clone(&self.application);
        let ss = Arc::new(SessionState::new(
            app.session().as_ref().map(|s| s.read().unwrap()).as_deref(),
        ));
        let tab = self.build_tab(tab_id.clone(), app, ss, dir, true);
        self.tabs.insert(tab_id.clone(), tab);
        self.sync_tabs_to_bar();
        self.handle_switch_tab(&SwitchTabMsg { session_id: tab_id })
    }

    #[allow(dead_code)]
    pub(crate) fn handle_close_tab(&mut self, session_id: &str) -> Cmd {
        if self.tabs.len() <= 1 {
            return Cmd::none();
        }
        let next_active = self.supervisor.close_session(session_id);
        if let Some(mut tab) = self.tabs.remove(session_id) {
            chat::cleanup(tab.chat_page.as_mut());
            tab.editor.cleanup();
        }
        if !next_active.is_empty() {
            self.active_tab_id = next_active;
            if let Some(tab) = self.tabs.get(&self.active_tab_id) {
                self.application = Arc::clone(&tab.app);
            }
        }
        self.sync_tabs_to_bar();
        self.relayout_active_tab()
    }

    pub(crate) fn handle_reorder_tab(&mut self, from_idx: usize, to_idx: usize) -> Cmd {
        self.supervisor.reorder_tab(from_idx, to_idx);
        self.sync_tabs_to_bar();
        Cmd::none()
    }

    pub(crate) fn cleanup_all_tabs(&mut self, cleanup: Option<CleanupFn>) {
        let keys: Vec<String> = self.tabs.keys().cloned().collect();
        for k in keys {
            if let Some(mut tab) = self.tabs.remove(&k) {
                chat::cleanup(tab.chat_page.as_mut());
                tab.editor.cleanup();
            }
        }
        self.supervisor.shutdown();
        if let Some(cb) = cleanup {
            cb();
        }
    }
}
