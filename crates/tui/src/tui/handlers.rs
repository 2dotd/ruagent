//! Port of `docker-agent/pkg/tui/handlers.go`: session, agent, snapshot,
//! toggle, dialog and model-picker handlers. Session-store calls (async in
//! Rust) run in commands and report back through private messages.

use std::sync::{Arc, RwLock};

use ruagent_runtime::session::{branch_session, Session, SharedSession};
use ruagent_support::effort::{self, Level};

use crate::clipboard;
use crate::components::editor::Editor as _;
use crate::components::notification;
use crate::core::cmd_handler;
use crate::dialog::common::dialog::{CloseDialogMsg, OpenDialogMsg};
use crate::dialog::{
    matches_model_picker_origin, new_agent_details_dialog, new_command_palette_dialog,
    new_context_dialog, new_effort_picker_dialog, new_model_picker_dialog_with_query,
    new_permissions_dialog, new_side_query_dialog, new_skills_dialog, new_snapshots_dialog,
    new_tools_dialog,
};
use crate::messages::{
    BranchFromEditMsg, CompactSessionMsg, ModelPickerRefreshedMsg, RoutedMsg, SendMsg,
    SessionToggleChangedMsg, SwitchAgentMsg, ToggleHideToolResultsMsg,
};
use crate::page::chat;
use crate::service::{PauseState, SessionState};
use crate::tea::{self, Cmd, Model as _, Msg};

use super::app::{AppError, TuiApp};
use super::model::AppModel;

/// Go `plural`.
pub(crate) fn plural(n: usize) -> &'static str {
    if n == 1 {
        ""
    } else {
        "s"
    }
}

/// Go `copyToClipboard`: OSC 52 plus the native clipboard, then a toast.
pub(crate) fn copy_to_clipboard(text: String, success_msg: &str) -> Cmd {
    let native = text.clone();
    tea::sequence(vec![
        tea::set_clipboard(text),
        Cmd::from_fn(move || {
            let _ = clipboard::write(&native);
            None
        }),
        notification::success_cmd(success_msg.to_string()),
    ])
}

/// Go `compactTargetsCurrentSession`.
pub(crate) fn compact_targets_current_session(
    msg: &CompactSessionMsg,
    current: Option<&Session>,
) -> bool {
    msg.session_id.is_empty() || current.is_some_and(|s| s.id == msg.session_id)
}

/// Go `compactTargetLabel`.
pub(crate) fn compact_target_label(msg: &CompactSessionMsg) -> String {
    let short: String = msg.session_id.chars().take(8).collect();
    if msg.agent_name.is_empty() {
        return format!("session {short}");
    }
    format!("{} (session {short})", msg.agent_name)
}

fn show(text: String, kind: notification::Type) -> Msg {
    tea::msg(notification::ShowMsg { text, kind })
}

/// Result of the parent-session load behind `BranchFromEditMsg`.
pub(crate) struct BranchReadyMsg {
    session: Session,
    content: String,
    attachments: Vec<crate::messages::Attachment>,
}

/// Result of the fork store write behind `ForkSessionMsg`.
pub(crate) struct ForkReadyMsg {
    session: Session,
}

/// Go `modelPickerRefreshResult`.
pub(crate) struct ModelPickerRefreshResult {
    tab_id: String,
    origin: usize,
    application: usize,
    result: ModelPickerRefreshedMsg,
}

/// Go `modelPickerRefreshEffect`.
pub(crate) struct ModelPickerRefreshEffect {
    tab_id: String,
    origin: usize,
    application: usize,
    inner: Msg,
}

fn app_key(app: &Arc<dyn TuiApp>) -> usize {
    Arc::as_ptr(app) as *const () as usize
}

impl AppModel {
    pub(crate) fn page_key(&self) -> usize {
        self.active_tab().map_or(0, |t| {
            t.chat_page.as_ref() as *const _ as *const () as usize
        })
    }

    fn current_session(&self) -> Option<SharedSession> {
        self.application.session()
    }

    // --- Session management ---

    /// Go `handleBranchFromEdit` (store half).
    pub(crate) fn handle_branch_from_edit(&mut self, msg: BranchFromEditMsg) -> Cmd {
        let Some(store) = self.application.session_store() else {
            return notification::error_cmd("No session store configured");
        };
        if msg.parent_session_id.is_empty() {
            return notification::error_cmd("No parent session for branch");
        }
        // Live-session state the store copy lacks (e.g. a mode downgrade) is
        // persisted with the branch.
        let live = self.current_session().map(|s| {
            let s = s.read().unwrap();
            (
                s.hide_tool_results,
                s.get_safety_policy(),
                s.get_prior_safety_policy(),
            )
        });
        Cmd::new(async move {
            let parent = match store.get_session(&msg.parent_session_id).await {
                Ok(p) => p,
                Err(err) => {
                    return Some(show(
                        format!("Failed to load parent session: {err}"),
                        notification::Type::Error,
                    ))
                }
            };
            let mut new_sess = match branch_session(&parent, msg.branch_at_position) {
                Ok(s) => s,
                Err(err) => {
                    return Some(show(
                        format!("Failed to branch session: {err}"),
                        notification::Type::Error,
                    ))
                }
            };
            if let Some((hide, policy, prior)) = live {
                new_sess.hide_tool_results = hide;
                new_sess.set_safety_policy(policy);
                // SetSafetyPolicy clears the toggle memory; restore the live one.
                new_sess.prior_safety_policy = prior;
            }
            if let Err(err) = store.add_session(&new_sess).await {
                return Some(show(
                    format!("Failed to save branched session: {err}"),
                    notification::Type::Error,
                ));
            }
            Some(tea::msg(BranchReadyMsg {
                session: new_sess,
                content: msg.content,
                attachments: msg.attachments,
            }))
        })
    }

    /// Go `handleBranchFromEdit` (replacement half).
    pub(crate) fn handle_branch_ready(&mut self, msg: BranchReadyMsg) -> Cmd {
        let sidebar = self
            .active_tab()
            .map(|t| t.chat_page.get_sidebar_settings())
            .unwrap_or_default();
        let active_id = self.active_tab_id.clone();
        let new_id = msg.session.id.clone();
        if self.persist_tabs_enabled() {
            let old = self.persisted_session_id(&active_id);
            if let Some(ts) = &self.tui_store {
                if let Err(err) = ts.update_tab_session_id(&old, &new_id) {
                    tracing::warn!(error = %err, "Failed to update tab session ID after branch");
                }
            }
        }
        self.persist_active_tab(&new_id);
        self.prepare_page_replacement(&active_id);
        self.bind_tab_session(&active_id, &new_id);
        let shared: SharedSession = Arc::new(RwLock::new(msg.session));
        self.application
            .replace_session(&self.ctx(), Arc::clone(&shared));
        let app = Arc::clone(&self.application);
        self.init_session_components(&active_id, app, &shared);
        self.reset_dialog_manager();
        if let Some(tab) = self.tabs.get_mut(&active_id) {
            tab.chat_page.set_sidebar_settings(sidebar);
        }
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
        tea::batch(vec![
            tea::sequence(vec![
                init,
                resize,
                focus,
                cmd_handler(SendMsg {
                    content: msg.content,
                    attachments: msg.attachments,
                    ..Default::default()
                }),
            ]),
            git,
        ])
    }

    /// Go `handleForkSession` (store half).
    pub(crate) fn handle_fork_session(&mut self) -> Cmd {
        let Some(current) = self.current_session() else {
            return notification::error_cmd("No active session to fork");
        };
        let Some(store) = self.application.session_store() else {
            return notification::error_cmd("No session store configured");
        };
        if self.supervisor.spawner().is_none() {
            return notification::error_cmd("Session spawning not available");
        }
        let forked = {
            let c = current.read().unwrap();
            branch_session(&c, c.messages.len())
        };
        let forked = match forked {
            Ok(f) => f,
            Err(err) => return notification::error_cmd(format!("Failed to fork session: {err}")),
        };
        Cmd::new(async move {
            if let Err(err) = store.add_session(&forked).await {
                return Some(show(
                    format!("Failed to save forked session: {err}"),
                    notification::Type::Error,
                ));
            }
            Some(tea::msg(ForkReadyMsg { session: forked }))
        })
    }

    /// Go `handleForkSession` (runtime half).
    pub(crate) fn handle_fork_ready(&mut self, msg: ForkReadyMsg) -> Cmd {
        let Some(spawner) = self.supervisor.spawner().cloned() else {
            return notification::error_cmd("Session spawning not available");
        };
        let wd = msg.session.working_dir.clone();
        let (handle, _info, cleanup) = match spawner(&wd) {
            Ok(v) => v,
            Err(err) => {
                return notification::error_cmd(format!("Failed to create runtime for fork: {err}"))
            }
        };
        let app = Arc::clone(&handle)
            .as_tui_app()
            .unwrap_or_else(|| Arc::clone(&self.application));
        let shared: SharedSession = Arc::new(RwLock::new(msg.session));
        app.replace_session(&self.ctx(), Arc::clone(&shared));
        let (id, title) = {
            let s = shared.read().unwrap();
            (s.id.clone(), s.title.clone())
        };
        let tab_id = self.supervisor.add_session(
            Some(handle),
            crate::service::supervisor::SessionInfo {
                id: id.clone(),
                title,
            },
            &wd,
            cleanup,
        );
        if self.persist_tabs_enabled() {
            if let Some(ts) = &self.tui_store {
                if let Err(err) = ts.add_tab(&id, &wd) {
                    tracing::warn!(error = %err, "Failed to persist forked tab");
                }
            }
        }
        let ss = Arc::new(SessionState::new(Some(&shared.read().unwrap())));
        let tab = self.build_tab(tab_id.clone(), app, ss, wd, true);
        self.tabs.insert(tab_id.clone(), tab);
        self.handle_switch_tab_id(&tab_id)
    }

    /// Go `handleAskSideQuestion`: an isolated, tool-free side request.
    pub(crate) fn handle_ask_side_question(&mut self, question: &str) -> Cmd {
        let run = match self.application.prepare_side_query(&self.ctx()) {
            Ok(r) => r,
            Err(err) => return notification::error_cmd(err),
        };
        // The tab's runtime state reports whether the main turn is running.
        let state = self.active_tab().and_then(|t| t.state.clone());
        let status: Arc<dyn Fn() -> String + Send + Sync> = Arc::new(move || {
            if state.as_ref().is_some_and(|s| s.snapshot().1) {
                "working".to_string()
            } else {
                "idle".to_string()
            }
        });
        cmd_handler(OpenDialogMsg {
            model: new_side_query_dialog(&self.ctx(), question, run, Some(status)),
            originating_event: None,
        })
    }

    /// Go `handleToggleSessionStar`.
    pub(crate) fn handle_toggle_session_star(&mut self, session_id: &str) -> Cmd {
        let Some(store) = self.application.session_store() else {
            return notification::error_cmd("No session store configured");
        };
        if let Some(current) = self.current_session() {
            let is_current = current.read().unwrap().id == session_id;
            if is_current {
                let (starred, snapshot) = {
                    let mut g = current.write().unwrap();
                    g.starred = !g.starred;
                    (g.starred, g.clone())
                };
                if let Some(tab) = self.tabs.get_mut(&self.active_tab_id) {
                    tab.chat_page.set_session_starred(starred);
                }
                return Cmd::new(async move {
                    store.update_session(&snapshot).await.err().map(|err| {
                        show(
                            format!("Failed to save session: {err}"),
                            notification::Type::Error,
                        )
                    })
                });
            }
        }
        let id = session_id.to_string();
        Cmd::new(async move {
            let sess = match store.get_session(&id).await {
                Ok(s) => s,
                Err(err) => {
                    return Some(show(
                        format!("Failed to load session: {err}"),
                        notification::Type::Error,
                    ))
                }
            };
            store
                .set_session_starred(&id, !sess.starred)
                .await
                .err()
                .map(|err| {
                    show(
                        format!("Failed to update session: {err}"),
                        notification::Type::Error,
                    )
                })
        })
    }

    /// Go `handleSetSessionTitle`.
    pub(crate) fn handle_set_session_title(&mut self, title: &str) -> Cmd {
        if let Err(err) = self.application.update_session_title(&self.ctx(), title) {
            if err.message.contains("being generated") {
                return notification::warning_cmd("Title is being generated, please wait");
            }
            return notification::error_cmd(format!(
                "Failed to set session title: {}",
                err.message
            ));
        }
        notification::success_cmd(format!("Title set to: {title}"))
    }

    /// Go `handleRegenerateTitle`.
    pub(crate) fn handle_regenerate_title(&mut self) -> Cmd {
        let Some(sess) = self.current_session() else {
            return notification::error_cmd("No active session");
        };
        if sess.read().unwrap().get_last_user_messages(1).is_empty() {
            return notification::error_cmd("Cannot regenerate title: no user message in session");
        }
        if let Err(err) = self.application.regenerate_session_title(&self.ctx()) {
            if err.contains("being generated") {
                return notification::warning_cmd("Title is being generated, please wait");
            }
            return notification::error_cmd(format!("Failed to regenerate title: {err}"));
        }
        let spinner = self
            .tabs
            .get_mut(&self.active_tab_id)
            .map_or_else(Cmd::none, |t| t.chat_page.set_title_regenerating(true));
        tea::batch(vec![
            spinner,
            notification::success_cmd("Regenerating title..."),
        ])
    }

    /// Go `handleDeleteSession`.
    pub(crate) fn handle_delete_session(&mut self, session_id: &str) -> Cmd {
        let Some(store) = self.application.session_store() else {
            return notification::error_cmd("No session store configured");
        };
        let id = session_id.to_string();
        Cmd::new(async move {
            Some(match store.delete_session(&id).await {
                Err(err) => show(
                    format!("Failed to delete session: {err}"),
                    notification::Type::Error,
                ),
                Ok(()) => show("Session deleted.".into(), notification::Type::Success),
            })
        })
    }

    // --- Eval / Export / Compact / Copy ---

    /// Go `handleEvalSession`.
    pub(crate) fn handle_eval_session(&mut self, filename: &str) -> Cmd {
        let file = self.application.save_eval(filename);
        notification::success_cmd(format!("Eval saved to file {file}"))
    }

    /// Go `handleExportSession`.
    pub(crate) fn handle_export_session(&mut self, filename: &str) -> Cmd {
        match self.application.export_html(&self.ctx(), filename) {
            Err(err) => notification::error_cmd(format!("Failed to export session: {err}")),
            Ok(file) => notification::success_cmd(format!("Session exported to {file}")),
        }
    }

    /// Go `handleCompactSession`: a live sub-agent target is queued onto its
    /// own run loop.
    pub(crate) fn handle_compact_session(&mut self, msg: &CompactSessionMsg) -> Cmd {
        let current = self.current_session();
        let targets_current = {
            let guard = current.as_ref().map(|s| s.read().unwrap());
            compact_targets_current_session(msg, guard.as_deref())
        };
        if targets_current {
            return self
                .tabs
                .get_mut(&self.active_tab_id)
                .map_or_else(Cmd::none, |t| {
                    t.chat_page.compact_session(&msg.additional_prompt)
                });
        }
        if let Err(err) = self.application.compact_live_session(
            &self.ctx(),
            &msg.session_id,
            &msg.additional_prompt,
        ) {
            return notification::error_cmd(format!("Compaction request failed: {err}"));
        }
        notification::info_cmd(format!(
            "Compaction requested for {}; it runs at the session's next safe point.",
            compact_target_label(msg)
        ))
    }

    /// Go `handleCopySessionToClipboard`.
    pub(crate) fn handle_copy_session_to_clipboard(&mut self) -> Cmd {
        let transcript = self.application.plain_text_transcript();
        if transcript.is_empty() {
            return notification::success_cmd("Conversation is empty; nothing copied.");
        }
        copy_to_clipboard(transcript, "Conversation copied to clipboard.")
    }

    /// Go `handleCopyLastResponseToClipboard`.
    pub(crate) fn handle_copy_last_response_to_clipboard(&mut self) -> Cmd {
        let Some(sess) = self.current_session() else {
            return notification::info_cmd("No active session.");
        };
        let last = sess.read().unwrap().get_last_assistant_message_content();
        if last.is_empty() {
            return notification::info_cmd("No assistant response to copy.");
        }
        copy_to_clipboard(last, "Last response copied to clipboard.")
    }

    fn active_working(&self) -> bool {
        self.active_tab().is_some_and(|t| t.chat_page.is_working())
    }

    /// Go `handleUndoSnapshot`.
    pub(crate) fn handle_undo_snapshot(&mut self) -> Cmd {
        if self.active_working() {
            return notification::warning_cmd(
                "Wait for the current response to finish before undoing",
            );
        }
        match self.application.undo_last_snapshot(&self.ctx()) {
            Err(AppError::NothingToUndo) => notification::info_cmd("No snapshot to undo"),
            Err(err) => notification::error_cmd(format!("Failed to undo snapshot: {err}")),
            Ok(n) => notification::success_cmd(format!(
                "Restored {n} file{} from the last snapshot",
                plural(n)
            )),
        }
    }

    /// Go `handleShowSnapshotsDialog`.
    pub(crate) fn handle_show_snapshots_dialog(&mut self) -> Cmd {
        cmd_handler(OpenDialogMsg {
            model: new_snapshots_dialog(self.application.list_snapshots()),
            originating_event: None,
        })
    }

    /// Go `handleResetSnapshot`.
    pub(crate) fn handle_reset_snapshot(&mut self, keep: usize) -> Cmd {
        if self.active_working() {
            return notification::warning_cmd(
                "Wait for the current response to finish before resetting",
            );
        }
        match self.application.reset_snapshot(&self.ctx(), keep as i32) {
            Err(AppError::NothingToUndo) => notification::info_cmd("Nothing to reset"),
            Err(err) => notification::error_cmd(format!("Failed to reset snapshot: {err}")),
            Ok(n) => {
                let target = if keep > 0 {
                    format!("snapshot {keep}")
                } else {
                    "the original state".to_string()
                };
                notification::success_cmd(format!("Restored {n} file{} to {target}", plural(n)))
            }
        }
    }

    // --- Agent management ---

    fn session_state(&self) -> Option<Arc<SessionState>> {
        self.active_tab().map(|t| Arc::clone(&t.session_state))
    }

    /// Go `handleSwitchAgent`.
    pub(crate) fn handle_switch_agent(&mut self, agent_name: &str) -> Cmd {
        let Some(ss) = self.session_state() else {
            return Cmd::none();
        };
        if agent_name == ss.current_agent_name() {
            return Cmd::none();
        }
        if let Err(err) = self.application.switch_agent(agent_name) {
            return notification::error_cmd(format!(
                "Failed to switch to agent '{agent_name}': {err}"
            ));
        }
        ss.set_current_agent_name(agent_name);
        self.update_active_tab(tea::msg(SessionToggleChangedMsg))
    }

    /// Go `handleShowAgentDetails`.
    pub(crate) fn handle_show_agent_details(&mut self, agent_name: &str) -> Cmd {
        let Some(ss) = self.session_state() else {
            return Cmd::none();
        };
        let Some(agent) = ss
            .available_agents()
            .into_iter()
            .find(|a| a.name == agent_name)
        else {
            return Cmd::none();
        };
        let cfg = self.application.agent_config_info(&self.ctx(), agent_name);
        let (usage, has_usage) = ss.agent_usage(agent_name);
        let (cost, has_cost) = ss.agent_cost(agent_name);
        cmd_handler(OpenDialogMsg {
            model: new_agent_details_dialog(
                agent,
                cfg,
                has_usage.then_some(usage),
                has_cost.then_some(cost),
            ),
            originating_event: None,
        })
    }

    /// Go `handleCycleAgent`.
    pub(crate) fn handle_cycle_agent(&mut self) -> Cmd {
        let Some(ss) = self.session_state() else {
            return Cmd::none();
        };
        let agents = ss.available_agents();
        if agents.len() <= 1 {
            return notification::info_cmd("No other agents available");
        }
        let current = ss.current_agent_name();
        let next = agents
            .iter()
            .position(|a| a.name == current)
            .map_or(0, |i| (i + 1) % agents.len());
        self.handle_switch_to_agent_by_index(next)
    }

    /// Go `handleSwitchToAgentByIndex`.
    pub(crate) fn handle_switch_to_agent_by_index(&mut self, index: usize) -> Cmd {
        let Some(ss) = self.session_state() else {
            return Cmd::none();
        };
        let agents = ss.available_agents();
        if let Some(agent) = agents.get(index) {
            if agent.name != ss.current_agent_name() {
                return cmd_handler(SwitchAgentMsg {
                    agent_name: agent.name.clone(),
                });
            }
        }
        Cmd::none()
    }

    // --- Toggles ---

    /// Go `handleToggleYolo`: goes through the safety mode so toggle-off
    /// revokes an autonomous mode.
    pub(crate) fn handle_toggle_yolo(&mut self) -> Cmd {
        let yolo = match self.current_session() {
            Some(sess) => {
                let mut s = sess.write().unwrap();
                s.toggle_yolo();
                s.is_tools_approved()
            }
            None => self.application.toggle_yolo(),
        };
        if let Some(ss) = self.session_state() {
            ss.set_yolo_mode(yolo);
        }
        self.update_active_tab(tea::msg(SessionToggleChangedMsg))
    }

    /// Go `handleToggleHideToolResults`.
    pub(crate) fn handle_toggle_hide_tool_results(&mut self) -> Cmd {
        self.update_active_tab(tea::msg(ToggleHideToolResultsMsg))
    }

    // --- Dialogs ---

    /// Go `handleShowContextDialog`: the breakdown may start toolsets, so it
    /// runs off the update loop.
    pub(crate) fn handle_show_context_dialog(&mut self) -> Cmd {
        let app = Arc::clone(&self.application);
        let ctx = self.ctx();
        Cmd::new(async move {
            let result = tokio::task::spawn_blocking(move || {
                app.context_breakdown(&ctx)
                    .map(|b| (b, app.live_sessions(&ctx)))
            })
            .await
            .unwrap_or_else(|e| Err(AppError::Other(e.to_string())));
            Some(match result {
                Err(AppError::Unsupported) => show(
                    "Context breakdown is not supported with remote runtimes".into(),
                    notification::Type::Info,
                ),
                Err(err) => show(
                    format!("Failed to compute context breakdown: {err}"),
                    notification::Type::Error,
                ),
                Ok((breakdown, live)) => tea::msg(OpenDialogMsg {
                    model: new_context_dialog(Some(breakdown), live),
                    originating_event: None,
                }),
            })
        })
    }

    /// Go `handleDropAttachedFile`.
    pub(crate) fn handle_drop_attached_file(&mut self, path: &str) -> Cmd {
        match self.application.drop_attached_file(&self.ctx(), path) {
            Err(err) => notification::error_cmd(format!("Failed to drop attachment: {err}")),
            Ok(dropped) => {
                let base = std::path::Path::new(&dropped)
                    .file_name()
                    .map(|n| n.to_string_lossy().to_string())
                    .unwrap_or(dropped);
                notification::success_cmd(format!("Dropped {base} from the session context."))
            }
        }
    }

    /// Go `handleShowPermissionsDialog`.
    pub(crate) fn handle_show_permissions_dialog(&mut self) -> Cmd {
        let perms = self.application.permissions_info();
        let yolo = self
            .current_session()
            .is_some_and(|s| s.read().unwrap().is_tools_approved());
        cmd_handler(OpenDialogMsg {
            model: new_permissions_dialog(perms, yolo),
            originating_event: None,
        })
    }

    /// Go `handleShowToolsDialog`: statuses are read after the tools so they
    /// reflect the lazily started toolsets.
    pub(crate) fn handle_show_tools_dialog(&mut self) -> Cmd {
        let tools = match self.application.current_agent_tools(&self.ctx()) {
            Ok(t) => t,
            Err(err) => return notification::error_cmd(format!("Failed to load tools: {err}")),
        };
        let statuses = self.application.agent_toolset_statuses();
        cmd_handler(OpenDialogMsg {
            model: new_tools_dialog(statuses, tools),
            originating_event: None,
        })
    }

    /// Go `handleShowSkillsDialog`.
    pub(crate) fn handle_show_skills_dialog(&mut self) -> Cmd {
        let skills =
            crate::page::chat::ChatApp::current_agent_skills(&*self.application, &self.ctx());
        cmd_handler(OpenDialogMsg {
            model: new_skills_dialog(skills),
            originating_event: None,
        })
    }

    /// Go `commandResult`: resolved prompts can arrive after a tab switch or
    /// an in-place reset.
    pub(crate) fn command_result(&self, input: SendMsg) -> Option<Msg> {
        let runner = self.supervisor.active_runner()?;
        let tab = self.tabs.get(&self.active_tab_id)?;
        if app_key(&tab.app) != app_key(&self.application) {
            return None;
        }
        let r = runner.lock().unwrap();
        Some(tea::msg(RoutedMsg {
            session_id: r.id.clone(),
            valid: None,
            scope: Some(Arc::clone(&r.scope)),
            inner: tea::msg(input),
        }))
    }

    // --- Model picker ---

    /// Go `case messages.RefreshModelPickerMsg`.
    pub(crate) fn handle_refresh_model_picker_msg(
        &mut self,
        msg: crate::messages::RefreshModelPickerMsg,
    ) -> Cmd {
        let origin = msg.origin.as_deref();
        if !matches_model_picker_origin(self.dialog_mgr.top_dialog().map(|d| d as _), origin) {
            return Cmd::none();
        }
        let close = self.dialog_mgr.update(tea::msg(CloseDialogMsg::default()));
        let refresh = self.handle_refresh_model_picker(&msg.query);
        tea::batch(vec![close, refresh])
    }

    /// Go `handleRefreshModelPicker`.
    pub(crate) fn handle_refresh_model_picker(&mut self, query: &str) -> Cmd {
        if !self.application.supports_model_switching() {
            return notification::info_cmd("Model switching is not supported with remote runtimes");
        }
        let (ctx, app) = (self.ctx(), Arc::clone(&self.application));
        let (tab_id, origin, application) =
            (self.active_tab_id.clone(), self.page_key(), app_key(&app));
        let query = query.to_string();
        tea::batch(vec![
            notification::info_cmd("Refreshing models…"),
            Cmd::new(async move {
                let result = tokio::task::spawn_blocking(move || {
                    let err = app.refresh_models_catalog(&ctx);
                    let mut result = ModelPickerRefreshedMsg {
                        models: Vec::new(),
                        query,
                        err: None,
                        catalog_refreshed: err.is_ok(),
                    };
                    match err {
                        Ok(()) | Err(AppError::Unsupported) => {
                            result.models = app.available_models(&ctx)
                        }
                        Err(e) => result.err = Some(e.to_string()),
                    }
                    result
                })
                .await
                .ok()?;
                Some(tea::msg(ModelPickerRefreshResult {
                    tab_id,
                    origin,
                    application,
                    result,
                }))
            }),
        ])
    }

    fn model_picker_scope_current(&self, tab_id: &str, origin: usize, application: usize) -> bool {
        tab_id == self.active_tab_id
            && origin == self.page_key()
            && application == app_key(&self.application)
    }

    /// Go `handleModelPickerRefreshed`.
    pub(crate) fn handle_model_picker_refreshed(&mut self, msg: ModelPickerRefreshResult) -> Cmd {
        if !self.model_picker_scope_current(&msg.tab_id, msg.origin, msg.application) {
            return Cmd::none();
        }
        let scoped = |inner: Msg| {
            cmd_handler(ModelPickerRefreshEffect {
                tab_id: msg.tab_id.clone(),
                origin: msg.origin,
                application: msg.application,
                inner,
            })
        };
        let result = msg.result;
        if let Some(err) = &result.err {
            return scoped(show(
                format!("Failed to refresh models catalog: {err}"),
                notification::Type::Error,
            ));
        }
        if result.models.is_empty() {
            return scoped(show(
                "No models available for selection".into(),
                notification::Type::Info,
            ));
        }
        let toast = if result.catalog_refreshed {
            "Models refreshed"
        } else {
            "Model list reloaded"
        };
        let dialog = new_model_picker_dialog_with_query(result.models, &result.query);
        tea::batch(vec![
            scoped(show(toast.into(), notification::Type::Success)),
            scoped(tea::msg(OpenDialogMsg {
                model: dialog,
                originating_event: None,
            })),
        ])
    }

    /// Go `case modelPickerRefreshEffect`.
    pub(crate) fn handle_model_picker_refresh_effect(
        &mut self,
        msg: ModelPickerRefreshEffect,
    ) -> Cmd {
        if !self.model_picker_scope_current(&msg.tab_id, msg.origin, msg.application) {
            return Cmd::none();
        }
        self.update(msg.inner)
    }

    /// Go `handleCycleThinkingLevel`: success shows in the sidebar.
    pub(crate) fn handle_cycle_thinking_level(&mut self) -> Cmd {
        if !self.application.supports_model_switching() {
            return notification::info_cmd("Thinking levels can't be changed with remote runtimes");
        }
        match self.application.cycle_agent_thinking_level(&self.ctx()) {
            Ok(_) => Cmd::none(),
            Err(err) => thinking_error(&err, "change"),
        }
    }

    /// Go `handleSetThinkingLevel`: an empty level opens the picker.
    pub(crate) fn handle_set_thinking_level(&mut self, level: &str) -> Cmd {
        if !self.application.supports_model_switching() {
            return notification::info_cmd("Thinking levels can't be changed with remote runtimes");
        }
        if level.is_empty() {
            return self.open_effort_picker();
        }
        let Some(parsed) = effort::parse(level) else {
            return notification::error_cmd(format!(
                "Unknown effort level {level:?} (valid: none, minimal, low, medium, high, xhigh, max)"
            ));
        };
        match self
            .application
            .set_agent_thinking_level(&self.ctx(), parsed)
        {
            Ok(applied) => notification::success_cmd(format!("Reasoning effort set to {applied}")),
            Err(err) => thinking_error(&err, "set"),
        }
    }

    /// Go `openEffortPicker`: the sidebar's thinking label doubles as the
    /// support signal.
    pub(crate) fn open_effort_picker(&mut self) -> Cmd {
        let Some(ss) = self.session_state() else {
            return Cmd::none();
        };
        let agent = ss.current_agent();
        if agent.thinking.is_empty() {
            return notification::info_cmd("Current model does not support thinking levels");
        }
        let levels: Vec<Level> =
            ruagent_platform::modelinfo::supported_thinking_levels(&agent.provider, &agent.model);
        if levels.is_empty() {
            return notification::info_cmd("Current model does not support thinking levels");
        }
        // "off" maps onto none; adaptive/token labels mark nothing current.
        let current = effort::parse(&agent.thinking)
            .or_else(|| (agent.thinking == "off").then_some(Level::None));
        cmd_handler(OpenDialogMsg {
            model: new_effort_picker_dialog(levels, current),
            originating_event: None,
        })
    }

    /// Go `handleChangeModel`.
    pub(crate) fn handle_change_model(&mut self, model_ref: &str) -> Cmd {
        if let Err(err) = self
            .application
            .set_current_agent_model(&self.ctx(), model_ref)
        {
            return notification::error_cmd(format!("Failed to change model: {err}"));
        }
        if model_ref.is_empty() {
            return notification::success_cmd("Model reset to default");
        }
        notification::success_cmd(format!("Model changed to {model_ref}"))
    }

    // --- Pause / working state ---

    /// Go `handleTogglePause`.
    pub(crate) fn handle_toggle_pause(&mut self) -> Cmd {
        let (paused, supported) = self.application.toggle_pause();
        let Some(ss) = self.session_state() else {
            return Cmd::none();
        };
        if !supported {
            return notification::info_cmd("Pause is not supported with remote runtimes");
        }
        if paused {
            if self.active_working() {
                ss.set_pause_state(PauseState::Pausing);
                return notification::info_cmd(
                    "Pausing after the current request — /pause again to resume",
                );
            }
            ss.set_pause_state(PauseState::Paused);
            return tea::batch(vec![
                notification::info_cmd("Runtime paused — /pause again to resume"),
                self.sync_composer_height(),
            ]);
        }
        ss.set_pause_state(PauseState::None);
        tea::batch(vec![
            notification::success_cmd("Runtime resumed"),
            self.sync_composer_height(),
        ])
    }

    /// Go `handleWorkingStateChanged`.
    pub(crate) fn handle_working_state_changed(&mut self, working: bool) -> Cmd {
        let mut cmds = Vec::new();
        if let Some(tab) = self.tabs.get_mut(&self.active_tab_id) {
            tab.editor.set_working(working);
        }
        cmds.push(self.sync_composer_height());
        if self.lean_mode && working {
            cmds.push(crate::core::layout::Model::init(&mut self.working_spinner));
        } else {
            self.working_spinner.stop();
        }
        tea::batch(cmds)
    }

    /// Opens the command palette (Go `keys.Commands`).
    pub(crate) fn open_command_palette(&self) -> Cmd {
        cmd_handler(OpenDialogMsg {
            model: new_command_palette_dialog(self.command_categories()),
            originating_event: None,
        })
    }

    /// Opens the contextual Help overlay (Go `openHelp`).
    pub(crate) fn open_help_dialog(&mut self) -> Cmd {
        self.open_help()
    }

    /// Opens the theme picker (Go `OpenThemePickerMsg`).
    pub(crate) fn open_theme_picker(&mut self) -> Cmd {
        self.handle_open_theme_picker()
    }

    /// Go `cleanupAll` for callers outside update.
    pub(crate) fn cleanup_on_exit(&mut self) {
        self.cleanup_all();
    }
}

/// Maps a thinking-level failure onto Go's notifications.
fn thinking_error(err: &str, verb: &str) -> Cmd {
    let lower = err.to_lowercase();
    if lower.contains("pending") {
        return notification::info_cmd(
            "Loading supported thinking levels, please try again shortly",
        );
    }
    if lower.contains("unsupported") || lower.contains("not support") {
        return notification::info_cmd("Current model does not support thinking levels");
    }
    notification::error_cmd(format!("Failed to {verb} thinking level: {err}"))
}
