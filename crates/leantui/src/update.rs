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
use crate::ui::style::{st_bold, st_error, st_muted, st_warning};
use crate::ui::toolstate::ToolResult;
use crate::ui::transcript::{PendingUserKind, PendingUserMessage};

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
                    return;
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
    pub(crate) fn handle_slash(&mut self, ctx: &Context, text: &str, mode: BusySubmitMode) -> bool {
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
            _ => self.handle_custom_slash(ctx, text, mode),
        }
    }

    /// Tail of `handleSlash`: fork skills, agent commands, then inline skills.
    fn handle_custom_slash(&mut self, ctx: &Context, text: &str, mode: BusySubmitMode) -> bool {
        let Some(app) = self.app.as_ref().cloned() else {
            return false;
        };
        if let Some((skill_name, task)) = app.skill_command_fork(text) {
            self.add_user_echo(text);
            self.start_skill_fork(ctx, &skill_name, &task);
            return true;
        }
        if app.lookup_command(ctx, text).is_some() {
            let resolved = app.resolve_input(ctx, text);
            self.dispatch_user_message(ctx, text, &resolved, mode);
            return true;
        }
        match app.resolve_skill_command(ctx, text) {
            Err(err) => {
                self.add_notice("", &err.to_string(), st_muted());
                true
            }
            Ok(resolved) if !resolved.is_empty() => {
                self.dispatch_user_message(ctx, text, &resolved, mode);
                true
            }
            Ok(_) => false,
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
            self.add_notice(
                "",
                "No previous sessions found in this directory",
                st_muted(),
            );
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
                        let state = Some(self.ev.session_state.clone()
                            as Arc<dyn ruagent_tui::service::SessionStateReader>);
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

        let target = if model_ref == "default" {
            ""
        } else {
            model_ref
        };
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
                        recall: is_recall(ctx),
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
                        recall: is_recall(ctx),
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

    pub(crate) fn start_compact(&mut self, ctx: &Context, prompt: &str) {
        let run_ctx = self.begin_run(ctx);
        if let Some(app) = self.app.as_ref() {
            app.compact_session(&run_ctx, prompt);
        }
    }

    pub(crate) fn start_skill_fork(&mut self, ctx: &Context, name: &str, task: &str) {
        let run_ctx = self.begin_run(ctx);
        if let Some(app) = self.app.as_ref() {
            app.run_skill_fork(&run_ctx, name, task, &[]);
        }
    }

    pub(crate) fn refresh_commands(&mut self, ctx: &Context) {
        let mut cmds = Vec::new();
        for cmd in builtin_commands() {
            if !self.disabled_commands.contains(&cmd.name) {
                cmds.push(cmd);
            }
        }
        if let Some(app) = self.app.as_ref() {
            for (name, c) in app.current_agent_commands(ctx).0 {
                if self.disabled_commands.contains(&name) {
                    continue;
                }
                cmds.push(Command::new(
                    &name,
                    &c.display_text(),
                    "",
                    CommandKind::Agent,
                ));
            }
            for sk in app.current_agent_skills() {
                cmds.push(Command::new(
                    &sk.name,
                    &sk.description,
                    "",
                    CommandKind::Agent,
                ));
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

    pub(crate) fn resolve_confirm(&mut self, req: ResumeRequest) {
        if let Some(app) = self.app.as_ref() {
            app.resume(req);
        }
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

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
    use std::sync::{Arc, Mutex};
    use std::time::Duration;

    use async_trait::async_trait;
    use ruagent_app::app::{App, Opt};
    use ruagent_core::chat::{Message, MessageRole};
    use ruagent_core::context::Context;
    use ruagent_core::tools::{FunctionCall, Tool, ToolCall};
    use ruagent_core::{Error, Result};
    use ruagent_runtime::runtime::modelcatalog::ModelChoice;
    use ruagent_runtime::runtime::{
        CurrentAgentInfo, ElicitationAction, Event, EventSink, QueuedMessage, ResumeRequest,
        Runtime, ERR_UNSUPPORTED,
    };
    use ruagent_runtime::session::store::{InMemorySessionStore, Store};
    use ruagent_runtime::session::{Message as SessionMessage, Session, SharedSession};
    use ruagent_support::effort::Level;
    use ruagent_tui::ansi::strip;
    use ruagent_tui::service::{SessionState, SessionStateReader};
    use tokio::sync::mpsc;

    use super::*;
    use crate::leantui::Model;

    struct CycleThinkingRuntime {
        supports: bool,
        level: Level,
        err_kind: Option<MockErr>,
        cycle_calls: AtomicUsize,
        set_calls: AtomicUsize,
        set_level: Mutex<Option<Level>>,
        run_calls: AtomicUsize,
        follow_ups: Mutex<Vec<QueuedMessage>>,
        steered: Mutex<Vec<QueuedMessage>>,
        models: Vec<ModelChoice>,
        model_ref: Mutex<String>,
        store: Arc<dyn Store>,
    }

    #[derive(Clone, Copy)]
    enum MockErr {
        DiscoveryPending,
        Unsupported,
    }

    impl Default for CycleThinkingRuntime {
        fn default() -> Self {
            Self {
                supports: false,
                level: Level::Medium,
                err_kind: None,
                cycle_calls: AtomicUsize::new(0),
                set_calls: AtomicUsize::new(0),
                set_level: Mutex::new(None),
                run_calls: AtomicUsize::new(0),
                follow_ups: Mutex::new(Vec::new()),
                steered: Mutex::new(Vec::new()),
                models: Vec::new(),
                model_ref: Mutex::new(String::new()),
                store: Arc::new(InMemorySessionStore::new()),
            }
        }
    }

    impl CycleThinkingRuntime {
        fn make_err(&self) -> Option<Error> {
            match self.err_kind? {
                MockErr::DiscoveryPending => {
                    Some(Error::Other(anyhow::anyhow!("discovery pending")))
                }
                MockErr::Unsupported => Some(Error::Other(anyhow::anyhow!("{ERR_UNSUPPORTED}"))),
            }
        }
    }

    #[async_trait]
    impl Runtime for CycleThinkingRuntime {
        fn current_agent_info(&self, _ctx: &Context) -> CurrentAgentInfo {
            CurrentAgentInfo::default()
        }
        fn current_agent_name(&self, _ctx: &Context) -> String {
            "coder".to_string()
        }
        fn set_current_agent(&self, _ctx: &Context, _agent_name: &str) -> Result<()> {
            Ok(())
        }
        async fn current_agent_tools(&self, _ctx: &Context) -> Result<Vec<Tool>> {
            Ok(Vec::new())
        }
        async fn restart_toolset(&self, _ctx: &Context, _name: &str) -> Result<()> {
            Ok(())
        }
        async fn emit_startup_info(
            &self,
            _ctx: &Context,
            _sess: &SharedSession,
            _events: &EventSink,
        ) {
        }
        fn emit_agent_info(&self, _ctx: &Context, _events: &EventSink) {}
        fn reset_startup_info(&self) {}
        fn run_stream(
            &self,
            _ctx: &Context,
            _sess: SharedSession,
        ) -> mpsc::UnboundedReceiver<Event> {
            self.run_calls.fetch_add(1, Ordering::SeqCst);
            let (_tx, rx) = mpsc::unbounded_channel();
            rx
        }
        async fn run(&self, _ctx: &Context, _sess: SharedSession) -> Result<Vec<SessionMessage>> {
            Ok(Vec::new())
        }
        fn resume(&self, _ctx: &Context, _req: ResumeRequest) {}
        fn resume_elicitation(
            &self,
            _ctx: &Context,
            _action: ElicitationAction,
            _content: serde_json::Map<String, serde_json::Value>,
            _elicitation_id: Option<&str>,
        ) -> Result<()> {
            Ok(())
        }
        fn session_store(&self) -> Arc<dyn Store> {
            Arc::clone(&self.store)
        }
        async fn summarize(
            &self,
            _ctx: &Context,
            _sess: &SharedSession,
            _additional_prompt: &str,
            _events: &EventSink,
        ) {
        }
        async fn update_session_title(
            &self,
            _ctx: &Context,
            sess: &SharedSession,
            title: &str,
        ) -> Result<()> {
            sess.write().unwrap().title = title.to_string();
            Ok(())
        }
        fn steer(&self, _ctx: &Context, msg: QueuedMessage) -> Result<()> {
            self.steered.lock().unwrap().push(msg);
            Ok(())
        }
        fn follow_up(&self, _ctx: &Context, msg: QueuedMessage) -> Result<()> {
            self.follow_ups.lock().unwrap().push(msg);
            Ok(())
        }
        fn cancel_steer(&self, id: &str) -> bool {
            let mut s = self.steered.lock().unwrap();
            if let Some(pos) = s.iter().position(|m| m.id == id) {
                s.remove(pos);
                true
            } else {
                false
            }
        }
        fn cancel_follow_up(&self, id: &str) -> bool {
            let mut f = self.follow_ups.lock().unwrap();
            if let Some(pos) = f.iter().position(|m| m.id == id) {
                f.remove(pos);
                true
            } else {
                false
            }
        }
        fn set_agent_model(
            &self,
            _ctx: &Context,
            _agent_name: &str,
            model_ref: &str,
        ) -> Result<()> {
            *self.model_ref.lock().unwrap() = model_ref.to_string();
            Ok(())
        }
        fn cycle_agent_thinking_level(&self, _ctx: &Context, _agent_name: &str) -> Result<Level> {
            self.cycle_calls.fetch_add(1, Ordering::SeqCst);
            if let Some(err) = self.make_err() {
                return Err(err);
            }
            Ok(self.level)
        }
        fn set_agent_thinking_level(
            &self,
            _ctx: &Context,
            _agent_name: &str,
            level: Level,
        ) -> Result<Level> {
            self.set_calls.fetch_add(1, Ordering::SeqCst);
            if let Some(err) = self.make_err() {
                return Err(err);
            }
            *self.set_level.lock().unwrap() = Some(level);
            Ok(level)
        }
        fn available_models(&self, _ctx: &Context) -> Vec<ModelChoice> {
            self.models.clone()
        }
        fn supports_model_switching(&self) -> bool {
            self.supports
        }
    }

    fn bare_model(height: usize) -> Model {
        let mut m = Model::bare(80);
        m.height = height;
        m.r.set_size(80, height);
        m
    }

    fn transcript_text(m: &mut Model, width: usize) -> String {
        let ss = Some(Arc::clone(&m.session_state) as Arc<dyn SessionStateReader>);
        strip(
            &m.screen
                .transcript
                .lines(width, Duration::ZERO, false, ss, &[])
                .join("\n"),
        )
    }

    // TestFirstMessageBangCommandRunsLocally
    #[tokio::test(flavor = "multi_thread")]
    async fn first_message_bang_command_runs_locally() {
        let rt = Arc::new(CycleThinkingRuntime::default());
        let mut m = bare_model(80);
        let ctx = Context::background();
        let app = App::new(&ctx, rt.clone(), Session::new().shared(), []);
        app.start(&ctx);
        let (tx, mut rx) = mpsc::unbounded_channel();
        let app_sub = Arc::clone(&app);
        let ctx_sub = ctx.clone();
        let _sub_thread = std::thread::spawn(move || {
            app_sub.subscribe_with(&ctx_sub, move |ev| {
                let _ = tx.send(ev);
            });
        });
        tokio::time::sleep(Duration::from_millis(20)).await;
        m.app = Some(Arc::clone(&app));

        m.send_first_message(&ctx, "!echo bang", "");

        let mut saw = false;
        while let Ok(Some(ev)) = tokio::time::timeout(Duration::from_secs(5), rx.recv()).await {
            if let Event::ShellOutput {
                command,
                output,
                error,
                done: true,
                ..
            } = ev
            {
                assert_eq!(command, "echo bang");
                assert!(error.is_empty(), "shell error: {error}");
                assert_eq!(output.trim(), "bang");
                saw = true;
                break;
            }
        }
        assert!(saw, "expected ShellOutput done event");
        assert_eq!(rt.run_calls.load(Ordering::SeqCst), 0);
    }

    // TestStartupLoginDiscardsQueuedTasks
    #[test]
    fn startup_login_discards_queued_tasks() {
        let rt = Arc::new(CycleThinkingRuntime::default());
        let mut m = bare_model(100);
        let ctx = Context::background();
        m.app = Some(App::new(&ctx, rt.clone(), Session::new().shared(), []));
        let first = " /login chatgpt ".to_string();
        m.dispatch_startup_messages(
            &ctx,
            Some(&first),
            "unused-attachment.txt",
            &["first task".to_string(), "second task".to_string()],
        );

        assert!(m.queue.is_empty());
        assert!(m.pending_users.is_empty());
        assert_eq!(rt.run_calls.load(Ordering::SeqCst), 0);
        let text = transcript_text(&mut m, 100);
        assert!(text.contains("/login is not available in lean mode"));
        assert!(text.contains("Skipped 2 queued startup"));
    }

    // TestFirstLoginPromptIsHandledLocally
    #[test]
    fn first_login_prompt_is_handled_locally() {
        let rt = Arc::new(CycleThinkingRuntime::default());
        let mut m = bare_model(100);
        let ctx = Context::background();
        m.app = Some(App::new(&ctx, rt.clone(), Session::new().shared(), []));

        m.send_first_message(&ctx, "/login chatgpt", "unused-attachment.txt");

        assert_eq!(rt.run_calls.load(Ordering::SeqCst), 0);
        assert!(!m.busy);
        let text = transcript_text(&mut m, 100);
        assert!(text.contains("/login is not available in lean mode"));
    }

    // TestEffortActionsUseNonBlockingAndHandlePending
    #[test]
    fn effort_actions_use_non_blocking_and_handle_pending() {
        let rt = Arc::new(CycleThinkingRuntime {
            supports: true,
            err_kind: Some(MockErr::DiscoveryPending),
            ..Default::default()
        });
        let mut m = bare_model(24);
        let ctx = Context::background();
        m.app = Some(App::new(&ctx, rt.clone(), Session::new().shared(), []));

        m.handle_cycle_thinking_level(&ctx);
        assert_eq!(rt.cycle_calls.load(Ordering::SeqCst), 1);

        m.handle_set_thinking_level(&ctx, "high");
        assert_eq!(rt.set_calls.load(Ordering::SeqCst), 1);
    }

    // TestSubmitBangCommandRunsImmediatelyWhileBusy
    #[tokio::test(flavor = "multi_thread")]
    async fn submit_bang_command_runs_immediately_while_busy() {
        let rt = Arc::new(CycleThinkingRuntime::default());
        let mut m = bare_model(80);
        let ctx = Context::background();
        let app = App::new(&ctx, rt.clone(), Session::new().shared(), []);
        app.start(&ctx);
        let (tx, mut rx) = mpsc::unbounded_channel();
        let app_sub = Arc::clone(&app);
        let ctx_sub = ctx.clone();
        let _sub_thread = std::thread::spawn(move || {
            app_sub.subscribe_with(&ctx_sub, move |ev| {
                let _ = tx.send(ev);
            });
        });
        tokio::time::sleep(Duration::from_millis(20)).await;
        m.app = Some(Arc::clone(&app));
        m.busy = true;

        m.submit_editor(&ctx, "!echo bang");

        let mut saw = false;
        while let Ok(Some(ev)) = tokio::time::timeout(Duration::from_secs(5), rx.recv()).await {
            if let Event::ShellOutput {
                command,
                output,
                done: true,
                ..
            } = ev
            {
                assert_eq!(command, "echo bang");
                assert_eq!(output.trim(), "bang");
                saw = true;
                break;
            }
        }
        assert!(saw);
        assert_eq!(rt.run_calls.load(Ordering::SeqCst), 0);
        assert!(rt.steered.lock().unwrap().is_empty());
        assert!(m.queue.is_empty());
        assert!(m.busy);
    }

    // TestReadOnlySessionRejectsStartupMessages
    #[test]
    fn read_only_session_rejects_startup_messages() {
        for first in ["!echo hi", "first task", ""] {
            let rt = Arc::new(CycleThinkingRuntime::default());
            let mut m = bare_model(80);
            let ctx = Context::background();
            let sess = Session::new().shared();
            m.app = Some(App::new(
                &ctx,
                rt.clone(),
                Arc::clone(&sess),
                [Opt::ReadOnly],
            ));
            let first_opt = Some(first.to_string());
            m.dispatch_startup_messages(
                &ctx,
                first_opt.as_deref(),
                "attachment.txt",
                &["second task".to_string(), "third task".to_string()],
            );
            assert!(!m.busy);
            assert!(m.queue.is_empty());
            assert!(m.pending_users.is_empty());
            assert!(sess.read().unwrap().own_messages().is_empty());
            assert!(transcript_text(&mut m, 80).contains("This session is read-only."));
        }
    }

    // TestSubmitBangCommandHonorsReadOnlySession
    #[test]
    fn submit_bang_command_honors_read_only_session() {
        let dir = tempfile::tempdir().unwrap();
        let output_path = dir.path().join("bang-output");
        let rt = Arc::new(CycleThinkingRuntime::default());
        let mut m = bare_model(80);
        let ctx = Context::background();
        m.app = Some(App::new(
            &ctx,
            rt.clone(),
            Session::new().shared(),
            [Opt::ReadOnly],
        ));

        m.submit_editor(
            &ctx,
            &format!("!printf bang > \"{}\"", output_path.display()),
        );

        assert!(!output_path.exists());
        assert_eq!(rt.run_calls.load(Ordering::SeqCst), 0);
        assert!(transcript_text(&mut m, 80).contains("This session is read-only."));
    }

    // TestSessionsCommandListsCurrentDirectoryAndResumesSelection
    #[tokio::test(flavor = "multi_thread")]
    async fn sessions_command_lists_current_directory_and_resumes_selection() {
        let store = Arc::new(InMemorySessionStore::new());
        let dir1 = tempfile::tempdir().unwrap();
        let dir2 = tempfile::tempdir().unwrap();
        let working_dir = dir1.path().to_string_lossy().into_owned();
        let other_dir = dir2.path().to_string_lossy().into_owned();

        let mut current = Session::new();
        current.working_dir = working_dir.clone();
        let current_shared = Arc::new(std::sync::RwLock::new(current.clone()));

        let mut resumable = Session::new();
        resumable.working_dir = working_dir.clone();
        resumable.title = "Previous work".to_string();
        resumable.add_message(SessionMessage::user("continue this task"));
        resumable.add_message(SessionMessage::agent(
            "coder",
            Message {
                role: MessageRole::Assistant,
                content: "previous answer".to_string(),
                ..Default::default()
            },
        ));
        let resumable_id = resumable.id.clone();

        let mut other = Session::new();
        other.working_dir = other_dir;
        other.title = "Other directory".to_string();

        let ctx = Context::background();
        store.add_session(&resumable).await.unwrap();
        store.add_session(&other).await.unwrap();

        let rt = Arc::new(CycleThinkingRuntime {
            store,
            ..Default::default()
        });
        let mut m = bare_model(80);
        m.app = Some(App::new(&ctx, rt, current_shared, []));
        m.session_state = Arc::new(SessionState::new(Some(&current)));

        assert!(m.handle_slash(&ctx, "/sessions", BusySubmitMode::Steer));
        assert_eq!(m.screen.editor.text(), "/sessions ");
        assert!(m.screen.autocomplete.active);
        let cmd = m.screen.autocomplete.current().cloned().expect("current");
        assert_eq!(cmd.name, "Previous work");
        let completion = m.screen.autocomplete.completion(&cmd);
        assert_eq!(completion, format!("/sessions {resumable_id}"));

        assert!(m.handle_slash(&ctx, &completion, BusySubmitMode::Steer));
        assert_eq!(
            m.app.as_ref().unwrap().session().read().unwrap().id,
            resumable_id
        );
        let text = transcript_text(&mut m, 80);
        assert!(text.contains("continue this task"));
        assert!(text.contains("previous answer"));
        assert!(!text.contains("Other directory"));
    }

    // TestLoadInitialSessionTranscriptMarksRestoredUserMessages
    #[test]
    fn load_initial_session_transcript_marks_restored_user_messages() {
        let mut sess = Session::new();
        sess.add_message(SessionMessage::user("restored question"));
        sess.add_message(SessionMessage::agent(
            "coder",
            Message {
                role: MessageRole::Assistant,
                content: "restored answer".to_string(),
                ..Default::default()
            },
        ));
        let shared = Arc::new(std::sync::RwLock::new(sess.clone()));
        let mut m = bare_model(80);
        let ctx = Context::background();
        m.app = Some(App::new(
            &ctx,
            Arc::new(CycleThinkingRuntime::default()),
            shared,
            [],
        ));
        m.session_state = Arc::new(SessionState::new(Some(&sess)));
        m.load_initial_session_transcript();

        let ss = Some(Arc::clone(&m.session_state) as Arc<dyn SessionStateReader>);
        let raw = m
            .screen
            .transcript
            .lines(80, Duration::ZERO, false, ss, &[])
            .join("\n");
        assert!(raw.contains("\x1b]133;A;redraw=0\x07"));
        assert!(raw.contains("restored question"));
        assert!(raw.contains("restored answer"));
    }

    // TestLoadSessionTranscriptRestoresToolCalls
    #[test]
    fn load_session_transcript_restores_tool_calls() {
        let mut sess = Session::new();
        sess.add_message(SessionMessage::user("inspect the repository"));
        sess.add_message(SessionMessage::agent(
            "coder",
            Message {
                role: MessageRole::Assistant,
                reasoning_content: "I should inspect the files.".to_string(),
                content: "I found the issue.".to_string(),
                tool_calls: vec![ToolCall {
                    id: "call-1".to_string(),
                    function: FunctionCall {
                        name: "inspect_files".to_string(),
                        arguments: r#"{"path":"pkg/leantui"}"#.to_string(),
                    },
                    ..Default::default()
                }],
                tool_definitions: vec![Tool {
                    name: "inspect_files".to_string(),
                    ..Default::default()
                }],
                ..Default::default()
            },
        ));
        sess.add_message(SessionMessage::agent(
            "coder",
            Message {
                role: MessageRole::Tool,
                tool_call_id: "call-1".to_string(),
                content: "update.go\nview.go".to_string(),
                ..Default::default()
            },
        ));

        let mut m = bare_model(80);
        m.session_state = Arc::new(SessionState::new(Some(&sess)));
        m.load_session_transcript(&sess);

        let text = transcript_text(&mut m, 80);
        assert!(text.contains("inspect the repository"));
        assert!(text.contains("I should inspect the files."));
        assert!(text.contains("I found the issue."));
        assert!(text.contains("inspect_files"));
        assert!(text.contains("pkg/leantui"));
        assert!(text.contains("update.go"));
        assert_eq!(m.screen.transcript.tool_count(), 0);
    }

    // TestSessionsCommandReportsNoSessionsInCurrentDirectory
    #[tokio::test(flavor = "multi_thread")]
    async fn sessions_command_reports_no_sessions_in_current_directory() {
        let store = Arc::new(InMemorySessionStore::new());
        let dir1 = tempfile::tempdir().unwrap();
        let dir2 = tempfile::tempdir().unwrap();
        let mut other = Session::new();
        other.working_dir = dir1.path().to_string_lossy().into_owned();
        let ctx = Context::background();
        store.add_session(&other).await.unwrap();

        let mut current = Session::new();
        current.working_dir = dir2.path().to_string_lossy().into_owned();
        let mut m = bare_model(80);
        m.app = Some(App::new(
            &ctx,
            Arc::new(CycleThinkingRuntime {
                store,
                ..Default::default()
            }),
            Arc::new(std::sync::RwLock::new(current)),
            [],
        ));

        assert!(m.handle_slash(&ctx, "/sessions", BusySubmitMode::Steer));
        assert!(
            transcript_text(&mut m, 80).contains("No previous sessions found in this directory")
        );
        assert!(!m.screen.autocomplete.active);
    }

    // TestSessionsCommandDoesNotSwitchWhileBusy
    #[test]
    fn sessions_command_does_not_switch_while_busy() {
        let current = Session::new();
        let current_id = current.id.clone();
        let mut m = bare_model(80);
        let ctx = Context::background();
        m.app = Some(App::new(
            &ctx,
            Arc::new(CycleThinkingRuntime::default()),
            Arc::new(std::sync::RwLock::new(current)),
            [],
        ));
        m.busy = true;

        assert!(m.handle_slash(&ctx, "/sessions", BusySubmitMode::Steer));
        assert_eq!(
            m.app.as_ref().unwrap().session().read().unwrap().id,
            current_id
        );
        assert!(transcript_text(&mut m, 80).contains("Wait for the current response to finish"));
    }

    // TestShiftTabCyclesThinkingLevel
    #[test]
    fn shift_tab_cycles_thinking_level() {
        let rt = Arc::new(CycleThinkingRuntime {
            supports: true,
            level: Level::High,
            ..Default::default()
        });
        let mut m = bare_model(24);
        let ctx = Context::background();
        m.app = Some(App::new(&ctx, rt.clone(), Session::new().shared(), []));

        m.handle_key(
            &ctx,
            Key {
                typ: KeyType::ShiftTab,
                runes: vec![],
            },
        );

        assert_eq!(rt.cycle_calls.load(Ordering::SeqCst), 1);
        assert_eq!(m.status.thinking, "high");
        assert_eq!(m.screen.transcript.block_count(), 0);
    }

    // TestShiftTabReportsUnsupportedThinkingLevel
    #[test]
    fn shift_tab_reports_unsupported_thinking_level() {
        let rt = Arc::new(CycleThinkingRuntime {
            supports: true,
            err_kind: Some(MockErr::Unsupported),
            ..Default::default()
        });
        let mut m = bare_model(24);
        let ctx = Context::background();
        m.app = Some(App::new(&ctx, rt.clone(), Session::new().shared(), []));

        m.handle_key(
            &ctx,
            Key {
                typ: KeyType::ShiftTab,
                runes: vec![],
            },
        );

        assert_eq!(rt.cycle_calls.load(Ordering::SeqCst), 1);
        assert!(m.status.thinking.is_empty());
        assert_eq!(m.screen.transcript.block_count(), 1);
    }

    // TestEffortCommandSetsThinkingLevel
    #[test]
    fn effort_command_sets_thinking_level() {
        let rt = Arc::new(CycleThinkingRuntime {
            supports: true,
            ..Default::default()
        });
        let mut m = bare_model(24);
        let ctx = Context::background();
        m.app = Some(App::new(&ctx, rt.clone(), Session::new().shared(), []));

        m.handle_set_thinking_level(&ctx, "high");

        assert_eq!(rt.set_calls.load(Ordering::SeqCst), 1);
        assert_eq!(*rt.set_level.lock().unwrap(), Some(Level::High));
        assert_eq!(m.status.thinking, "high");
    }

    // TestEffortCommandRejectsUnknownLevel
    #[test]
    fn effort_command_rejects_unknown_level() {
        let rt = Arc::new(CycleThinkingRuntime {
            supports: true,
            ..Default::default()
        });
        let mut m = bare_model(24);
        let ctx = Context::background();
        m.app = Some(App::new(&ctx, rt.clone(), Session::new().shared(), []));

        m.handle_set_thinking_level(&ctx, "turbo");

        assert_eq!(rt.set_calls.load(Ordering::SeqCst), 0);
        assert!(m.status.thinking.is_empty());
        assert_eq!(m.screen.transcript.block_count(), 1);
    }

    // TestModelCommandSwitchesModel
    #[test]
    fn model_command_switches_model() {
        let rt = Arc::new(CycleThinkingRuntime {
            supports: true,
            ..Default::default()
        });
        let mut m = bare_model(24);
        let ctx = Context::background();
        m.app = Some(App::new(&ctx, rt.clone(), Session::new().shared(), []));

        assert!(m.handle_slash(&ctx, "/model openai/gpt-5", BusySubmitMode::Steer));

        assert_eq!(*rt.model_ref.lock().unwrap(), "openai/gpt-5");
        assert_eq!(m.screen.transcript.block_count(), 1);
    }

    // TestModelCommandOpensModelAutocomplete
    #[test]
    fn model_command_opens_model_autocomplete() {
        let rt = Arc::new(CycleThinkingRuntime {
            supports: true,
            models: vec![
                ModelChoice {
                    name: "GPT 5".to_string(),
                    r#ref: "openai/gpt-5".to_string(),
                    provider: "openai".to_string(),
                    model: "gpt-5".to_string(),
                    is_current: true,
                    is_default: true,
                    ..Default::default()
                },
                ModelChoice {
                    name: "Sonnet".to_string(),
                    r#ref: "anthropic/claude-sonnet-4-6".to_string(),
                    provider: "anthropic".to_string(),
                    model: "claude-sonnet-4-6".to_string(),
                    ..Default::default()
                },
            ],
            ..Default::default()
        });
        let mut m = bare_model(24);
        let ctx = Context::background();
        m.app = Some(App::new(&ctx, rt, Session::new().shared(), []));

        assert!(m.handle_slash(&ctx, "/model", BusySubmitMode::Steer));

        assert_eq!(m.screen.editor.text(), "/model ");
        assert!(m.screen.autocomplete.active);
        let cmd = m.screen.autocomplete.current().cloned().expect("current");
        assert_eq!(cmd.name, "openai/gpt-5");
        assert_eq!(m.screen.autocomplete.completion(&cmd), "/model default");

        assert!(m.screen.autocomplete.sync("/model gpt 5"));
        let cmd = m.screen.autocomplete.current().cloned().expect("current");
        assert_eq!(cmd.name, "openai/gpt-5");
        assert_eq!(m.screen.autocomplete.completion(&cmd), "/model default");
    }

    // TestEscapeInterruptsActiveRun
    #[test]
    fn escape_interrupts_active_run() {
        let mut m = bare_model(24);
        let ctx = Context::background();
        let run_ctx = ctx.child();
        m.busy = true;
        m.run_cancel = Some(run_ctx.clone());
        m.queue.push(PendingUserMessage {
            content: "queued".to_string(),
            ..Default::default()
        });
        m.pending_users.push(PendingUserMessage {
            content: "pending".to_string(),
            ..Default::default()
        });
        m.ignored_user_echoes.push("ignored".to_string());
        m.screen.confirm = Some(crate::ui::screen::ConfirmModel {
            tool: "shell".to_string(),
            view: crate::ui::tool::ToolView::default(),
        });
        m.screen.autocomplete.set_commands(vec![Command::new(
            "help",
            "",
            "",
            CommandKind::Builtin,
        )]);
        m.screen.autocomplete.sync("/h");

        m.handle_key(
            &ctx,
            Key {
                typ: KeyType::Esc,
                runes: vec![],
            },
        );

        assert!(run_ctx.is_cancelled());
        assert!(m.queue.is_empty());
        assert!(m.pending_users.is_empty());
        assert!(m.ignored_user_echoes.is_empty());
        assert!(m.screen.confirm.is_none());
        assert!(m.cancel_marker_pending);
    }

    // TestEscapeWhileIdleDismissesAutocomplete
    #[test]
    fn escape_while_idle_dismisses_autocomplete() {
        let mut m = bare_model(24);
        m.screen.autocomplete.set_commands(vec![Command::new(
            "help",
            "",
            "",
            CommandKind::Builtin,
        )]);
        m.screen.editor.set_text("/h");
        assert!(m.screen.autocomplete.sync("/h"));

        m.handle_key(
            &Context::background(),
            Key {
                typ: KeyType::Esc,
                runes: vec![],
            },
        );

        assert!(!m.screen.autocomplete.active);
        assert!(!m.quitting);
    }

    // TestCompactRejectedWhileRunActive
    #[test]
    fn compact_rejected_while_run_active() {
        let mut m = bare_model(80);
        let ctx = Context::background();
        let sess = Session::new().shared();
        m.app = Some(App::new(
            &ctx,
            Arc::new(CycleThinkingRuntime::default()),
            sess,
            [],
        ));

        let run_ctx = m.begin_run(&ctx);
        assert!(m.handle_slash(&ctx, "/compact", BusySubmitMode::Steer));
        assert!(!run_ctx.is_cancelled());
        assert!(m.busy);
        assert!(transcript_text(&mut m, 80)
            .contains("Wait for the current response to finish before compacting"));
    }

    // TestShiftEnterInsertsNewline
    #[test]
    fn shift_enter_inserts_newline() {
        let mut m = bare_model(24);
        m.screen.editor.set_text("first line");

        m.handle_key(
            &Context::background(),
            Key {
                typ: KeyType::ShiftEnter,
                runes: vec![],
            },
        );

        assert_eq!(m.screen.editor.text(), "first line\n");
    }

    // TestAltEnterWhileBusyQueuesRuntimeFollowUp
    #[test]
    fn alt_enter_while_busy_queues_runtime_follow_up() {
        let rt = Arc::new(CycleThinkingRuntime::default());
        let mut m = bare_model(24);
        let ctx = Context::background();
        m.app = Some(App::new(&ctx, rt.clone(), Session::new().shared(), []));
        m.busy = true;
        m.screen.editor.set_text("do this next");

        m.handle_key(
            &ctx,
            Key {
                typ: KeyType::AltEnter,
                runes: vec![],
            },
        );

        let follow_ups = rt.follow_ups.lock().unwrap();
        assert_eq!(follow_ups.len(), 1);
        assert_eq!(follow_ups[0].content, "do this next");
        assert!(rt.steered.lock().unwrap().is_empty());
        assert!(m.queue.is_empty());
        assert_eq!(m.pending_users.len(), 1);
        let ss = Some(Arc::clone(&m.session_state) as Arc<dyn SessionStateReader>);
        let pending = m.pending_users.clone();
        let joined = m
            .screen
            .transcript
            .lines(80, Duration::ZERO, true, ss, &pending)
            .join("\n");
        assert!(strip(&joined).contains("Follow-up: do this next"));
        assert!(m.screen.editor.is_empty());
    }

    // TestBusyRecallKeepsProvenanceInRuntimeQueues
    #[test]
    fn busy_recall_keeps_provenance_in_runtime_queues() {
        let rt = Arc::new(CycleThinkingRuntime::default());
        let mut m = bare_model(24);
        let ctx = Context::background();
        m.app = Some(App::new(&ctx, rt.clone(), Session::new().shared(), []));
        m.busy = true;

        let recall_ctx = ruagent_runtime::runtime::message_queue::with_recall(&ctx, true);
        m.dispatch_user_message(
            &recall_ctx,
            "job finished",
            "job finished",
            BusySubmitMode::Steer,
        );
        m.dispatch_user_message(
            &recall_ctx,
            "job queued",
            "job queued",
            BusySubmitMode::FollowUp,
        );

        let steered = rt.steered.lock().unwrap();
        assert_eq!(steered.len(), 1);
        assert!(steered[0].recall);
        let follow_ups = rt.follow_ups.lock().unwrap();
        assert_eq!(follow_ups.len(), 1);
        assert!(follow_ups[0].recall);
    }

    // TestOptionUpCancelsPendingSteerAndRestoresEditor
    #[test]
    fn option_up_cancels_pending_steer_and_restores_editor() {
        let rt = Arc::new(CycleThinkingRuntime::default());
        let mut m = bare_model(24);
        let ctx = Context::background();
        m.app = Some(App::new(&ctx, rt.clone(), Session::new().shared(), []));
        m.busy = true;
        m.screen.editor.set_text("turn left");
        m.handle_enter(&ctx);

        m.handle_key(
            &ctx,
            Key {
                typ: KeyType::AltUp,
                runes: vec![],
            },
        );

        assert!(rt.steered.lock().unwrap().is_empty());
        assert!(m.pending_users.is_empty());
        assert_eq!(m.screen.editor.text(), "turn left");
        assert!(m.busy);
    }

    // TestOptionUpCancelsPendingFollowUpAndRestoresEditor
    #[test]
    fn option_up_cancels_pending_follow_up_and_restores_editor() {
        let rt = Arc::new(CycleThinkingRuntime::default());
        let mut m = bare_model(24);
        let ctx = Context::background();
        m.app = Some(App::new(&ctx, rt.clone(), Session::new().shared(), []));
        m.busy = true;
        m.screen.editor.set_text("do this next");
        m.handle_key(
            &ctx,
            Key {
                typ: KeyType::AltEnter,
                runes: vec![],
            },
        );

        m.handle_key(
            &ctx,
            Key {
                typ: KeyType::AltUp,
                runes: vec![],
            },
        );

        assert!(rt.follow_ups.lock().unwrap().is_empty());
        assert!(m.pending_users.is_empty());
        assert_eq!(m.screen.editor.text(), "do this next");
        assert!(m.busy);
    }

    // TestOptionUpCancelsAllPendingMessagesAndConcatenatesThem
    #[test]
    fn option_up_cancels_all_pending_messages_and_concatenates_them() {
        let rt = Arc::new(CycleThinkingRuntime::default());
        let mut m = bare_model(24);
        let ctx = Context::background();
        m.app = Some(App::new(&ctx, rt.clone(), Session::new().shared(), []));
        m.busy = true;

        m.screen.editor.set_text("first steer");
        m.handle_enter(&ctx);
        m.screen.editor.set_text("then follow up");
        m.handle_key(
            &ctx,
            Key {
                typ: KeyType::AltEnter,
                runes: vec![],
            },
        );
        m.screen.editor.set_text("second steer");
        m.handle_enter(&ctx);

        m.handle_key(
            &ctx,
            Key {
                typ: KeyType::AltUp,
                runes: vec![],
            },
        );

        assert!(rt.steered.lock().unwrap().is_empty());
        assert!(rt.follow_ups.lock().unwrap().is_empty());
        assert!(m.pending_users.is_empty());
        assert_eq!(
            m.screen.editor.text(),
            "first steer\nthen follow up\nsecond steer"
        );
        assert!(m.busy);
    }

    // TestOptionUpRestoresOnlyMessagesStillCancelable
    #[test]
    fn option_up_restores_only_messages_still_cancelable() {
        let rt = Arc::new(CycleThinkingRuntime::default());
        let mut m = bare_model(24);
        let ctx = Context::background();
        m.app = Some(App::new(&ctx, rt.clone(), Session::new().shared(), []));
        m.busy = true;
        m.pending_users = vec![
            PendingUserMessage {
                id: "consumed".to_string(),
                display: "already sent".to_string(),
                content: String::new(),
                kind: PendingUserKind::Steer,
                recall: false,
            },
            PendingUserMessage {
                id: "pending".to_string(),
                display: "still pending".to_string(),
                content: String::new(),
                kind: PendingUserKind::FollowUp,
                recall: false,
            },
        ];
        rt.follow_ups.lock().unwrap().push(QueuedMessage {
            id: "pending".to_string(),
            content: "still pending".to_string(),
            ..Default::default()
        });

        m.handle_key(
            &ctx,
            Key {
                typ: KeyType::AltUp,
                runes: vec![],
            },
        );

        assert!(rt.follow_ups.lock().unwrap().is_empty());
        assert_eq!(m.screen.editor.text(), "still pending");
        assert_eq!(
            m.pending_users,
            vec![PendingUserMessage {
                id: "consumed".to_string(),
                display: "already sent".to_string(),
                content: String::new(),
                kind: PendingUserKind::Steer,
                recall: false,
            }]
        );
    }

    // TestEditorSubmitWhileBusySteersAndRendersAtStreamEnd
    #[test]
    fn editor_submit_while_busy_steers_and_renders_at_stream_end() {
        let rt = Arc::new(CycleThinkingRuntime::default());
        let mut m = bare_model(24);
        let ctx = Context::background();
        m.app = Some(App::new(&ctx, rt.clone(), Session::new().shared(), []));
        m.busy = true;
        m.screen
            .transcript
            .append_assistant("assistant is still streaming");
        m.screen.editor.set_text("turn left");

        m.handle_enter(&ctx);

        let steered = rt.steered.lock().unwrap();
        assert_eq!(steered.len(), 1);
        assert_eq!(steered[0].content, "turn left");
        assert!(m.queue.is_empty());
        assert_eq!(m.pending_users.len(), 1);

        let ss = Some(Arc::clone(&m.session_state) as Arc<dyn SessionStateReader>);
        let pending = m.pending_users.clone();
        let joined = strip(
            &m.screen
                .transcript
                .lines(80, Duration::ZERO, true, ss, &pending)
                .join("\n"),
        );
        assert!(joined.contains("Steering: turn left"));
        let assistant_at = joined.find("assistant is still streaming").unwrap();
        let steer_at = joined.find("turn left").unwrap();
        assert!(assistant_at < steer_at);
    }

    /// Both /copy tests swap the process-wide clipboard writer.
    static CLIPBOARD_SWAP: std::sync::Mutex<()> = std::sync::Mutex::new(());

    // TestCopyCommandCopiesLastAssistantResponse
    #[test]
    fn copy_command_copies_last_assistant_response() {
        let _swap = CLIPBOARD_SWAP.lock().unwrap_or_else(|e| e.into_inner());
        let mut sess = Session::new();
        sess.add_message(SessionMessage::user("question"));
        sess.add_message(SessionMessage::agent(
            "coder",
            Message {
                role: MessageRole::Assistant,
                content: "the last response".to_string(),
                ..Default::default()
            },
        ));
        let mut m = bare_model(80);
        let ctx = Context::background();
        m.app = Some(App::new(
            &ctx,
            Arc::new(CycleThinkingRuntime::default()),
            sess.shared(),
            [],
        ));

        let copied = Arc::new(Mutex::new(String::new()));
        let copied_clone = Arc::clone(&copied);
        let _guard = clipboard::set_writer_for_test(move |text| {
            *copied_clone.lock().unwrap() = text.to_string();
            Ok(())
        });

        assert!(m.handle_slash(&ctx, "/copy", BusySubmitMode::Steer));
        assert_eq!(*copied.lock().unwrap(), "the last response");
        assert!(transcript_text(&mut m, 80).contains("Last response copied to clipboard."));
    }

    // TestCopyCommandReportsMissingAssistantResponse
    #[test]
    fn copy_command_reports_missing_assistant_response() {
        let _swap = CLIPBOARD_SWAP.lock().unwrap_or_else(|e| e.into_inner());
        let mut m = bare_model(80);
        let ctx = Context::background();
        m.app = Some(App::new(
            &ctx,
            Arc::new(CycleThinkingRuntime::default()),
            Session::new().shared(),
            [],
        ));
        m.post = Some(Arc::new(|_| panic!("no background work expected")));

        let called = Arc::new(AtomicBool::new(false));
        let called_clone = Arc::clone(&called);
        let _guard = clipboard::set_writer_for_test(move |_| {
            called_clone.store(true, Ordering::SeqCst);
            Ok(())
        });

        assert!(m.handle_slash(&ctx, "/copy", BusySubmitMode::Steer));
        assert!(!called.load(Ordering::SeqCst));
        assert!(transcript_text(&mut m, 80).contains("No assistant response to copy."));
    }

    // TestSlashModelFallback
    #[test]
    fn slash_model_fallback() {
        for key in [KeyType::Enter, KeyType::Tab] {
            let rt = Arc::new(CycleThinkingRuntime {
                supports: true,
                models: vec![ModelChoice {
                    name: "Sonnet".to_string(),
                    r#ref: "anthropic/claude-sonnet-4-6".to_string(),
                    provider: "anthropic".to_string(),
                    model: "claude-sonnet-4-6".to_string(),
                    ..Default::default()
                }],
                ..Default::default()
            });
            let mut m = bare_model(24);
            let ctx = Context::background();
            m.app = Some(App::new(&ctx, rt.clone(), Session::new().shared(), []));
            m.refresh_commands(&ctx);

            m.handle_key(
                &ctx,
                Key {
                    typ: KeyType::Rune,
                    runes: "/sonnet".chars().collect(),
                },
            );
            assert!(m.screen.autocomplete.active);
            m.handle_key(
                &ctx,
                Key {
                    typ: key,
                    runes: vec![],
                },
            );
            if key == KeyType::Tab {
                assert_eq!(
                    m.screen.editor.text(),
                    "/model anthropic/claude-sonnet-4-6 "
                );
                m.handle_key(
                    &ctx,
                    Key {
                        typ: KeyType::Enter,
                        runes: vec![],
                    },
                );
            }
            assert_eq!(*rt.model_ref.lock().unwrap(), "anthropic/claude-sonnet-4-6");
        }
    }

    // TestSlashModelFallbackDisabled
    #[test]
    fn slash_model_fallback_disabled() {
        let rt = Arc::new(CycleThinkingRuntime {
            supports: true,
            models: vec![ModelChoice {
                r#ref: "openai/gpt-5".to_string(),
                model: "gpt-5".to_string(),
                ..Default::default()
            }],
            ..Default::default()
        });
        let mut m = bare_model(24);
        let ctx = Context::background();
        m.app = Some(App::new(&ctx, rt, Session::new().shared(), []));
        m.disabled_commands.insert("model".to_string());
        m.refresh_commands(&ctx);

        assert!(!m.screen.autocomplete.sync("/gpt"));
    }

    // TestLoginCommandShowsUnavailableNoticeWithoutSendingToAgent
    #[test]
    fn login_command_shows_unavailable_notice_without_sending_to_agent() {
        for input in ["/login", "/login chatgpt"] {
            let rt = Arc::new(CycleThinkingRuntime::default());
            let mut m = bare_model(100);
            let ctx = Context::background();
            m.app = Some(App::new(&ctx, rt.clone(), Session::new().shared(), []));

            m.submit(
                &ctx,
                input,
                SubmitOptions {
                    from_editor: true,
                    busy_mode: BusySubmitMode::Steer,
                },
            );

            assert_eq!(rt.run_calls.load(Ordering::SeqCst), 0);
            let text = transcript_text(&mut m, 100);
            assert!(text.contains("/login is not available in lean mode"));
            assert!(text.contains("docker agent setup"));
        }
    }

    // TestLogoutCommandShowsUnavailableNoticeWithoutSendingToAgent
    #[test]
    fn logout_command_shows_unavailable_notice_without_sending_to_agent() {
        for (input, want_notice) in [
            ("/login", "/login is not available in lean mode"),
            ("/login chatgpt", "/login is not available in lean mode"),
            ("/logout", "/logout is not available in lean mode"),
            ("/logout chatgpt", "/logout is not available in lean mode"),
        ] {
            let rt = Arc::new(CycleThinkingRuntime::default());
            let mut m = bare_model(100);
            let ctx = Context::background();
            m.app = Some(App::new(&ctx, rt.clone(), Session::new().shared(), []));

            m.submit(
                &ctx,
                input,
                SubmitOptions {
                    from_editor: true,
                    busy_mode: BusySubmitMode::Steer,
                },
            );

            assert_eq!(rt.run_calls.load(Ordering::SeqCst), 0);
            assert!(!m.busy);
            let text = transcript_text(&mut m, 100);
            assert!(text.contains(want_notice));
            assert!(text.contains("--lean"));

            let rt2 = Arc::new(CycleThinkingRuntime::default());
            let mut m2 = bare_model(100);
            m2.app = Some(App::new(&ctx, rt2.clone(), Session::new().shared(), []));
            m2.dispatch_startup_messages(&ctx, Some(input), "", &["must not run".to_string()]);
            assert_eq!(rt2.run_calls.load(Ordering::SeqCst), 0);
            assert!(!m2.busy);
            assert!(m2.queue.is_empty());
            let text2 = transcript_text(&mut m2, 100);
            assert!(text2.contains("Skipped 1 queued startup"));
            assert!(text2.contains(want_notice));
        }
    }

    // ---- title_test.go remaining cases (2 tests) ----

    // TestNewSessionResetsWindowTitleOnlyAfterSet
    #[test]
    fn new_session_resets_window_title_only_after_set() {
        let mut m = bare_model(24);
        let ctx = Context::background();
        m.app = Some(App::new(
            &ctx,
            Arc::new(CycleThinkingRuntime::default()),
            Session::new().shared(),
            [],
        ));
        m.post = Some(Arc::new(|_| panic!("no background work expected")));

        let titles = Arc::new(Mutex::new(Vec::new()));
        let titles_clone = Arc::clone(&titles);
        m.set_window_title = Some(Box::new(move |t| {
            titles_clone.lock().unwrap().push(t.to_string());
        }));

        assert!(m.handle_slash(&ctx, "/new", BusySubmitMode::Steer));
        assert!(titles.lock().unwrap().is_empty());

        m.apply_session_title("Investigate leak");
        assert!(m.handle_slash(&ctx, "/new", BusySubmitMode::Steer));
        assert_eq!(
            *titles.lock().unwrap(),
            vec![
                "docker agent: Investigate leak".to_string(),
                "docker agent".to_string()
            ]
        );
        assert!(m.session_state.session_title().is_empty());
    }

    // TestResumeSessionUpdatesWindowTitle
    #[tokio::test(flavor = "multi_thread")]
    async fn resume_session_updates_window_title() {
        let dir = tempfile::tempdir().unwrap();
        let dir_str = dir.path().to_string_lossy().into_owned();
        let store = Arc::new(InMemorySessionStore::new());

        let mut titled = Session::new();
        titled.working_dir = dir_str.clone();
        titled.title = "Refactor parser".to_string();
        let titled_id = titled.id.clone();

        let mut untitled = Session::new();
        untitled.working_dir = dir_str.clone();
        let untitled_id = untitled.id.clone();

        store.add_session(&titled).await.unwrap();
        store.add_session(&untitled).await.unwrap();

        let mut current = Session::new();
        current.working_dir = dir_str;
        let ctx = Context::background();
        let mut m = bare_model(24);
        m.app = Some(App::new(
            &ctx,
            Arc::new(CycleThinkingRuntime {
                store,
                ..Default::default()
            }),
            current.shared(),
            [],
        ));

        let titles = Arc::new(Mutex::new(Vec::new()));
        let titles_clone = Arc::clone(&titles);
        m.set_window_title = Some(Box::new(move |t| {
            titles_clone.lock().unwrap().push(t.to_string());
        }));

        m.resume_session(&ctx, &titled_id);
        assert_eq!(
            *titles.lock().unwrap(),
            vec!["docker agent: Refactor parser".to_string()]
        );

        m.resume_session(&ctx, &untitled_id);
        assert_eq!(
            *titles.lock().unwrap(),
            vec![
                "docker agent: Refactor parser".to_string(),
                "docker agent".to_string()
            ]
        );
    }

    // ---- settings_test.go remaining case ----

    // TestSettingsBusySendModeQueuesMessages
    #[test]
    fn settings_busy_send_mode_queues_messages() {
        let rt = Arc::new(CycleThinkingRuntime::default());
        let mut m = bare_model(80);
        let ctx = Context::background();
        m.app = Some(App::new(&ctx, rt.clone(), Session::new().shared(), []));
        m.busy = true;
        m.send_mode = SendMode::Queue;

        m.submit_editor(&ctx, "next task");

        assert!(rt.steered.lock().unwrap().is_empty());
        assert_eq!(m.queue.len(), 1);
        assert_eq!(m.queue[0].content, "next task");
    }

    // ---- side_query_test.go remaining case ----

    // TestBtwUnavailableRuntimeReportsError
    #[test]
    fn btw_unavailable_runtime_reports_error() {
        let mut m = bare_model(24);
        let ctx = Context::background();
        m.app = Some(App::new(
            &ctx,
            Arc::new(CycleThinkingRuntime::default()),
            Session::new().shared(),
            [],
        ));
        m.post = Some(Arc::new(|_| panic!("no background work expected")));

        assert!(m.handle_slash(&ctx, "/btw what is this?", BusySubmitMode::Steer));
        assert!(transcript_text(&mut m, 80).contains("/btw is not available for this runtime"));
    }
}

#[cfg(test)]
mod confirm_tests {
    use super::*;
    use std::sync::Mutex;

    use async_trait::async_trait;
    use ruagent_runtime::runtime::event::AgentContext;
    use ruagent_runtime::runtime::{CurrentAgentInfo, EventSink, Runtime};
    use ruagent_runtime::session::store::{InMemorySessionStore, Store};
    use ruagent_runtime::session::{Message as SessionMessage, Session};
    use tokio::sync::mpsc;

    use crate::events::{LeanEvent, LeanEventInner};

    struct ConfirmMockRuntime {
        store: Arc<dyn Store>,
        resumed: Mutex<Vec<ResumeRequest>>,
    }

    #[async_trait]
    impl Runtime for ConfirmMockRuntime {
        fn current_agent_name(&self, _ctx: &Context) -> String {
            "root".into()
        }
        fn current_agent_info(&self, _ctx: &Context) -> CurrentAgentInfo {
            CurrentAgentInfo {
                name: "root".into(),
                ..Default::default()
            }
        }
        fn set_current_agent(&self, _ctx: &Context, _name: &str) -> ruagent_core::Result<()> {
            Ok(())
        }
        async fn current_agent_tools(&self, _ctx: &Context) -> ruagent_core::Result<Vec<Tool>> {
            Ok(Vec::new())
        }
        async fn restart_toolset(&self, _ctx: &Context, _name: &str) -> ruagent_core::Result<()> {
            Ok(())
        }
        async fn emit_startup_info(
            &self,
            _ctx: &Context,
            _sess: &ruagent_runtime::session::SharedSession,
            _sink: &EventSink,
        ) {
        }
        fn emit_agent_info(&self, _ctx: &Context, _sink: &EventSink) {}
        fn reset_startup_info(&self) {}
        fn session_store(&self) -> Arc<dyn Store> {
            Arc::clone(&self.store)
        }
        fn run_stream(
            &self,
            _ctx: &Context,
            _sess: ruagent_runtime::session::SharedSession,
        ) -> mpsc::UnboundedReceiver<ruagent_runtime::runtime::Event> {
            let (_tx, rx) = mpsc::unbounded_channel();
            rx
        }
        async fn run(
            &self,
            _ctx: &Context,
            _sess: ruagent_runtime::session::SharedSession,
        ) -> ruagent_core::Result<Vec<SessionMessage>> {
            Ok(Vec::new())
        }
        fn resume(&self, _ctx: &Context, req: ResumeRequest) {
            self.resumed.lock().unwrap().push(req);
        }
        fn resume_elicitation(
            &self,
            _ctx: &Context,
            _action: ruagent_runtime::runtime::resume::ElicitationAction,
            _content: serde_json::Map<String, serde_json::Value>,
            _elicitation_id: Option<&str>,
        ) -> ruagent_core::Result<()> {
            Ok(())
        }
        async fn summarize(
            &self,
            _ctx: &Context,
            _sess: &ruagent_runtime::session::SharedSession,
            _prompt: &str,
            _sink: &EventSink,
        ) {
        }
        async fn update_session_title(
            &self,
            _ctx: &Context,
            _sess: &ruagent_runtime::session::SharedSession,
            _title: &str,
        ) -> ruagent_core::Result<()> {
            Ok(())
        }
    }

    #[test]
    fn confirm_key_resumes_app_and_clears_prompt() {
        let ctx = Context::background();
        let cases = [
            ('y', ResumeRequest::approve()),
            ('a', ResumeRequest::approve_tool("shell")),
            ('b', ResumeRequest::approve_balanced()),
            ('s', ResumeRequest::approve_autonomous()),
            ('n', ResumeRequest::reject("rejected by user")),
        ];

        for (ch, want) in cases {
            let rt = Arc::new(ConfirmMockRuntime {
                store: Arc::new(InMemorySessionStore::new()),
                resumed: Mutex::new(Vec::new()),
            });
            let runtime: Arc<dyn Runtime> = rt.clone();
            let sess = Session::new().shared();
            let app = ruagent_app::app::App::new(&ctx, runtime, sess, Vec::new());

            let mut m = Model::bare(80);
            m.app = Some(app);

            m.handle_event(
                &ctx,
                LeanEvent {
                    generation: 0,
                    inner: LeanEventInner::Runtime(Box::new(
                        ruagent_runtime::runtime::Event::ToolCallConfirmation {
                            ctx: AgentContext {
                                agent_name: "root".into(),
                                timestamp: Default::default(),
                            },
                            tool_call: ToolCall {
                                id: "tc1".into(),
                                function: FunctionCall {
                                    name: "shell".into(),
                                    arguments: r#"{"cmd":"ls crates | wc -l"}"#.into(),
                                },
                                ..Default::default()
                            },
                            tool_definition: Tool {
                                name: "shell".into(),
                                ..Default::default()
                            },
                            metadata: Default::default(),
                        },
                    )),
                    valid: None,
                },
            );
            assert!(
                m.ev.screen.confirm.is_some(),
                "key {ch}: confirm prompt must open"
            );

            m.handle_key(
                &ctx,
                Key {
                    typ: KeyType::Rune,
                    runes: vec![ch],
                },
            );
            assert!(
                m.ev.screen.confirm.is_none(),
                "key {ch}: confirm prompt must close"
            );
            assert_eq!(*rt.resumed.lock().unwrap(), vec![want], "key {ch}");
        }
    }
}
