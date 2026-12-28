//! Port of `docker-agent/pkg/leantui/update.go`.

use std::path::Path;
use std::rc::Rc;
use std::sync::atomic::Ordering;
use std::sync::Arc;

use ruagent_core::chat::MessageRole;
use ruagent_core::context::Context;
use ruagent_core::tools::{FunctionCall, Tool, ToolCall, ToolCallResult};
use ruagent_runtime::modelpicker;
use ruagent_runtime::runtime::message_queue::{is_recall, QueuedMessage};
use ruagent_runtime::runtime::modelcatalog::ModelChoice;
use ruagent_runtime::runtime::resume::ResumeRequest;
use ruagent_runtime::session::Session;
use ruagent_support::effort;
use ruagent_support::programstatus::Session as StatusSession;
use ruagent_tui::clipboard;
use ruagent_tui::lipgloss::Style;
use ruagent_tui::messages::Attachment;
use ruagent_tui::service::SessionState;
use ruagent_tui::types::ToolStatus;

use crate::commands::builtin_commands;
use crate::leantui::Model;
use crate::settings::SendMode;
use crate::ui::commands::{Command, CommandKind};
use crate::ui::keys::{Key, KeyType};
use crate::ui::render::{render_notice_lines, render_reasoning_lines, render_user_lines};
use crate::ui::toolstate::ToolResult;
use crate::ui::transcript::{PendingUserKind, PendingUserMessage};
use crate::ui::style::{st_bold, st_error, st_muted, st_warning};

#[allow(dead_code)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum BusySubmitMode {
    Steer,
    Queue,
    FollowUp,
}

#[derive(Debug, Clone, Copy)]
pub(crate) struct SubmitOptions {
    pub from_editor: bool,
    pub busy_mode: BusySubmitMode,
}

#[allow(dead_code)]
impl Model {
    /// Handles a single decoded key event (`handleKey`).
    pub(crate) fn handle_key(&mut self, ctx: &Context, k: Key) {
        if k.typ == KeyType::CtrlO && self.screen.settings.is_none() {
            let cur = self.screen.transcript.full_file_preview();
            self.screen.transcript.set_full_file_preview(!cur);
            return;
        }
        if self.screen.confirm.is_some() {
            if matches!(k.typ, KeyType::Esc | KeyType::CtrlC) {
                self.handle_interrupt();
            } else {
                self.handle_confirm_key(&k);
            }
            return;
        }
        if self.ev.screen.elicitation.is_some() {
            self.handle_elicitation_key_via_queue(ctx, &k);
            return;
        }
        if self.screen.settings.is_some() {
            self.handle_settings_key(&k);
            return;
        }

        match k.typ {
            KeyType::CtrlC => self.handle_interrupt(),
            KeyType::CtrlD => {
                if self.screen.editor.is_empty() {
                    self.quit();
                } else {
                    self.screen.editor.delete_forward();
                }
            }
            KeyType::Enter => self.handle_enter(ctx),
            KeyType::ShiftEnter => self.screen.editor.insert(&['\n']),
            KeyType::AltEnter => {
                let text = self.screen.editor.text();
                self.submit_editor_mode(ctx, &text, BusySubmitMode::FollowUp);
            }
            KeyType::AltUp => {
                self.cancel_pending_messages();
            }
            KeyType::Tab => self.handle_tab(),
            KeyType::ShiftTab => self.handle_cycle_thinking_level(ctx),
            KeyType::Up => {
                let w = self.width;
                if self.ev.screen.autocomplete.active {
                    self.ev.screen.autocomplete.move_up();
                } else if !self.ev.screen.editor.up(w) {
                    self.ev.screen.editor.history_prev();
                }
            }
            KeyType::Down => {
                let w = self.width;
                if self.ev.screen.autocomplete.active {
                    self.ev.screen.autocomplete.move_down();
                } else if !self.ev.screen.editor.down(w) {
                    self.ev.screen.editor.history_next();
                }
            }
            KeyType::Left => self.screen.editor.move_left(),
            KeyType::Right => self.screen.editor.move_right(),
            KeyType::WordLeft => self.screen.editor.move_word_left(),
            KeyType::WordRight => self.screen.editor.move_word_right(),
            KeyType::Home => self.screen.editor.move_line_start(),
            KeyType::End => self.screen.editor.move_line_end(),
            KeyType::Backspace => self.screen.editor.backspace(),
            KeyType::Delete => self.screen.editor.delete_forward(),
            KeyType::CtrlU => self.screen.editor.delete_to_line_start(),
            KeyType::CtrlK => self.screen.editor.delete_to_line_end(),
            KeyType::CtrlW => self.screen.editor.delete_word_back(),
            KeyType::Esc => {
                if self.busy || self.run_cancel.is_some() {
                    self.handle_interrupt();
                } else {
                    self.screen.autocomplete.dismiss();
                }
            }
            KeyType::CtrlL => self.clear_screen(),
            KeyType::Rune | KeyType::Paste => self.screen.editor.insert(&k.runes),
            _ => {}
        }

        let text = self.screen.editor.text();
        self.screen.autocomplete.sync(&text);
    }

    pub(crate) fn cancel_pending_messages(&mut self) -> bool {
        let Some(app) = self.app.clone() else {
            return false;
        };
        if self.pending_users.is_empty() {
            return false;
        }

        let mut cancelled = Vec::with_capacity(self.pending_users.len());
        let mut remaining = Vec::with_capacity(self.pending_users.len());
        for pending in self.pending_users.drain(..) {
            let follow_up = pending.kind == PendingUserKind::FollowUp;
            let qm = QueuedMessage {
                id: pending.id.clone(),
                ..Default::default()
            };
            if pending.id.is_empty() || !app.cancel_pending_message(&qm, follow_up) {
                remaining.push(pending);
                continue;
            }
            cancelled.push(pending.display);
        }
        self.pending_users = remaining;
        if cancelled.is_empty() {
            return false;
        }

        self.screen.editor.set_text(&cancelled.join("\n"));
        let text = self.screen.editor.text();
        self.screen.autocomplete.sync(&text);
        true
    }

    pub(crate) fn handle_interrupt(&mut self) {
        if self.busy || self.run_cancel.is_some() {
            if let Some(cancel) = self.run_cancel.as_ref() {
                cancel.cancel.cancel();
            }
            self.ev.queue.clear();
            self.ev.pending_users.clear();
            self.ev.ignored_user_echoes.clear();
            self.screen.confirm = None;
            self.cancel_marker_pending = true;
            let sid = self.content_session("");
            self.status_session.cancel(&sid);
        } else if !self.screen.editor.is_empty() {
            self.screen.editor.reset();
            self.screen.autocomplete.dismiss();
        } else {
            self.quit();
        }
    }

    pub(crate) fn handle_enter(&mut self, ctx: &Context) {
        if self.screen.autocomplete.active {
            if let Some(cmd) = self.screen.autocomplete.current().cloned() {
                if self.screen.autocomplete.is_file_completion() {
                    self.complete_file(&cmd);
                    return;
                }
                let completion = self.screen.autocomplete.completion(&cmd);
                self.screen.autocomplete.dismiss();
                self.submit_editor(ctx, &completion);
                return;
            }
        }
        let text = self.screen.editor.text();
        self.submit_editor(ctx, &text);
    }

    pub(crate) fn handle_tab(&mut self) {
        if !self.screen.autocomplete.active {
            return;
        }
        if let Some(cmd) = self.screen.autocomplete.current().cloned() {
            if self.screen.autocomplete.is_file_completion() {
                self.complete_file(&cmd);
                return;
            }
            let completion = self.screen.autocomplete.completion(&cmd);
            self.screen.editor.set_text(&format!("{completion} "));
            let text = self.screen.editor.text();
            self.screen.autocomplete.sync(&text);
        }
    }

    pub(crate) fn complete_file(&mut self, cmd: &Command) {
        let value = if cmd.value.is_empty() {
            format!("@{}", cmd.name)
        } else {
            cmd.value.clone()
        };
        self.screen
            .editor
            .replace_current_word(&format!("{value} "));
        self.screen.autocomplete.dismiss();
    }

    pub(crate) fn handle_cycle_thinking_level(&mut self, ctx: &Context) {
        if !self.thinking_level_changeable() {
            return;
        }
        let app = self.app.as_ref().unwrap();
        match app.cycle_agent_thinking_level(ctx) {
            Ok(level) => {
                self.status.thinking = level.to_string();
            }
            Err(err) => {
                self.report_thinking_level_error("change", &err);
            }
        }
    }

    pub(crate) fn handle_set_thinking_level(&mut self, ctx: &Context, level: &str) {
        if !self.thinking_level_changeable() {
            return;
        }
        if level.is_empty() {
            self.add_notice(
                "",
                "Usage: /effort <none|minimal|low|medium|high|xhigh|max>",
                st_muted(),
            );
            return;
        }
        let Some(parsed) = effort::parse(level) else {
            self.add_notice(
                "✗ ",
                &format!(
                    "Unknown effort level {level:?} (valid: none, minimal, low, medium, high, xhigh, max)"
                ),
                st_error(),
            );
            return;
        };
        let app = self.app.as_ref().unwrap();
        match app.set_agent_thinking_level(ctx, parsed) {
            Ok(applied) => {
                self.status.thinking = applied.to_string();
                self.add_notice(
                    "",
                    &format!("Reasoning effort set to {applied}"),
                    st_muted(),
                );
            }
            Err(err) => {
                self.report_thinking_level_error("set", &err);
            }
        }
    }

    fn thinking_level_changeable(&mut self) -> bool {
        let Some(app) = self.app.clone() else {
            return false;
        };
        if !app.supports_model_switching() {
            self.add_notice(
                "",
                "Thinking levels can't be changed with remote runtimes",
                st_muted(),
            );
            return false;
        }
        true
    }

    fn report_thinking_level_error(&mut self, action: &str, err: &ruagent_core::Error) {
        if err.to_string().to_ascii_lowercase().contains("unsupported") {
            self.add_notice(
                "",
                "Current model does not support thinking levels",
                st_muted(),
            );
            return;
        }
        self.add_notice(
            "✗ ",
            &format!("Failed to {action} thinking level: {err}"),
            st_error(),
        );
    }

    pub(crate) fn submit_editor(&mut self, ctx: &Context, text: &str) {
        let mode = if self.send_mode == SendMode::Queue {
            BusySubmitMode::Queue
        } else {
            BusySubmitMode::Steer
        };
        self.submit_editor_mode(ctx, text, mode);
    }

    pub(crate) fn submit_editor_mode(&mut self, ctx: &Context, text: &str, mode: BusySubmitMode) {
        self.submit(
            ctx,
            text,
            SubmitOptions {
                from_editor: true,
                busy_mode: mode,
            },
        );
    }

    #[allow(dead_code)]
    pub(crate) fn submit_follow_up(&mut self, ctx: &Context, text: &str) {
        self.submit(
            ctx,
            text,
            SubmitOptions {
                from_editor: false,
                busy_mode: BusySubmitMode::Queue,
            },
        );
    }

    pub(crate) fn submit(&mut self, ctx: &Context, text: &str, opts: SubmitOptions) {
        let trimmed = text.trim();
        if trimmed.is_empty() {
            return;
        }
        if opts.from_editor {
            if let Err(err) = self.screen.editor.remember_history(trimmed) {
                tracing::warn!(error = %err, "Failed to save command history");
            }
            self.screen.editor.reset();
            self.screen.autocomplete.dismiss();
        }

        if let Some(command) = trimmed.strip_prefix('!') {
            self.run_bang_command(ctx, command);
            return;
        }

        if trimmed.starts_with('/') && self.handle_slash(ctx, trimmed, opts.busy_mode) {
            return;
        }

        self.dispatch_user_message(ctx, trimmed, trimmed, opts.busy_mode);
    }

    pub(crate) fn run_bang_command(&mut self, ctx: &Context, command: &str) {
        let Some(app) = self.app.as_ref() else {
            return;
        };
        if app.read_only() {
            self.add_notice("⚠ ", "This session is read-only.", st_warning());
            return;
        }
        app.run_bang_command(ctx, command);
    }

    #[allow(dead_code)]
    pub(crate) fn shell_command_call(id: &str, command: &str) -> ToolCall {
        let arguments = serde_json::json!({ "cmd": command }).to_string();
        ToolCall {
            id: id.to_string(),
            function: FunctionCall {
                name: "shell".to_string(),
                arguments,
            },
            ..Default::default()
        }
    }

    /// Dispatches a slash command (`handleSlash`).
    pub(crate) fn handle_slash(
        &mut self,
        ctx: &Context,
        text: &str,
        _mode: BusySubmitMode,
    ) -> bool {
        let (name, rest) = split_command(text);
        match name {
            "exit" | "quit" => {
                self.quit();
                true
            }
            "new" => {
                self.event_generation.fetch_add(1, Ordering::Relaxed);
                if let Some(app) = self.app.as_ref() {
                    app.new_session();
                }
                self.reset_conversation();
                self.apply_session_title("");
                self.add_notice("", "Started a new session.", st_muted());
                self.refresh_commands(ctx);
                true
            }
            "clear" => {
                self.clear_screen();
                true
            }
            "copy" => {
                self.copy_last_response();
                true
            }
            "settings" => {
                self.open_settings();
                true
            }
            "help" => {
                self.commit_help();
                true
            }
            "sessions" => {
                self.handle_sessions_command(ctx, rest);
                true
            }
            "compact" => {
                if self.busy || self.run_cancel.is_some() {
                    self.add_notice(
                        "",
                        "Wait for the current response to finish before compacting",
                        st_muted(),
                    );
                    return true;
                }
                self.add_user_echo(text);
                self.start_compact(ctx, rest);
                true
            }
            "model" => {
                self.handle_model_command(ctx, rest);
                true
            }
            "effort" => {
                self.handle_set_thinking_level(ctx, rest);
                true
            }
            "btw" => {
                self.handle_side_question(ctx, rest);
                true
            }
            "login" | "logout" => self.handle_lean_unsupported_auth_slash(text),
            _ => {
                // TODO(app): wire `skill_command_fork`, `lookup_command`, and
                // `resolve_skill_command` once `ruagent_app::App` exposes them.
                false
            }
        }
    }

    pub(crate) fn copy_last_response(&mut self) {
        let Some(app) = self.app.as_ref() else {
            self.add_notice("", "No active session.", st_muted());
            return;
        };
        let last_response = {
            let sess = app.session();
            let guard = sess.read().expect("session lock poisoned");
            guard.get_last_assistant_message_content()
        };
        if last_response.is_empty() {
            self.add_notice("", "No assistant response to copy.", st_muted());
            return;
        }
        if let Some(term) = self.term.as_mut() {
            term.set_clipboard(&last_response);
        }
        let _ = clipboard::write(&last_response);
        self.add_notice("", "Last response copied to clipboard.", st_muted());
    }

    pub(crate) fn handle_sessions_command(&mut self, ctx: &Context, session_id: &str) {
        if self.busy {
            self.add_notice(
                "",
                "Wait for the current response to finish before switching sessions",
                st_muted(),
            );
            return;
        }
        let Some(app) = self.app.as_ref().cloned() else {
            self.add_notice("", "No session store configured", st_muted());
            return;
        };

        if !session_id.is_empty() {
            self.resume_session(ctx, session_id);
            return;
        }

        let store = app.session_store();
        let summaries = match tokio::task::block_in_place(|| {
            tokio::runtime::Handle::current().block_on(store.get_session_summaries())
        }) {
            Ok(s) => s,
            Err(err) => {
                self.add_notice("✗ ", &format!("Failed to load sessions: {err}"), st_error());
                return;
            }
        };

        let (current_dir, current_id) = {
            let sess = app.session();
            let guard = sess.read().expect("session lock poisoned");
            (clean_directory(&guard.working_dir), guard.id.clone())
        };

        let mut cmds = Vec::with_capacity(summaries.len());
        for summary in summaries {
            if summary.id == current_id || clean_directory(&summary.working_dir) != current_dir {
                continue;
            }
            let title = if summary.title.trim().is_empty() {
                "Untitled".to_string()
            } else {
                summary.title.trim().to_string()
            };
            let title_lower = title.to_lowercase();
            let id_lower_nodash = summary.id.to_lowercase().replace('-', "");
            let id = summary.id.clone();
            cmds.push(Command {
                name: title.clone(),
                desc: format!(
                    "{} · {} messages",
                    summary.created_at.format("%b %-d %H:%M"),
                    summary.num_messages
                ),
                value: id,
                match_score: Some(Rc::new(move |query: &str| {
                    let q = query.trim().to_lowercase();
                    if q.is_empty() {
                        return (0, true);
                    }
                    if title_lower.contains(&q) || id_lower_nodash.contains(&q.replace('-', "")) {
                        return (1, true);
                    }
                    (0, false)
                })),
                kind: CommandKind::Builtin,
            });
        }

        if cmds.is_empty() {
            self.add_notice("", "No previous sessions found in this directory", st_muted());
            return;
        }

        self.screen
            .autocomplete
            .set_scoped_commands("sessions ", cmds);
        self.screen.editor.set_text("/sessions ");
        let text = self.screen.editor.text();
        self.screen.autocomplete.sync(&text);
    }

    pub(crate) fn resume_session(&mut self, ctx: &Context, session_id: &str) {
        let Some(app) = self.app.as_ref().cloned() else {
            return;
        };
        let store = app.session_store();
        let sess = match tokio::task::block_in_place(|| {
            tokio::runtime::Handle::current().block_on(store.get_session(session_id))
        }) {
            Ok(s) => s,
            Err(err) => {
                self.add_notice("✗ ", &format!("Failed to load session: {err}"), st_error());
                return;
            }
        };

        let current_wd = {
            let cur = app.session();
            let guard = cur.read().expect("session lock poisoned");
            clean_directory(&guard.working_dir)
        };
        if clean_directory(&sess.working_dir) != current_wd {
            self.add_notice(
                "✗ ",
                "Session is not from the current directory",
                st_error(),
            );
            return;
        }

        let title_str = sess.title.clone();
        let id_str = sess.id.clone();
        let state = Arc::new(SessionState::new(Some(&sess)));
        let shared = sess.shared();

        self.event_generation.fetch_add(1, Ordering::Relaxed);
        app.replace_session(ctx, shared.clone());
        self.reset_conversation();
        self.screen.transcript = crate::ui::transcript::Transcript::new();
        self.start_markdown();
        self.ev.session_state = state;
        self.apply_session_title(&title_str);
        {
            let guard = shared.read().expect("session lock poisoned");
            self.load_session_transcript(&guard);
        }
        self.refresh_commands(ctx);
        let display_title = if title_str.trim().is_empty() {
            id_str
        } else {
            title_str.trim().to_string()
        };
        self.add_notice("", &format!("Resumed session: {display_title}"), st_muted());
    }

    #[allow(dead_code)]
    pub(crate) fn load_initial_session_transcript(&mut self) {
        let Some(app) = self.app.as_ref().cloned() else {
            return;
        };
        let sess = app.session();
        let guard = sess.read().expect("session lock poisoned");
        if guard.own_messages().is_empty() {
            return;
        }
        self.load_session_transcript(&guard);
    }

    pub(crate) fn load_session_transcript(&mut self, sess: &Session) {
        let stored_messages = sess.own_messages();
        let mut tool_results = std::collections::HashMap::new();
        for msg in &stored_messages {
            if msg.message.role == MessageRole::Tool && !msg.message.tool_call_id.is_empty() {
                tool_results.insert(msg.message.tool_call_id.clone(), msg.message.clone());
            }
        }

        for msg in &stored_messages {
            if msg.implicit {
                continue;
            }
            match msg.message.role {
                MessageRole::User => {
                    self.add_user_echo(&msg.message.content);
                }
                MessageRole::Assistant => {
                    let content = visible_assistant_content(&msg.message.content);
                    if !msg.message.reasoning_content.is_empty() {
                        let reasoning = msg.message.reasoning_content.clone();
                        self.screen
                            .transcript
                            .add_block(move |w| render_reasoning_lines(&reasoning, w));
                    }
                    if !content.is_empty() {
                        let identity = self
                            .content_identity
                            .resolve(&sess.id, &msg.message.message_id);
                        self.screen
                            .transcript
                            .append_assistant_content(identity, content);
                        self.screen.transcript.flush_pending();
                        self.content_identity.finish(&sess.id);
                    }
                    for (i, tool_call) in msg.message.tool_calls.iter().enumerate() {
                        let tool_def = msg
                            .message
                            .tool_definitions
                            .get(i)
                            .cloned()
                            .unwrap_or_else(Tool::default);
                        self.screen.transcript.upsert_tool(
                            &msg.agent_name,
                            tool_call.clone(),
                            tool_def.clone(),
                            ToolStatus::Completed,
                        );
                        let result = tool_results.get(&tool_call.id).cloned().unwrap_or_default();
                        let tool_result = ToolCallResult {
                            output: result.content.clone(),
                            is_error: result.is_error,
                            ..Default::default()
                        };
                        let state = Some(
                            self.ev.session_state.clone()
                                as Arc<dyn ruagent_tui::service::SessionStateReader>,
                        );
                        self.screen.transcript.finish_tool(
                            &tool_call.id,
                            ToolResult {
                                response: result.content,
                                result: Some(tool_result),
                                agent_name: msg.agent_name.clone(),
                                tool_definition: tool_def,
                                images: Vec::new(),
                            },
                            state,
                        );
                    }
                }
                _ => {}
            }
        }
        self.screen.transcript.complete_stream();
    }

    pub(crate) fn handle_model_command(&mut self, ctx: &Context, model_ref: &str) {
        let Some(app) = self.app.as_ref().cloned() else {
            self.add_notice(
                "",
                "Model switching is not supported with this runtime",
                st_muted(),
            );
            return;
        };
        if !app.supports_model_switching() {
            self.add_notice(
                "",
                "Model switching is not supported with this runtime",
                st_muted(),
            );
            return;
        }

        if model_ref.is_empty() {
            let models = app.available_models(ctx);
            if models.is_empty() {
                self.add_notice("", "No models available for selection", st_muted());
                return;
            }
            let cmds = model_commands(&models);
            self.screen.autocomplete.set_scoped_commands("model ", cmds);
            self.screen.editor.set_text("/model ");
            let text = self.screen.editor.text();
            self.screen.autocomplete.sync(&text);
            return;
        }

        let target = if model_ref == "default" { "" } else { model_ref };
        if let Err(err) = app.set_current_agent_model(ctx, target) {
            self.add_notice("✗ ", &format!("Failed to change model: {err}"), st_error());
            return;
        }
        self.refresh_commands(ctx);
        if target.is_empty() {
            self.add_notice("", "Model reset to default", st_muted());
        } else {
            self.add_notice("", &format!("Model changed to {target}"), st_muted());
        }
    }

    pub(crate) fn dispatch_user_message(
        &mut self,
        ctx: &Context,
        display: &str,
        content: &str,
        mode: BusySubmitMode,
    ) {
        let Some(app) = self.app.as_ref().cloned() else {
            return;
        };
        if app.read_only() {
            self.add_user_echo(display);
            self.add_notice("⚠ ", "This session is read-only.", st_warning());
            return;
        }
        if self.busy {
            match mode {
                BusySubmitMode::Steer => {
                    let id = uuid::Uuid::new_v4().to_string();
                    let msg = QueuedMessage {
                        id: id.clone(),
                        content: content.to_string(),
                        ..Default::default()
                    };
                    if let Err(err) = app.steer(ctx, msg) {
                        self.add_notice(
                            "⚠ ",
                            &format!("Could not steer current response: {err}"),
                            st_warning(),
                        );
                        return;
                    }
                    self.add_pending_user(&id, display, content, PendingUserKind::Steer);
                    return;
                }
                BusySubmitMode::FollowUp => {
                    let id = uuid::Uuid::new_v4().to_string();
                    let msg = QueuedMessage {
                        id: id.clone(),
                        content: content.to_string(),
                        ..Default::default()
                    };
                    if let Err(err) = app.follow_up(ctx, msg) {
                        self.add_notice(
                            "⚠ ",
                            &format!("Could not enqueue follow-up: {err}"),
                            st_warning(),
                        );
                        return;
                    }
                    self.add_pending_user(&id, display, content, PendingUserKind::FollowUp);
                    return;
                }
                BusySubmitMode::Queue => {
                    self.enqueue_follow_up(ctx, display, content);
                    return;
                }
            }
        }
        self.add_user_echo(display);
        self.ignore_user_echo(content);
        self.start_run(ctx, content, &[]);
    }

    pub(crate) fn enqueue_follow_up(&mut self, ctx: &Context, display: &str, content: &str) {
        let msg = PendingUserMessage {
            id: String::new(),
            display: display.to_string(),
            content: content.to_string(),
            kind: PendingUserKind::FollowUp,
            recall: is_recall(ctx),
        };
        self.queue.push(msg.clone());
        self.pending_users.push(msg);
    }

    pub(crate) fn handle_lean_unsupported_auth_slash(&mut self, text: &str) -> bool {
        let trimmed = text.trim();
        if !trimmed.starts_with('/') {
            return false;
        }
        let (name, _) = split_command(trimmed);
        match name {
            "login" => {
                self.add_notice(
                    "",
                    "/login is not available in lean mode. Use `docker agent setup` or run without --lean.",
                    st_muted(),
                );
                true
            }
            "logout" => {
                self.add_notice(
                    "",
                    "/logout is not available in lean mode. Run without --lean to sign out interactively.",
                    st_muted(),
                );
                true
            }
            _ => false,
        }
    }

    #[allow(dead_code)]
    pub(crate) fn dispatch_startup_messages(
        &mut self,
        ctx: &Context,
        first_message: Option<&str>,
        first_attachment: &str,
        queued: &[String],
    ) {
        if self.app.as_ref().is_some_and(|a| a.read_only())
            && (first_message.is_some() || !first_attachment.is_empty() || !queued.is_empty())
        {
            self.add_notice("⚠ ", "This session is read-only.", st_warning());
            return;
        }
        if first_message.is_some() || !first_attachment.is_empty() {
            let first = first_message.unwrap_or("");
            if self.handle_lean_unsupported_auth_slash(first) {
                if !queued.is_empty() {
                    self.add_notice(
                        "",
                        &format!("Skipped {} queued startup prompt(s).", queued.len()),
                        st_muted(),
                    );
                }
                return;
            }
            self.send_first_message(ctx, first, first_attachment);
        }
        for (i, msg) in queued.iter().enumerate() {
            if let Some(command) = msg.trim().strip_prefix('!') {
                self.run_bang_command(ctx, command);
                continue;
            }
            if self.handle_lean_unsupported_auth_slash(msg) {
                let remaining = queued.len().saturating_sub(i + 1);
                if remaining > 0 {
                    self.add_notice(
                        "",
                        &format!("Skipped {remaining} queued startup prompt(s)."),
                        st_muted(),
                    );
                }
                return;
            }
            if !self.busy {
                self.send_first_message(ctx, msg, "");
                continue;
            }
            self.enqueue_follow_up(ctx, msg, msg);
        }
    }

    pub(crate) fn send_first_message(&mut self, ctx: &Context, msg: &str, attach_path: &str) {
        if self.handle_lean_unsupported_auth_slash(msg) {
            return;
        }
        let mut atts = Vec::new();
        if !attach_path.is_empty() {
            let abs = std::fs::canonicalize(attach_path)
                .unwrap_or_else(|_| Path::new(attach_path).to_path_buf());
            let name = abs
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_default();
            atts.push(Attachment {
                name,
                file_path: abs.to_string_lossy().into_owned(),
                ..Default::default()
            });
        }

        let trimmed = msg.trim();
        if let Some(command) = trimmed.strip_prefix('!') {
            self.run_bang_command(ctx, command);
            return;
        }

        let content = msg.to_string();
        if !trimmed.is_empty() {
            self.add_user_echo(trimmed);
            self.ignore_user_echo(&content);
        } else if let Some(att) = atts.first() {
            self.add_notice("", &format!("(attached {})", att.name), st_muted());
            self.ignore_user_echo(&content);
        } else {
            return;
        }
        self.start_run(ctx, &content, &atts);
    }

    pub(crate) fn begin_run(&mut self, ctx: &Context) -> Context {
        let child = ctx.child();
        let run_ctx = if let Some(app) = self.app.as_ref() {
            app.begin_operation(&child)
        } else {
            child
        };
        self.run_cancel = Some(run_ctx.clone());
        self.busy = true;
        self.cancel_marker_pending = false;
        let sid = self.content_session("");
        self.status_session.start(&sid);
        run_ctx
    }

    pub(crate) fn start_run(&mut self, ctx: &Context, message: &str, attachments: &[Attachment]) {
        let run_ctx = self.begin_run(ctx);
        if let Some(app) = self.app.as_ref() {
            app.run(&run_ctx, message, attachments);
        }
    }

    pub(crate) fn start_compact(&mut self, _ctx: &Context, _prompt: &str) {
        // TODO(app): wire `app.compact_session` once `ruagent_app::App` exposes it.
        self.add_notice("", "/compact is not available yet", st_muted());
    }

    pub(crate) fn refresh_commands(&mut self, ctx: &Context) {
        let mut cmds = Vec::new();
        for cmd in builtin_commands() {
            if !self.disabled_commands.contains(&cmd.name) {
                cmds.push(cmd);
            }
        }
        self.screen.autocomplete.set_commands(cmds);

        let models = if let Some(app) = self.app.as_ref() {
            if !self.disabled_commands.contains("model") && app.supports_model_switching() {
                model_commands(&app.available_models(ctx))
            } else {
                Vec::new()
            }
        } else {
            Vec::new()
        };
        self.screen.autocomplete.set_models(models);
    }

    pub(crate) fn handle_confirm_key(&mut self, k: &Key) {
        if k.typ == KeyType::Esc {
            self.resolve_confirm(ResumeRequest::reject("rejected by user"));
            return;
        }
        if k.typ != KeyType::Rune || k.runes.is_empty() {
            return;
        }
        match k.runes[0] {
            'y' | 'Y' => self.resolve_confirm(ResumeRequest::approve()),
            'a' | 'A' => {
                let tool = self
                    .screen
                    .confirm
                    .as_ref()
                    .map(|c| c.tool.clone())
                    .unwrap_or_default();
                self.resolve_confirm(ResumeRequest::approve_tool(tool));
            }
            'b' | 'B' => self.resolve_confirm(ResumeRequest::approve_balanced()),
            's' | 'S' => self.resolve_confirm(ResumeRequest::approve_autonomous()),
            'n' | 'N' => self.resolve_confirm(ResumeRequest::reject("rejected by user")),
            _ => {}
        }
    }

    pub(crate) fn resolve_confirm(&mut self, _req: ResumeRequest) {
        // TODO(app): wire `app.resume(req)` once `ruagent_app::App` exposes it.
        self.ev.screen.confirm = None;
        if let Some(ev) = self.ev.confirmation_event.take() {
            let se = ruagent_support::programstatus::SessionEvent::ToolCallConfirmation {
                tool_call_id: ev.tool_call.id,
            };
            self.ev.status_session.resolve(&se);
        }
    }

    pub(crate) fn reset_conversation(&mut self) {
        self.ev.status_session = StatusSession::new();
        self.ev.confirmation_event = None;
        if let Some(cancel) = self.run_cancel.take() {
            cancel.cancel.cancel();
        }
        self.ev.screen.transcript.clear_active();
        self.ev.queue.clear();
        self.ev.pending_users.clear();
        self.ev.ignored_user_echoes.clear();
        self.ev.busy = false;
        self.ev.stream_depth = 0;
        self.ev.session_streams.reset();
        self.ev.stream_start_time = None;
        self.ev.cancel_marker_pending = false;
        self.ev.screen.confirm = None;
        let mut screen = std::mem::replace(
            &mut self.ev.screen,
            crate::ui::screen::Screen::new("", "", "", None),
        );
        self.ev.elicitations.clear(&mut screen);
        self.ev.screen = screen;
        self.ev.usage.reset();
        self.ev.status.context_length = 0;
        self.ev.status.context_limit = 0;
        self.ev.status.compaction_threshold = 0.0;
        self.ev.status.compacting = false;
        self.ev.status.tokens = 0;
        self.ev.status.cost = 0.0;
        self.ev.status.cost_known = false;
    }

    pub(crate) fn clear_screen(&mut self) {
        self.r.repaint();
    }

    pub(crate) fn quit(&mut self) {
        if let Some(cancel) = self.run_cancel.as_ref() {
            cancel.cancel.cancel();
        }
        self.quitting = true;
    }

    pub(crate) fn add_user_echo(&mut self, text: &str) {
        let text = text.to_string();
        self.screen
            .transcript
            .add_block(move |w| render_user_lines(&text, w));
    }

    pub(crate) fn add_pending_user(
        &mut self,
        id: &str,
        display: &str,
        content: &str,
        kind: PendingUserKind,
    ) {
        self.pending_users.push(PendingUserMessage {
            id: id.to_string(),
            display: display.to_string(),
            content: content.to_string(),
            kind,
            recall: false,
        });
    }

    #[allow(dead_code)]
    pub(crate) fn consume_pending_user(
        &mut self,
        kind: PendingUserKind,
        content: &str,
    ) -> Option<PendingUserMessage> {
        let idx = self
            .pending_users
            .iter()
            .position(|msg| msg.kind == kind && same_pending_user_content(&msg.content, content))?;
        Some(self.pending_users.remove(idx))
    }

    pub(crate) fn ignore_user_echo(&mut self, content: &str) {
        self.ev.ignored_user_echoes.push(content.to_string());
    }

    #[allow(dead_code)]
    pub(crate) fn consume_ignored_user_echo(&mut self, content: &str) -> bool {
        let Some(idx) = self
            .ev
            .ignored_user_echoes
            .iter()
            .position(|msg| msg == content)
        else {
            return false;
        };
        self.ev.ignored_user_echoes.remove(idx);
        true
    }

    pub(crate) fn add_notice(&mut self, prefix: &str, text: &str, style: Style) {
        let prefix = prefix.to_string();
        let text = text.to_string();
        self.screen
            .transcript
            .add_block(move |w| render_notice_lines(&prefix, &text, w, style.clone()));
    }

    pub(crate) fn commit_help(&mut self) {
        self.screen.transcript.add_block(|_w| {
            let bold = st_bold();
            let muted = st_muted();
            vec![
                bold.render("Commands"),
                muted.render("  /new       start a new session"),
                muted.render("  /sessions  resume a session from this directory"),
                muted.render("  /compact   summarize and compact the conversation"),
                muted.render("  /model     change the model for the current agent"),
                muted.render("  /effort    set the model's reasoning effort (e.g. /effort high)"),
                muted.render("  /btw       ask a side question without affecting the conversation"),
                muted.render("  /copy      copy the last assistant response"),
                muted.render("  /clear     clear the screen"),
                muted.render("  /settings  change lean TUI settings"),
                muted.render("  /help      show this help"),
                muted.render("  /exit      quit"),
                String::new(),
                bold.render("Shortcuts"),
                muted.render("  Enter      send             Shift+Enter insert newline"),
                muted.render("  Alt+Enter  follow up        Up/Down     history"),
                muted.render("  Tab        complete command Shift+Tab   cycle thinking"),
                muted.render("  Option+Up  edit all pending messages"),
                muted.render("  Esc        interrupt         Ctrl+C     cancel / quit"),
                muted.render("  Ctrl+W     delete previous word"),
                muted.render("  Ctrl+O     toggle compact / complete file previews"),
            ]
        });
    }

    pub(crate) fn content_session(&self, session_id: &str) -> String {
        if session_id.is_empty() {
            if let Some(app) = self.app.as_ref() {
                let sess = app.session();
                let guard = sess.read().expect("session lock poisoned");
                return guard.id.clone();
            }
        }
        session_id.to_string()
    }
}

pub(crate) fn same_pending_user_content(pending: &str, emitted: &str) -> bool {
    pending == emitted || pending == emitted.strip_suffix('\n').unwrap_or(emitted)
}

pub(crate) fn clean_directory(dir: &str) -> String {
    if dir.is_empty() {
        return String::new();
    }
    let path = Path::new(dir);
    std::fs::canonicalize(path)
        .unwrap_or_else(|_| path.to_path_buf())
        .to_string_lossy()
        .into_owned()
}

pub(crate) fn model_commands(models: &[ModelChoice]) -> Vec<Command> {
    let mut cmds = Vec::with_capacity(models.len());
    for choice in models {
        let mut desc = choice.name.clone();
        if choice.is_current {
            desc = format!("{desc} (current)").trim().to_string();
        } else if choice.is_default {
            desc = format!("{desc} (default)").trim().to_string();
        }
        let value = if choice.is_default {
            "default".to_string()
        } else {
            choice.r#ref.clone()
        };
        let picker_choice = modelpicker::ModelChoice {
            name: choice.name.clone(),
            r#ref: choice.r#ref.clone(),
            provider: choice.provider.clone(),
            model: choice.model.clone(),
        };
        cmds.push(Command {
            name: choice.r#ref.clone(),
            desc,
            value,
            match_score: Some(Rc::new(move |query: &str| {
                let (s, ok) = modelpicker::score(&picker_choice, query);
                (i64::from(s), ok)
            })),
            kind: CommandKind::Builtin,
        });
    }
    cmds
}

pub(crate) fn visible_assistant_content(content: &str) -> &str {
    content.split("<tool_call>").next().unwrap_or(content)
}

pub(crate) fn split_command(text: &str) -> (&str, &str) {
    let trimmed = text.trim().strip_prefix('/').unwrap_or(text.trim());
    match trimmed.split_once(' ') {
        Some((name, rest)) => (name, rest.trim()),
        None => (trimmed, ""),
    }
}
