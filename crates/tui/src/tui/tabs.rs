//! Port of `docker-agent/pkg/tui/tabs.go` plus the tab/session lifecycle of
//! `tui.go` (`initSessionComponents`, `handleSwitchTab`, `handleCloseTab`,
//! `handleLoadSession`, `replaceActiveSession`, `handleClearSession`,
//! `handleNewSession`, `handleSpawnSession`, `openWorkingDirPicker`).

use std::future::Future;
use std::sync::{Arc, Mutex, OnceLock, RwLock};

use tokio_util::sync::CancellationToken;

use ruagent_runtime::session::{Session, SharedSession};
use ruagent_support::programstatus;

use crate::components::completion::CloseMsg as CompletionCloseMsg;
use crate::components::editor::completions::file::NewFileCompletionAt;
use crate::components::editor::completions::Completion;
use crate::components::editor::{
    new as new_editor, with_completions, with_history, with_working_dir, Editor as _, EditorModel,
    EditorOption,
};
use crate::components::notification;
use crate::core::cmd_handler;
use crate::core::layout::Model as _;
use crate::dialog::common::dialog::{CloseAllDialogsMsg, OpenDialogMsg};
use crate::dialog::{
    new_session_browser_dialog, new_with_animation, new_working_dir_picker_dialog,
};
use crate::messages::ReorderTabMsg;
use crate::page::chat::{self, Page, SidebarSettings};
use crate::service::{tabstate, SessionState};
use crate::tea::{self, Cmd, Msg};

use super::app::TuiApp;
use super::attention::ParkedAttention;
use super::model::{AppModel, FocusedPanel};

/// Per-tab UI state keyed by runtime tab ID, not the session-store ID
/// (`tabModel`).
pub(crate) struct TabModel {
    #[allow(dead_code)]
    pub(crate) id: String,
    pub(crate) app: Arc<dyn TuiApp>,
    pub(crate) state: Option<Arc<tabstate::State>>,
    pub(crate) program_status: Arc<Mutex<programstatus::Session>>,
    pub(crate) chat_page: Box<dyn Page>,
    pub(crate) editor: EditorModel,
    pub(crate) session_state: Arc<SessionState>,
    pub(crate) working_dir: String,
    pub(crate) needs_init: bool,
    /// Set until the saved conversation is loaded on first activation.
    pub(crate) pending_restore: Option<String>,
    pub(crate) pending_usage: Option<Msg>,
    pub(crate) pending_startup: Option<Msg>,
    pub(crate) pending_sidebar_collapsed: Option<bool>,
    /// Every parked prompt keeps its unfinished input.
    pub(crate) attention_dialogs: Vec<ParkedAttention>,
}

/// Session-store calls are async; the TUI update loop is synchronous, so
/// they run to completion on a dedicated runtime (callable from any thread).
pub(crate) fn block_on<F>(fut: F) -> F::Output
where
    F: Future + Send,
    F::Output: Send,
{
    static RT: OnceLock<tokio::runtime::Runtime> = OnceLock::new();
    let rt = RT.get_or_init(|| {
        tokio::runtime::Builder::new_multi_thread()
            .worker_threads(1)
            .enable_all()
            .build()
            .expect("tab store runtime")
    });
    std::thread::scope(|s| s.spawn(|| rt.block_on(fut)).join()).expect("store task panicked")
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
        let completions: Vec<Arc<dyn Completion>> = vec![
            Arc::new(
                crate::components::editor::completions::command::CommandCompletion::new(
                    self.command_categories(),
                ),
            ),
            NewFileCompletionAt(CancellationToken::new(), working_dir),
        ];
        opts.push(with_completions(completions));
        // Read-only sessions are refused by the chat page (Go also passes
        // editor.WithReadOnly; the Rust editor has no read-only mode).
        let _ = app.is_read_only();
        opts
    }

    /// Builds a tab's chat page and editor (Go `initSessionComponents` body
    /// and `restoreInstanceTabs`).
    pub(crate) fn build_tab(
        &self,
        tab_id: String,
        app: Arc<dyn TuiApp>,
        session_state: Arc<SessionState>,
        working_dir: String,
        needs_init: bool,
    ) -> TabModel {
        let state = self
            .supervisor
            .get_runner(&tab_id)
            .map(|r| Arc::clone(&r.lock().unwrap().state));
        let program_status = Arc::new(Mutex::new(programstatus::Session::new()));
        let mut opts = self.chat_page_opts(app.as_ref());
        opts.push(self.run_lifecycle_option(Arc::clone(&program_status), state.clone()));
        let mut chat_page = chat::new(
            Arc::clone(&self.ar),
            &self.ctx(),
            Some(Arc::clone(&app).as_chat_app()),
            Arc::clone(&session_state),
            opts,
        );
        let _ = chat_page.update_effects(tea::msg(self.plan_sidebar_data.clone()));
        chat_page.set_routing_id(tab_id.clone());
        let _ = chat_page.set_compact_work_log(self.compact_work_log);
        chat_page.set_visible_replies(self.visible_replies);
        let editor = new_editor(self.editor_opts(&app, &working_dir));
        TabModel {
            id: tab_id,
            app,
            state,
            program_status,
            chat_page,
            editor,
            session_state,
            working_dir,
            needs_init,
            pending_restore: None,
            pending_usage: None,
            pending_startup: None,
            pending_sidebar_collapsed: None,
            attention_dialogs: Vec::new(),
        }
    }

    /// The application behind a runner (spawned tabs get their own).
    pub(crate) fn runner_app(&self, tab_id: &str) -> Arc<dyn TuiApp> {
        self.supervisor
            .get_runner(tab_id)
            .and_then(|r| r.lock().unwrap().app.clone())
            .and_then(|h| h.as_tui_app())
            .or_else(|| self.tabs.get(tab_id).map(|t| Arc::clone(&t.app)))
            .unwrap_or_else(|| Arc::clone(&self.application))
    }

    /// Go `persistTabsEnabled`: resumed instances and explicit `--session`
    /// runs leave the shared restore_tabs layout untouched.
    pub(crate) fn persist_tabs_enabled(&self) -> bool {
        self.tui_store.is_some() && !self.isolate_tab_state && !self.explicit_session
    }

    /// Go `persistActiveTab`.
    pub(crate) fn persist_active_tab(&self, persisted_id: &str) {
        if !self.persist_tabs_enabled() {
            return;
        }
        if let Some(ts) = &self.tui_store {
            if let Err(err) = ts.set_active_tab(persisted_id) {
                tracing::warn!(error = %err, "Failed to set active tab");
            }
        }
    }

    /// Go `persistFreshTab`.
    pub(crate) fn persist_fresh_tab(&self, session_id: &str, working_dir: &str) {
        if !self.persist_tabs_enabled() {
            return;
        }
        let Some(ts) = &self.tui_store else {
            return;
        };
        if let Err(err) = ts.clear_tabs() {
            tracing::warn!(error = %err, "Failed to clear tabs");
        }
        if let Err(err) = ts.add_tab(session_id, working_dir) {
            tracing::warn!(error = %err, "Failed to persist initial tab");
        }
        if let Err(err) = ts.set_active_tab(session_id) {
            tracing::warn!(error = %err, "Failed to set active tab");
        }
    }

    /// Go `clearFailedRestoreTab`.
    pub(crate) fn clear_failed_restore_tab(
        &self,
        tab_id: &str,
        old_session_id: &str,
        fallback_id: &str,
    ) {
        self.supervisor.set_runner_title(tab_id, "");
        if self.persist_tabs_enabled() {
            if let Some(ts) = &self.tui_store {
                if let Err(err) = ts.update_tab_session_id(old_session_id, fallback_id) {
                    tracing::warn!(error = %err, "Failed to update fallback tab session ID");
                }
            }
        }
    }

    /// Go `restoreTabs`: restores persisted tabs lazily, or persists the
    /// initial session as the sole tab.
    pub(crate) fn restore_tabs(&mut self, initial_tab_id: &str, initial_working_dir: &str) {
        if self.tui_store.is_none() || self.explicit_session || self.isolate_tab_state {
            return;
        }
        let ts = Arc::clone(self.tui_store.as_ref().expect("checked"));
        let (saved_tabs, saved_active) = if ruagent_platform::userconfig::get().get_restore_tabs() {
            ts.get_tabs().unwrap_or_default()
        } else {
            (Vec::new(), String::new())
        };
        if saved_tabs.is_empty() {
            self.persist_fresh_tab(initial_tab_id, initial_working_dir);
            return;
        }
        let store = self.application.session_store();
        let mut restored_first = false;
        for saved in saved_tabs {
            let mut title = String::new();
            if let (Some(store), false) = (&store, saved.session_id.is_empty()) {
                match block_on(store.get_session(&saved.session_id)) {
                    Ok(s) => title = s.title,
                    Err(err) => {
                        tracing::warn!(session_id = %saved.session_id, error = %err, "Saved session no longer exists, removing stale tab");
                        let _ = ts.remove_tab(&saved.session_id);
                        continue;
                    }
                }
            }
            let runtime_id = if !restored_first {
                restored_first = true;
                initial_tab_id.to_string()
            } else {
                let Some(spawner) = self.supervisor.spawner().cloned() else {
                    let _ = ts.remove_tab(&saved.session_id);
                    continue;
                };
                match spawner(&saved.working_dir) {
                    Ok((handle, info, cleanup)) => {
                        let app = Arc::clone(&handle)
                            .as_tui_app()
                            .unwrap_or_else(|| Arc::clone(&self.application));
                        let id = self.supervisor.add_session(
                            Some(handle),
                            info,
                            &saved.working_dir,
                            cleanup,
                        );
                        let ss = Arc::new(SessionState::new(
                            app.session().as_ref().map(|s| s.read().unwrap()).as_deref(),
                        ));
                        let tm =
                            self.build_tab(id.clone(), app, ss, saved.working_dir.clone(), true);
                        self.tabs.insert(id.clone(), tm);
                        id
                    }
                    Err(err) => {
                        tracing::warn!(working_dir = %saved.working_dir, error = %err, "Failed to restore tab");
                        let _ = ts.remove_tab(&saved.session_id);
                        continue;
                    }
                }
            };
            if let Some(tab) = self.tabs.get_mut(&runtime_id) {
                tab.pending_restore = Some(saved.session_id.clone());
                if saved.sidebar_collapsed {
                    tab.pending_sidebar_collapsed = Some(true);
                }
            }
            if saved.session_id == saved_active {
                if runtime_id == initial_tab_id {
                    let _ = ts.set_active_tab(&saved.session_id);
                } else {
                    self.pending_active_tab = runtime_id.clone();
                }
            }
            if !title.is_empty() {
                self.supervisor.set_runner_title(&runtime_id, &title);
            }
        }
        if !restored_first {
            self.persist_fresh_tab(initial_tab_id, initial_working_dir);
        }
    }

    /// Go `persistedSessionID`.
    pub(crate) fn persisted_session_id(&self, tab_id: &str) -> String {
        if let Some(p) = self
            .tabs
            .get(tab_id)
            .and_then(|t| t.pending_restore.clone())
        {
            return p;
        }
        if let Some(tab) = self.tabs.get(tab_id) {
            if let Some(s) = tab.app.session() {
                return s.read().unwrap().id.clone();
            }
        }
        tab_id.to_string()
    }

    /// Go `findTabByPersistedID`.
    pub(crate) fn find_tab_by_persisted_id(&self, persisted_id: &str) -> String {
        for (id, tab) in &self.tabs {
            if tab.pending_restore.as_deref() == Some(persisted_id) {
                return id.clone();
            }
        }
        let (tabs, _) = self.supervisor.get_tabs();
        for info in tabs {
            if let Some(tab) = self.tabs.get(&info.session_id) {
                if tab.pending_restore.is_none()
                    && tab
                        .app
                        .session()
                        .is_some_and(|s| s.read().unwrap().id == persisted_id)
                {
                    return info.session_id;
                }
            }
        }
        String::new()
    }

    /// Go `bindTabSession`: keeps subscription status aligned with the
    /// conversation loaded in the tab.
    pub(crate) fn bind_tab_session(&mut self, tab_id: &str, session_id: &str) {
        if let Some(tab) = self.tabs.get_mut(tab_id) {
            if let Some(state) = &tab.state {
                if state.session_id() != session_id {
                    state.replace_session(session_id);
                    tab.attention_dialogs.clear();
                }
            }
        }
    }

    /// Go `dismissCompletions`: the popup is shared by all tabs.
    pub(crate) fn dismiss_completions(&mut self) {
        if let Some(tab) = self.tabs.get_mut(&self.active_tab_id) {
            let _ = tab.editor.update(tea::msg(CompletionCloseMsg::default()));
        }
        let _ = self
            .completions
            .update(tea::msg(CompletionCloseMsg::default()));
    }

    /// Go `initSessionComponents`: new chat page, session state and editor
    /// for `app`, then activates the owning tab.
    pub(crate) fn init_session_components(
        &mut self,
        tab_id: &str,
        app: Arc<dyn TuiApp>,
        sess: &SharedSession,
    ) {
        self.dismiss_completions();
        self.reset_resize_grips();
        self.cancel_sidebar_plan_edit();
        let working_dir = {
            let s = sess.read().unwrap();
            if s.working_dir.is_empty() {
                self.tabs
                    .get(tab_id)
                    .map(|t| t.working_dir.clone())
                    .unwrap_or_default()
            } else {
                s.working_dir.clone()
            }
        };
        let old = self.tabs.remove(tab_id);
        let (pending_sidebar, pending_restore) = old.as_ref().map_or((None, None), |t| {
            (t.pending_sidebar_collapsed, t.pending_restore.clone())
        });
        if let Some(mut old) = old {
            old.pending_startup = None;
            chat::cleanup(old.chat_page.as_mut());
            old.editor.cleanup();
            if let Some(state) = &old.state {
                state.clear_attention();
            }
        }
        let ss = Arc::new(SessionState::new(Some(&sess.read().unwrap())));
        ss.set_current_agent_name(sess.read().unwrap().agent_name.clone());
        let mut tab = self.build_tab(tab_id.to_string(), Arc::clone(&app), ss, working_dir, false);
        tab.pending_sidebar_collapsed = pending_sidebar;
        tab.pending_restore = pending_restore;
        self.tabs.insert(tab_id.to_string(), tab);
        self.reset_composer_height();
        self.application = app;
        self.active_tab_id = tab_id.to_string();
    }

    /// Go `initAndFocusComponents`.
    pub(crate) fn init_and_focus_components(&mut self) -> Cmd {
        self.reapply_keyboard_enhancements();
        let Some(tab) = self.tabs.get_mut(&self.active_tab_id) else {
            return Cmd::none();
        };
        let init = tab.chat_page.init();
        let git = chat::watch_git_branch(tab.chat_page.as_mut());
        let ed_init = tab.editor.init();
        let focus = tab.editor.focus();
        tea::batch(vec![
            init,
            git,
            ed_init,
            focus,
            self.resize_all(),
            self.refresh_plan_sidebar_cmd(),
        ])
    }

    /// Go `reapplyKeyboardEnhancements`: new pages and editors learn the
    /// terminal's key disambiguation support.
    pub(crate) fn reapply_keyboard_enhancements(&mut self) {
        let Some(ke) = self.keyboard_enhancements else {
            return;
        };
        if let Some(tab) = self.tabs.get_mut(&self.active_tab_id) {
            let _ = tab.chat_page.update_effects(tea::msg(ke));
            let _ = tab.editor.update(tea::msg(ke));
        }
    }

    /// Go `resetDialogManager`: a queued close-all would target the
    /// replacement stack.
    pub(crate) fn reset_dialog_manager(&mut self) {
        let _ = self.dialog_mgr.update(tea::msg(CloseAllDialogsMsg));
        self.dialog_mgr = new_with_animation(Arc::clone(&self.ar));
        let _ = self.dialog_mgr.set_size(self.width, self.height);
    }

    /// Go `handleSwitchTab`: pages and editors are preserved across switches
    /// so in-flight streaming and drafts survive.
    pub(crate) fn handle_switch_tab_id(&mut self, session_id: &str) -> Cmd {
        let outgoing_id = self.active_tab_id.clone();
        if self.supervisor.switch_to(session_id).is_none() {
            return notification::error_cmd("Session not found");
        }
        self.sync_tabs();
        self.cancel_sidebar_plan_edit();
        if outgoing_id != session_id {
            self.reset_resize_grips();
            self.reset_composer_height();
            if let Some(out) = self.tabs.get_mut(&outgoing_id) {
                chat::cancel_startup_banner(out.chat_page.as_mut());
            }
            self.park_attention(&outgoing_id);
        }
        if let Some(out) = self.tabs.get_mut(&outgoing_id) {
            out.editor.banner_mut().set_focused(false);
            out.editor.blur();
        }
        if self.focused_panel == FocusedPanel::Attachments {
            self.focused_panel = FocusedPanel::Editor;
            self.status_bar.invalidate_cache();
        }

        if !self.tabs.contains_key(session_id) {
            let app = self.runner_app(session_id);
            let ss = Arc::new(SessionState::new(
                app.session().as_ref().map(|s| s.read().unwrap()).as_deref(),
            ));
            let wd = self
                .supervisor
                .get_runner(session_id)
                .map(|r| r.lock().unwrap().working_dir.clone())
                .unwrap_or_default();
            let tab = self.build_tab(session_id.to_string(), app, ss, wd, true);
            self.tabs.insert(session_id.to_string(), tab);
        }

        // A pending restore loads through replaceActiveSession, like /sessions.
        let pending = self
            .tabs
            .get_mut(session_id)
            .and_then(|t| t.pending_restore.take());
        if let Some(old_session_id) = pending {
            self.active_tab_id = session_id.to_string();
            self.application = self.runner_app(session_id);
            if let Some(store) = self.application.session_store() {
                if let Ok(sess) = block_on(store.get_session(&old_session_id)) {
                    let loaded_id = sess.id.clone();
                    let wd = sess.working_dir.clone();
                    let cmd = self.replace_active_session(sess);
                    let current = self
                        .application
                        .session()
                        .map(|s| s.read().unwrap().id.clone())
                        .unwrap_or_default();
                    if current != loaded_id {
                        self.clear_failed_restore_tab(session_id, &old_session_id, &current);
                        if self.supervisor.switch_to(&outgoing_id).is_some()
                            && self.tabs.contains_key(&outgoing_id)
                        {
                            self.active_tab_id = outgoing_id.clone();
                            self.application = self.runner_app(&outgoing_id);
                        }
                        self.sync_tabs();
                        let focus = self
                            .tabs
                            .get_mut(&outgoing_id)
                            .map_or_else(Cmd::none, |t| t.editor.focus());
                        return tea::batch(vec![
                            cmd,
                            focus,
                            self.replay_pending_event(&outgoing_id),
                        ]);
                    }
                    self.persist_active_tab(&loaded_id);
                    if self.persist_tabs_enabled() && !wd.is_empty() {
                        if let Some(ts) = &self.tui_store {
                            if let Err(err) = ts.update_tab_working_dir(&old_session_id, &wd) {
                                tracing::warn!(error = %err, "Failed to update persisted working dir");
                            }
                        }
                    }
                    return tea::batch(vec![cmd, self.apply_sidebar_collapsed(session_id)]);
                }
            }
            // Fall through to a normal switch if the session could not load.
        }

        if self.active_tab_id != session_id {
            self.dismiss_completions();
        }
        self.active_tab_id = session_id.to_string();
        self.application = self.runner_app(session_id);
        if !self.ready {
            self.startup_context_page = Some(self.active_tab_id.clone());
        }
        self.reapply_keyboard_enhancements();
        self.persist_active_tab(&self.persisted_session_id(session_id));

        let mut cmds = Vec::new();
        let lean = self.lean_mode;
        if let Some(tab) = self.tabs.get_mut(session_id) {
            let working = tab.chat_page.is_working();
            tab.editor.set_working(working);
            if tab.needs_init {
                tab.needs_init = false;
                cmds.push(tab.chat_page.init());
                cmds.push(chat::watch_git_branch(tab.chat_page.as_mut()));
                cmds.push(tab.editor.init());
            }
        }
        self.working_spinner.stop();
        self.working_spinner = super::lifecycle::new_working_spinner(&self.ar);
        if let Some(usage) = self
            .tabs
            .get_mut(session_id)
            .and_then(|t| t.pending_usage.take())
        {
            cmds.push(self.update_active_tab(usage));
        }
        cmds.push(self.apply_sidebar_collapsed(session_id));
        cmds.push(self.resize_all());
        if let Some(tab) = self.tabs.get_mut(session_id) {
            cmds.push(tab.chat_page.scroll_to_bottom());
            cmds.push(tab.editor.focus());
        }
        if lean && self.active_tab().is_some_and(|t| t.chat_page.is_working()) {
            cmds.push(crate::core::layout::Model::init(&mut self.working_spinner));
        }
        cmds.push(self.replay_pending_event(session_id));
        if let Some(startup) = self
            .tabs
            .get_mut(session_id)
            .and_then(|t| t.pending_startup.take())
        {
            cmds.push(Cmd::new(async move { Some(startup) }));
        }
        cmds.push(self.refresh_plan_sidebar_cmd());
        self.sync_context_bar();
        tea::batch(cmds)
    }

    /// Go `applySidebarCollapsed`: consumes the persisted collapsed state.
    pub(crate) fn apply_sidebar_collapsed(&mut self, tab_id: &str) -> Cmd {
        let Some(collapsed) = self
            .tabs
            .get_mut(tab_id)
            .and_then(|t| t.pending_sidebar_collapsed.take())
        else {
            return Cmd::none();
        };
        if let Some(tab) = self.tabs.get_mut(&self.active_tab_id) {
            tab.chat_page.set_sidebar_settings(SidebarSettings {
                collapsed,
                ..Default::default()
            });
        }
        self.resize_all()
    }

    /// Go `handleNewSession`: an explicit directory wins over the default.
    pub(crate) fn handle_new_session(&mut self, requested: &str) -> Cmd {
        let requested = requested.trim();
        if requested.is_empty() {
            return self.handle_spawn_session("");
        }
        match self.resolve_new_session_dir(requested) {
            Ok(dir) => self.handle_spawn_session(&dir),
            Err(err) => notification::error_cmd(format!("Cannot start a new session: {err}")),
        }
    }

    /// Go `resolveNewSessionDir`: `~` and env vars expand; a relative path
    /// resolves against the active session's working directory.
    pub(crate) fn resolve_new_session_dir(&self, requested: &str) -> Result<String, String> {
        let dir = ruagent_support::path::expand_path(requested);
        if dir.is_empty() {
            return Err(format!("{requested:?} expands to an empty path"));
        }
        let mut path = std::path::PathBuf::from(&dir);
        if !path.is_absolute() {
            let base = self
                .supervisor
                .get_runner(&self.supervisor.active_id())
                .map(|r| r.lock().unwrap().working_dir.clone())
                .unwrap_or_default();
            path = std::path::Path::new(&base).join(path);
        }
        let abs = if path.is_absolute() {
            path
        } else {
            std::env::current_dir()
                .map_err(|e| e.to_string())?
                .join(path)
        };
        let abs_s = abs.to_string_lossy().to_string();
        match std::fs::metadata(&abs) {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                Err(format!("{abs_s} does not exist"))
            }
            Err(e) => Err(e.to_string()),
            Ok(m) if !m.is_dir() => Err(format!("{abs_s} is not a directory")),
            Ok(_) => Ok(abs_s),
        }
    }

    /// Go `handleSpawnSession`: a generic request inherits `--working-dir`,
    /// otherwise the picker asks.
    pub(crate) fn handle_spawn_session(&mut self, working_dir: &str) -> Cmd {
        let mut dir = working_dir.to_string();
        if dir.is_empty() {
            dir = self.default_new_session_dir.clone();
        }
        if dir.is_empty() {
            return self.open_working_dir_picker();
        }
        let tab_id = match self.supervisor.spawn_session(&dir) {
            Ok(id) => id,
            Err(err) => return notification::error_cmd(format!("Failed to spawn session: {err}")),
        };
        if self.persist_tabs_enabled() {
            if let Some(ts) = &self.tui_store {
                if let Err(err) = ts.add_tab(&tab_id, &dir) {
                    tracing::warn!(error = %err, "Failed to persist new tab");
                }
            }
        }
        let app = self.runner_app(&tab_id);
        let ss = Arc::new(SessionState::new(
            app.session().as_ref().map(|s| s.read().unwrap()).as_deref(),
        ));
        let tab = self.build_tab(tab_id.clone(), app, ss, dir, true);
        self.tabs.insert(tab_id.clone(), tab);
        self.handle_switch_tab_id(&tab_id)
    }

    /// Go `openWorkingDirPicker`.
    pub(crate) fn open_working_dir_picker(&mut self) -> Cmd {
        let (recent, favorite) = self
            .tui_store
            .as_ref()
            .map_or((Vec::new(), Vec::new()), |ts| {
                (
                    ts.get_recent_dirs(10).unwrap_or_default(),
                    ts.get_favorite_dirs().unwrap_or_default(),
                )
            });
        let session_wd = self
            .supervisor
            .get_runner(&self.supervisor.active_id())
            .map(|r| r.lock().unwrap().working_dir.clone())
            .unwrap_or_default();
        cmd_handler(OpenDialogMsg {
            model: new_working_dir_picker_dialog(
                recent,
                favorite,
                self.tui_store.clone(),
                &session_wd,
            ),
            originating_event: None,
        })
    }

    /// Go `handleReorderTab`.
    pub(crate) fn handle_reorder_tab(&mut self, msg: &ReorderTabMsg) -> Cmd {
        self.supervisor.reorder_tab(msg.from_idx, msg.to_idx);
        if self.persist_tabs_enabled() {
            let (tabs, _) = self.supervisor.get_tabs();
            let ids: Vec<String> = tabs
                .iter()
                .map(|t| self.persisted_session_id(&t.session_id))
                .collect();
            if let Some(ts) = &self.tui_store {
                if let Err(err) = ts.reorder_tab(&ids) {
                    tracing::warn!(error = %err, "Failed to persist tab reorder");
                }
            }
        }
        self.sync_tabs();
        Cmd::none()
    }

    /// Go `handleCloseTab`: closing the last tab first spawns a replacement
    /// so a failed spawn never leaves the TUI without tabs.
    pub(crate) fn handle_close_tab(&mut self, session_id: &str) -> Cmd {
        let mut replacement_id = String::new();
        if self.supervisor.count() <= 1 {
            if self.supervisor.spawner().is_none() {
                return Cmd::none();
            }
            let closed_wd = self
                .supervisor
                .get_runner(session_id)
                .map(|r| r.lock().unwrap().working_dir.clone())
                .unwrap_or_default();
            let wd = if closed_wd.is_empty() {
                std::env::current_dir()
                    .ok()
                    .map(|d| d.to_string_lossy().to_string())
                    .filter(|d| !d.is_empty())
                    .unwrap_or_else(|| ".".to_string())
            } else {
                closed_wd
            };
            let new_id = match self.supervisor.spawn_session(&wd) {
                Ok(id) => id,
                Err(err) => {
                    return notification::error_cmd(format!("Failed to spawn session: {err}"))
                }
            };
            if self.persist_tabs_enabled() {
                if let Some(ts) = &self.tui_store {
                    if let Err(err) = ts.add_tab(&new_id, &wd) {
                        tracing::warn!(error = %err, "Failed to persist new tab");
                    }
                }
            }
            let app = self.runner_app(&new_id);
            let ss = Arc::new(SessionState::new(
                app.session().as_ref().map(|s| s.read().unwrap()).as_deref(),
            ));
            let tab = self.build_tab(new_id.clone(), app, ss, wd, true);
            self.tabs.insert(new_id.clone(), tab);
            replacement_id = new_id;
        }

        let was_active = session_id == self.supervisor.active_id();
        if was_active {
            self.cancel_sidebar_plan_edit();
        }
        let persisted_id = self.persisted_session_id(session_id);
        if was_active {
            self.retire_attention(session_id);
        }
        let mut next_active = self.supervisor.close_session(session_id);
        if !replacement_id.is_empty() {
            next_active = replacement_id.clone();
        }
        if let Some(mut tab) = self.tabs.remove(session_id) {
            chat::cleanup(tab.chat_page.as_mut());
            tab.editor.cleanup();
        }
        let mut cmds = Vec::new();
        if self.persist_tabs_enabled() {
            if let Some(ts) = &self.tui_store {
                if let Err(err) = ts.remove_tab(&persisted_id) {
                    tracing::error!(error = %err, "Failed to remove tab from store");
                    cmds.push(notification::error_cmd(format!(
                        "Failed to remove tab from tui state db: {err}"
                    )));
                }
            }
        }
        if (was_active || !replacement_id.is_empty()) && !next_active.is_empty() {
            cmds.push(self.handle_switch_tab_id(&next_active));
            return tea::batch(cmds);
        }
        cmds.push(self.refresh_tabs());
        tea::batch(cmds)
    }

    /// Go `handleClearSession`: a fresh session in the same working dir.
    pub(crate) fn handle_clear_session(&mut self) -> Cmd {
        let active_id = self.active_tab_id.clone();
        let old_persisted = self.persisted_session_id(&active_id);
        if let Some(tab) = self.tabs.get_mut(&active_id) {
            tab.editor.cleanup();
        }
        self.prepare_page_replacement(&active_id);
        self.application.new_session();
        let Some(new_sess) = self.application.session() else {
            return Cmd::none();
        };
        let new_id = new_sess.read().unwrap().id.clone();
        self.bind_tab_session(&active_id, &new_id);
        let app = Arc::clone(&self.application);
        self.init_session_components(&active_id, app, &new_sess);
        self.reset_dialog_manager();
        self.supervisor.set_runner_title(&active_id, "");
        if let Some(tab) = self.tabs.get(&active_id) {
            tab.session_state.set_session_title("");
            tab.session_state.set_previous_message(None);
        }
        if self.persist_tabs_enabled() {
            if let Some(ts) = &self.tui_store {
                if let Err(err) = ts.update_tab_session_id(&old_persisted, &new_id) {
                    tracing::warn!(error = %err, "Failed to update tab session ID after clear");
                }
            }
        }
        self.persist_active_tab(&new_id);
        self.reapply_keyboard_enhancements();
        let Some(tab) = self.tabs.get_mut(&active_id) else {
            return Cmd::none();
        };
        let init = tab.chat_page.init();
        let git = chat::watch_git_branch(tab.chat_page.as_mut());
        let resize = self.resize_all();
        let focus = self
            .tabs
            .get_mut(&active_id)
            .map_or_else(Cmd::none, |t| t.editor.focus());
        tea::batch(vec![tea::sequence(vec![init, resize, focus]), git])
    }

    /// Go `handleOpenSessionBrowser`; the store read runs off the loop.
    pub(crate) fn handle_open_session_browser(&mut self) -> Cmd {
        let Some(store) = self.application.session_store() else {
            return notification::info_cmd("No session store configured");
        };
        let workspace_dir = self
            .supervisor
            .get_runner(&self.supervisor.active_id())
            .map(|r| r.lock().unwrap().working_dir.clone())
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
                    text: "No previous sessions found".into(),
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

    /// Go `handleLoadSession`: an empty current session is replaced in place,
    /// otherwise the session opens in a new tab.
    pub(crate) fn handle_load_session(&mut self, session_id: &str) -> Cmd {
        let Some(store) = self.application.session_store() else {
            return notification::error_cmd("No session store configured");
        };
        let sess = match block_on(store.get_session(session_id)) {
            Ok(s) => s,
            Err(err) => return notification::error_cmd(format!("Failed to load session: {err}")),
        };
        let open_tab = self.find_tab_by_persisted_id(session_id);
        if !open_tab.is_empty() {
            return self.handle_switch_tab_id(&open_tab);
        }
        let working_dir = if sess.working_dir.is_empty() {
            self.application
                .session()
                .map(|s| s.read().unwrap().working_dir.clone())
                .unwrap_or_default()
        } else {
            sess.working_dir.clone()
        };
        let current_empty = self.application.session().map_or(true, |s| {
            let s = s.read().unwrap();
            s.messages.is_empty() && s.title.is_empty()
        });
        if current_empty {
            let active_id = self.active_tab_id.clone();
            let old_persisted = self.persisted_session_id(&active_id);
            let loaded_id = sess.id.clone();
            let loaded_wd = sess.working_dir.clone();
            let cmd = self.replace_active_session(sess);
            let current = self
                .application
                .session()
                .map(|s| s.read().unwrap().id.clone())
                .unwrap_or_default();
            if current != loaded_id {
                return cmd;
            }
            if self.persist_tabs_enabled() {
                if let Some(ts) = &self.tui_store {
                    if let Err(err) = ts.update_tab_session_id(&old_persisted, &loaded_id) {
                        tracing::warn!(error = %err, "Failed to update tab session ID after in-place load");
                    }
                    if !loaded_wd.is_empty() {
                        if let Err(err) = ts.update_tab_working_dir(&loaded_id, &loaded_wd) {
                            tracing::warn!(error = %err, "Failed to update tab working dir after in-place load");
                        }
                    }
                }
            }
            self.persist_active_tab(&loaded_id);
            return cmd;
        }

        let new_tab = match self.supervisor.spawn_session(&working_dir) {
            Ok(id) => id,
            Err(err) => return notification::error_cmd(format!("Failed to create tab: {err}")),
        };
        if self.persist_tabs_enabled() {
            if let Some(ts) = &self.tui_store {
                if let Err(err) = ts.add_tab(&sess.id, &working_dir) {
                    tracing::warn!(error = %err, "Failed to persist loaded session tab");
                }
            }
        }
        let app = self.runner_app(&new_tab);
        let ss = Arc::new(SessionState::new(
            app.session().as_ref().map(|s| s.read().unwrap()).as_deref(),
        ));
        let tab = self.build_tab(new_tab.clone(), app, ss, working_dir, true);
        self.tabs.insert(new_tab.clone(), tab);
        let switch = self.handle_switch_tab_id(&new_tab);
        let loaded_id = sess.id.clone();
        let title = sess.title.clone();
        self.prepare_page_replacement(&new_tab);
        self.bind_tab_session(&new_tab, &loaded_id);
        let shared: SharedSession = Arc::new(RwLock::new(sess));
        self.application
            .replace_session(&self.ctx(), Arc::clone(&shared));
        let app = Arc::clone(&self.application);
        self.init_session_components(&new_tab, app, &shared);
        if !title.is_empty() {
            self.supervisor.set_runner_title(&new_tab, &title);
        }
        self.persist_active_tab(&loaded_id);
        tea::batch(vec![switch, self.init_and_focus_components()])
    }

    /// Go `replaceActiveSession`: a different working directory gets a fresh
    /// runtime so tools operate in the right place.
    pub(crate) fn replace_active_session(&mut self, sess: Session) -> Cmd {
        let active_id = self.active_tab_id.clone();
        let runner_wd = self
            .supervisor
            .get_runner(&active_id)
            .map(|r| r.lock().unwrap().working_dir.clone());
        if !sess.working_dir.is_empty()
            && runner_wd.as_ref().is_some_and(|wd| *wd != sess.working_dir)
        {
            let Some(spawner) = self.supervisor.spawner().cloned() else {
                return notification::error_cmd(
                    "Cannot restore session: workspace runtime is unavailable",
                );
            };
            match spawner(&sess.working_dir) {
                Err(err) => {
                    return notification::error_cmd(format!(
                        "Cannot restore session workspace: {err}"
                    ))
                }
                Ok((handle, _info, cleanup)) => {
                    let app = Arc::clone(&handle)
                        .as_tui_app()
                        .unwrap_or_else(|| Arc::clone(&self.application));
                    self.supervisor.replace_runner_app(
                        &active_id,
                        handle,
                        &sess.working_dir,
                        cleanup,
                    );
                    self.application = app;
                }
            }
        }
        self.prepare_page_replacement(&active_id);
        let id = sess.id.clone();
        let title = sess.title.clone();
        self.bind_tab_session(&active_id, &id);
        if let Some(tab) = self.tabs.get_mut(&active_id) {
            tab.editor.cleanup();
        }
        let shared: SharedSession = Arc::new(RwLock::new(sess));
        self.application
            .replace_session(&self.ctx(), Arc::clone(&shared));
        let app = Arc::clone(&self.application);
        self.init_session_components(&active_id, app, &shared);
        if !self.ready {
            self.startup_context_page = Some(active_id.clone());
        }
        if !title.is_empty() {
            self.supervisor.set_runner_title(&active_id, &title);
        }
        self.init_and_focus_components()
    }
}
