//! Port of `docker-agent/pkg/leantui/events.go`: runtime event dispatch,
//! stream/session lifecycle, tool-call tracking, and status/title updates.

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use ruagent_core::chat::MessageRole;
use ruagent_core::context::Context;
use ruagent_core::tools::{FunctionCall, Tool, ToolCall, ToolCallResult};
use ruagent_platform::userconfig;
use ruagent_runtime::runtime::event::{AgentDetails, Event};
use ruagent_runtime::session::title::TitleSource;
use ruagent_support::programstatus::{Session as StatusSession, SessionEvent};
use ruagent_support::sound;
use ruagent_tools::builtin::shell::TOOL_NAME_SHELL;
use ruagent_tui::lipgloss::Style;
use ruagent_tui::service::{SessionState, SessionStateReader, SessionTitleEvent};
use ruagent_tui::streamcontent::{Streams as SessionStreams, Tracker as ContentIdentityTracker};
use ruagent_tui::types::ToolStatus;

use crate::elicitation::{handle_authorization, ElicitationQueue, ElicitationRequest};
use crate::leantui::format_window_title;
use crate::side_query::SideQueryDone;
use crate::ui::image::InlineImage;
use crate::ui::render::{render_notice_lines, render_user_lines};
use crate::ui::screen::{ConfirmModel, Screen};
use crate::ui::status::StatusModel;
use crate::ui::style::{st_error, st_muted, st_warning};
use crate::ui::tool::{ensure_tool_definition, render_tool_output, ToolView};
use crate::ui::toolstate::ToolResult;
use crate::ui::transcript::PendingUserMessage;
use crate::ui::usage::UsageTracker;
use crate::usage::{
    apply_usage_snapshot, set_token_usage, track_stream_started, track_stream_stopped,
};
use ruagent_tui::components::completion::Item as CompletionItem;

/// Wrapper around internal and runtime events carrying generation + validity
/// guards (`leanEvent`).
pub struct LeanEvent {
    pub generation: u64,
    pub inner: LeanEventInner,
    pub valid: Option<Box<dyn Fn() -> bool + Send + Sync>>,
}

/// All event payloads handled by `handle_event`.
pub enum LeanEventInner {
    Runtime(Box<Event>),
    SideQueryDone(SideQueryDone),
    FileCompletionsLoaded(Vec<CompletionItem>),
    SendMsg {
        content: String,
        recall: bool,
        bypass_queue: bool,
    },
}

/// Pending tool confirmation payload (`model.confirmationEvent`).
#[derive(Debug, Clone)]
pub struct ToolConfirmationData {
    pub tool_call: ToolCall,
    pub tool_definition: Tool,
    pub agent_name: String,
    pub metadata: BTreeMap<String, String>,
}

/// Callbacks from `handle_event` into the outer controller (`update.rs` / `leantui.rs`).
pub struct EventHooks<'a> {
    pub set_window_title: &'a mut dyn FnMut(&str),
    pub play_sound: Option<&'a mut dyn FnMut(sound::Event)>,
    pub refresh_commands: &'a mut dyn FnMut(),
    pub start_run: &'a mut dyn FnMut(&str, bool),
    pub quit: &'a mut dyn FnMut(),
    pub handle_side_query_done: &'a mut dyn FnMut(SideQueryDone),
    pub handle_send_msg: &'a mut dyn FnMut(String, bool, bool),
    pub handle_unsupported_auth_slash: &'a mut dyn FnMut(&str) -> bool,
    pub is_current_operation: Option<&'a dyn Fn(&Event) -> bool>,
    pub should_exit_after_first_response: &'a dyn Fn() -> bool,
}

impl Default for EventHooks<'_> {
    fn default() -> Self {
        unreachable!("use EventHooks::noop() in tests")
    }
}

/// Event-handling slice of the lean TUI controller state.
pub struct EventState {
    pub screen: Screen,
    pub status: StatusModel,
    pub session_state: Arc<SessionState>,
    pub usage: UsageTracker,
    pub content_identity: ContentIdentityTracker,
    pub session_streams: SessionStreams,
    pub status_session: StatusSession,
    pub elicitations: ElicitationQueue,
    pub confirmation_event: Option<ToolConfirmationData>,
    pub queue: Vec<PendingUserMessage>,
    pub pending_users: Vec<PendingUserMessage>,
    pub ignored_user_echoes: Vec<String>,
    pub stream_depth: usize,
    pub stream_start_time: Option<Instant>,
    pub busy: bool,
    pub cancel_marker_pending: bool,
    pub render_images: bool,
    pub program_status: bool,
    pub event_generation: Arc<AtomicU64>,
    pub app_name: String,
    pub root_session_id: String,
    pub session_title: String,
    pub last_window_title: String,
    pub run_cancelled: bool,
}

impl EventState {
    pub fn new(working_dir: &str, branch: &str, editor_placeholder: &str) -> Self {
        Self {
            screen: Screen::new(working_dir, branch, editor_placeholder, None),
            status: StatusModel {
                working_dir: working_dir.to_string(),
                branch: branch.to_string(),
                ..Default::default()
            },
            session_state: Arc::new(SessionState::new(None)),
            usage: UsageTracker::new(),
            content_identity: ContentIdentityTracker::default(),
            session_streams: SessionStreams::default(),
            status_session: StatusSession::new(),
            elicitations: ElicitationQueue::new(),
            confirmation_event: None,
            queue: Vec::new(),
            pending_users: Vec::new(),
            ignored_user_echoes: Vec::new(),
            stream_depth: 0,
            stream_start_time: None,
            busy: false,
            cancel_marker_pending: false,
            render_images: false,
            program_status: false,
            event_generation: Arc::new(AtomicU64::new(0)),
            app_name: String::new(),
            root_session_id: String::new(),
            session_title: String::new(),
            last_window_title: String::new(),
            run_cancelled: false,
        }
    }

    pub fn add_notice(&mut self, prefix: &str, text: &str, style: Style) {
        let p = prefix.to_string();
        let t = text.to_string();
        self.screen
            .transcript
            .add_block(move |w| render_notice_lines(&p, &t, w, style.clone()));
    }

    pub fn add_user_echo(&mut self, text: &str) {
        let t = text.to_string();
        self.screen
            .transcript
            .add_block(move |w| render_user_lines(&t, w));
    }

    pub fn apply_session_title(&mut self, title: &str, set_window_title: &mut dyn FnMut(&str)) {
        let trimmed = title.trim();
        self.session_title = trimmed.to_string();
        let next = format_window_title(&self.app_name, trimmed);
        if next != self.last_window_title {
            self.last_window_title = next.clone();
            set_window_title(&next);
        }
    }

    fn content_session<'a>(&'a self, session_id: &'a str) -> &'a str {
        if session_id.is_empty() && !self.root_session_id.is_empty() {
            &self.root_session_id
        } else {
            session_id
        }
    }

    fn is_sub_session_event(&self, session_id: &str) -> bool {
        !session_id.is_empty()
            && !self.root_session_id.is_empty()
            && session_id != self.root_session_id
    }

    fn consume_ignored_user_echo(&mut self, msg: &str) -> bool {
        if let Some(pos) = self.ignored_user_echoes.iter().position(|m| m == msg) {
            self.ignored_user_echoes.remove(pos);
            true
        } else {
            false
        }
    }

    fn consume_pending_user(
        &mut self,
        kind: crate::ui::transcript::PendingUserKind,
        content: &str,
    ) -> Option<PendingUserMessage> {
        let pos = self
            .pending_users
            .iter()
            .position(|p| p.kind == kind && p.content == content)?;
        Some(self.pending_users.remove(pos))
    }

    /// `handleEvent`: applies a `LeanEvent` (checking generation + validity).
    pub fn handle_lean_event(
        &mut self,
        ctx: &Context,
        routed: LeanEvent,
        hooks: &mut EventHooks<'_>,
    ) {
        if let Some(valid) = &routed.valid {
            if !valid() {
                return;
            }
        }
        if routed.generation != self.event_generation.load(Ordering::SeqCst) {
            return;
        }
        match routed.inner {
            LeanEventInner::Runtime(ev) => self.handle_runtime_event(ctx, *ev, hooks),
            LeanEventInner::SideQueryDone(done) => (hooks.handle_side_query_done)(done),
            LeanEventInner::FileCompletionsLoaded(items) => {
                self.screen.autocomplete.set_files(items);
                let text = self.screen.editor.text();
                self.screen.autocomplete.sync(&text);
            }
            LeanEventInner::SendMsg {
                content,
                recall,
                bypass_queue,
            } => (hooks.handle_send_msg)(content, recall, bypass_queue),
        }
    }

    /// Applies a raw `runtime::Event`.
    pub fn handle_runtime_event(&mut self, _ctx: &Context, ev: Event, hooks: &mut EventHooks<'_>) {
        if let Some(check) = hooks.is_current_operation {
            if !check(&ev) {
                return;
            }
        }
        if self.program_status {
            if let Some(se) = to_session_event(&ev) {
                let root = self.root_session_id.clone();
                self.status_session.apply(&root, se);
            }
        }
        match ev {
            Event::StreamStarted { session_id, .. } => {
                let sid = self.content_session(&session_id).to_string();
                self.content_identity.finish(&sid);
                self.session_streams.start(&sid);
                if self.stream_depth == 0 {
                    self.stream_start_time = Some(Instant::now());
                }
                self.stream_depth += 1;
                self.busy = true;
                track_stream_started(&mut self.usage, &mut self.status, &sid);
            }
            Event::UserMessage { message, .. } => {
                self.handle_user_message_event(&message);
            }
            Event::SessionRecovered { session_id, .. } => {
                if !session_id.is_empty() && session_id != self.root_session_id {
                    return;
                }
                let ss: Arc<dyn SessionStateReader> = self.session_state.clone();
                self.screen.transcript.complete_stream();
                self.screen
                    .transcript
                    .finalize_tools(ToolStatus::Error, Some(ss));
                self.stream_depth = 0;
                self.session_streams.reset();
                let sid = self.content_session(&session_id).to_string();
                self.usage.recover_idle(&sid);
                apply_usage_snapshot(&self.usage, &mut self.status);
                self.busy = false;
                self.run_cancelled = false;
                self.cancel_marker_pending = false;
                self.screen.confirm = None;
                self.status.compacting = false;
                self.content_identity.finish(&sid);
            }
            Event::StreamStopped {
                session_id, reason, ..
            } => {
                let sid = self.content_session(&session_id).to_string();
                self.content_identity.finish(&sid);
                if self.session_streams.stop(&sid) {
                    self.screen.transcript.complete_session(&sid);
                }
                track_stream_stopped(&mut self.usage, &mut self.status);
                self.stream_depth = self.stream_depth.saturating_sub(1);
                if self.stream_depth > 0 {
                    return;
                }
                let root = self.root_session_id.clone();
                self.status_session.finish_setup(&root, &reason);
                self.notify_stream_stopped(&reason, hooks);
                self.handle_stream_stopped(hooks);
            }
            Event::AgentChoiceReasoningReset {
                session_id,
                message_id,
                ..
            } => {
                let sid = self.content_session(&session_id).to_string();
                let id = self.content_identity.resolve(&sid, &message_id);
                self.screen.transcript.reset_reasoning_content(&id);
            }
            Event::AgentChoiceReasoning {
                content,
                session_id,
                message_id,
                ..
            } => {
                let sid = self.content_session(&session_id).to_string();
                let id = self.content_identity.resolve(&sid, &message_id);
                self.screen
                    .transcript
                    .append_reasoning_content(id, &content);
            }
            Event::AgentChoice {
                content,
                session_id,
                message_id,
                ..
            } => {
                let sid = self.content_session(&session_id).to_string();
                let id = self.content_identity.resolve(&sid, &message_id);
                self.screen
                    .transcript
                    .append_assistant_content(id, &content);
            }
            Event::MessageAdded {
                session_id,
                message,
                ..
            } => {
                let Some(msg) = *message else {
                    return;
                };
                if msg.implicit || msg.message.role != MessageRole::Assistant {
                    return;
                }
                let sid = self.content_session(&session_id).to_string();
                let identity = self.content_identity.resolve(&sid, &msg.message.message_id);
                let visible = visible_assistant_content(&msg.message.content);
                self.screen
                    .transcript
                    .reconcile_assistant_content(&identity, visible);
                self.screen.transcript.complete_message(&identity);
                self.content_identity.finish(&sid);
            }
            Event::ToolCallsRetracted { tool_call_ids, .. } => {
                for id in &tool_call_ids {
                    self.screen.transcript.remove_tool(id);
                }
            }
            Event::PartialToolCall {
                ctx: agent_ctx,
                tool_call,
                tool_definition,
            } => {
                self.screen.transcript.flush_pending();
                let def = tool_definition.unwrap_or_else(|| Tool {
                    name: tool_call.function.name.clone(),
                    ..Default::default()
                });
                self.screen.transcript.upsert_tool(
                    &agent_ctx.agent_name,
                    tool_call,
                    def,
                    ToolStatus::Pending,
                );
            }
            Event::ToolCall {
                ctx: agent_ctx,
                tool_call,
                tool_definition,
            } => {
                self.screen.transcript.flush_pending();
                self.screen.transcript.upsert_tool(
                    &agent_ctx.agent_name,
                    tool_call,
                    tool_definition,
                    ToolStatus::Running,
                );
            }
            Event::ToolCallOutput {
                tool_call_id,
                output,
                ..
            } => {
                if let Some(tv) = self.screen.transcript.tool_mut(&tool_call_id) {
                    if let Some(msg) = tv.message_mut() {
                        msg.append_tool_output(&output);
                        if msg.tool_status == ToolStatus::Pending {
                            msg.set_tool_status(ToolStatus::Running);
                        }
                    }
                }
            }
            Event::ToolCallResponse {
                ctx: agent_ctx,
                tool_call_id,
                tool_definition,
                response,
                result,
            } => {
                let images: Vec<InlineImage> = if self.render_images {
                    ruagent_tui::image::from_tool_result(result.as_ref())
                } else {
                    Vec::new()
                };
                let ss: Arc<dyn SessionStateReader> = self.session_state.clone();
                self.screen.transcript.finish_tool(
                    &tool_call_id,
                    ToolResult {
                        response,
                        result,
                        agent_name: agent_ctx.agent_name,
                        tool_definition,
                        images,
                    },
                    Some(ss),
                );
            }
            Event::ToolCallConfirmation {
                ctx: agent_ctx,
                tool_call,
                tool_definition,
                metadata,
            } => {
                self.confirmation_event = Some(ToolConfirmationData {
                    tool_call: tool_call.clone(),
                    tool_definition: tool_definition.clone(),
                    agent_name: agent_ctx.agent_name.clone(),
                    metadata,
                });
                let id = crate::ui::toolstate::tool_view_id(&tool_call);
                self.screen.transcript.remove_tool(&id);
                let tool_def = ensure_tool_definition(&tool_call, tool_definition);
                self.screen.confirm = Some(ConfirmModel {
                    tool: tool_def.name.clone(),
                    view: ToolView::new(
                        &agent_ctx.agent_name,
                        tool_call,
                        tool_def,
                        ToolStatus::Confirmation,
                    ),
                });
            }
            Event::ElicitationRequest {
                message,
                mode,
                schema,
                url,
                elicitation_id,
                ..
            } => {
                self.elicitations.enqueue(
                    ElicitationRequest {
                        elicitation_id,
                        message,
                        mode,
                        schema,
                        url,
                        meta: Default::default(),
                    },
                    &mut self.screen,
                );
            }
            Event::ElicitationClosed { elicitation_id, .. } => {
                self.elicitations.retire(&elicitation_id, &mut self.screen);
            }
            Event::Authorization { confirmation, .. } => {
                let mut notices = Vec::new();
                handle_authorization(&confirmation, |p, t, s| {
                    notices.push((p.to_string(), t.to_string(), s));
                });
                for (p, t, s) in notices {
                    self.add_notice(&p, &t, s);
                }
            }
            Event::TokenUsage {
                session_id, usage, ..
            } => {
                set_token_usage(&mut self.usage, &mut self.status, &session_id, Some(&usage));
            }
            Event::AgentInfo {
                ctx: agent_ctx,
                model,
                context_limit,
                ..
            } => {
                self.status.agent = agent_ctx.agent_name.clone();
                self.session_state
                    .set_current_agent_name(&agent_ctx.agent_name);
                if !model.is_empty() {
                    self.status.model = model;
                }
                if context_limit > 0 {
                    self.status.context_limit = context_limit;
                }
            }
            Event::TeamInfo {
                available_agents,
                current_agent,
                ..
            } => {
                self.apply_team_info(available_agents, &current_agent, hooks);
            }
            Event::ToolsetInfo { .. } => {
                (hooks.refresh_commands)();
            }
            Event::SessionTitle {
                session_id,
                title,
                version,
                source,
                ..
            } => {
                if self.is_sub_session_event(&session_id) || title.trim().is_empty() {
                    return;
                }
                let parsed_source = match source.as_str() {
                    "auto" => TitleSource::Auto,
                    "manual" => TitleSource::Manual,
                    _ => TitleSource::Unset,
                };
                let ev = SessionTitleEvent {
                    session_id,
                    title: title.clone(),
                    version,
                    source: parsed_source,
                };
                if !self.session_state.apply_title_event(&ev) {
                    return;
                }
                self.apply_session_title(&title, hooks.set_window_title);
            }
            Event::SessionCompaction {
                session_id, status, ..
            } => {
                self.handle_session_compaction(&session_id, &status, hooks);
            }
            Event::Error { error, .. } => {
                if userconfig::get().get_sound() {
                    if let Some(play) = hooks.play_sound.as_deref_mut() {
                        play(sound::Event::Failure);
                    }
                }
                self.screen.transcript.flush_pending();
                self.add_notice("✗ ", &error, st_error());
            }
            Event::Warning { message, .. } => {
                self.add_notice("⚠ ", &message, st_warning());
            }
            Event::ShellOutput {
                command_id,
                command,
                output,
                error,
                done,
                ..
            } => {
                if command_id.is_empty() {
                    self.screen
                        .transcript
                        .add_block(move |w| render_tool_output(&output, w));
                    return;
                }
                let tool_def = Tool {
                    name: TOOL_NAME_SHELL.to_string(),
                    ..Default::default()
                };
                if !command.is_empty() && self.screen.transcript.tool(&command_id).is_none() {
                    self.screen.transcript.upsert_tool(
                        "",
                        shell_command_call(&command_id, &command),
                        tool_def.clone(),
                        ToolStatus::Running,
                    );
                }
                if !done {
                    if let Some(tv) = self.screen.transcript.tool_mut(&command_id) {
                        if let Some(msg) = tv.message_mut() {
                            msg.append_tool_output(&output);
                        }
                    }
                    return;
                }
                let response = if !error.is_empty() && output.is_empty() {
                    format!("Error: {error}")
                } else {
                    output
                };
                let ss: Arc<dyn SessionStateReader> = self.session_state.clone();
                self.screen.transcript.finish_tool(
                    &command_id,
                    ToolResult {
                        response: response.clone(),
                        result: Some(ToolCallResult {
                            output: response,
                            is_error: !error.is_empty(),
                            ..Default::default()
                        }),
                        tool_definition: tool_def,
                        ..Default::default()
                    },
                    Some(ss),
                );
            }
            Event::AgentSwitching {
                switching,
                to_agent,
                ..
            } if switching && !to_agent.is_empty() => {
                self.add_notice("→ ", &format!("Switching to {to_agent}"), st_muted());
            }
            Event::AgentRoute { to_agent, .. } => {
                self.add_notice("→ ", &format!("Routing to {to_agent}"), st_muted());
            }
            Event::MaxIterationsReached { .. } => {
                self.add_notice("⚠ ", "Maximum iterations reached.", st_warning());
            }
            Event::ModelFallback {
                failed_model,
                fallback_model,
                ..
            } => {
                self.add_notice(
                    "⚠ ",
                    &format!("Model {failed_model} failed, falling back to {fallback_model}."),
                    st_warning(),
                );
            }
            _ => {}
        }
    }

    fn handle_user_message_event(&mut self, message: &str) {
        if self.consume_ignored_user_echo(message) {
            return;
        }
        if let Some(pending) =
            self.consume_pending_user(crate::ui::transcript::PendingUserKind::Steer, message)
        {
            self.screen.transcript.flush_pending();
            self.add_user_echo(&pending.display);
            return;
        }
        if let Some(pending) =
            self.consume_pending_user(crate::ui::transcript::PendingUserKind::FollowUp, message)
        {
            self.screen.transcript.flush_pending();
            self.add_user_echo(&pending.display);
            return;
        }
        self.screen.transcript.flush_pending();
        self.add_user_echo(message);
    }

    fn handle_stream_stopped(&mut self, hooks: &mut EventHooks<'_>) {
        if self.finish_busy(hooks) {
            return;
        }
        if (hooks.should_exit_after_first_response)() {
            (hooks.quit)();
        }
    }

    fn handle_session_compaction(
        &mut self,
        session_id: &str,
        status: &str,
        hooks: &mut EventHooks<'_>,
    ) {
        if self.is_sub_session_event(session_id) {
            return;
        }
        match status {
            "started" => {
                self.busy = true;
                self.status.compacting = true;
            }
            "completed" => {
                self.status.compacting = false;
                if self.stream_depth > 0 {
                    return;
                }
                self.finish_busy(hooks);
            }
            _ => {}
        }
    }

    pub fn finish_busy(&mut self, hooks: &mut EventHooks<'_>) -> bool {
        if self.stream_depth == 0 {
            self.screen.transcript.complete_stream();
        } else {
            self.screen.transcript.flush_pending();
        }
        let ss: Arc<dyn SessionStateReader> = self.session_state.clone();
        self.screen
            .transcript
            .finalize_tools(ToolStatus::Error, Some(ss));
        if self.cancel_marker_pending {
            self.screen
                .transcript
                .add_block(|_| vec![st_warning().render("⏹ Cancelled")]);
            self.cancel_marker_pending = false;
        }
        self.busy = false;
        self.run_cancelled = false;

        while !self.queue.is_empty() {
            let mut next = self.queue.remove(0);
            if let Some(pending) = self.consume_pending_user(
                crate::ui::transcript::PendingUserKind::FollowUp,
                &next.content,
            ) {
                next.display = pending.display;
            }
            if (hooks.handle_unsupported_auth_slash)(&next.display) {
                continue;
            }
            self.add_user_echo(&next.display);
            self.ignored_user_echoes.push(next.content.clone());
            (hooks.start_run)(&next.content, next.recall);
            return true;
        }
        false
    }

    fn apply_team_info(
        &mut self,
        available_agents: Vec<AgentDetails>,
        current_agent: &str,
        hooks: &mut EventHooks<'_>,
    ) {
        self.session_state
            .set_available_agents(available_agents.clone());
        if !current_agent.is_empty() {
            self.session_state.set_current_agent_name(current_agent);
        }
        let mut current = current_agent.to_string();
        if current.is_empty() {
            current = self.session_state.current_agent_name();
        }
        if current.is_empty() {
            current = self.status.agent.clone();
        }
        for a in &available_agents {
            if a.name != current {
                continue;
            }
            self.status.agent = a.name.clone();
            if !a.provider.is_empty() && !a.model.is_empty() {
                self.status.model = format!("{}/{}", a.provider, a.model);
            } else if !a.model.is_empty() {
                self.status.model = a.model.clone();
            }
        }
        (hooks.refresh_commands)();
    }

    fn notify_stream_stopped(&mut self, reason: &str, hooks: &mut EventHooks<'_>) {
        let Some(start) = self.stream_start_time.take() else {
            return;
        };
        if matches!(reason, "" | "normal" | "continue" | "steered") {
            let settings = userconfig::get();
            let threshold = settings.get_sound_threshold().max(0) as u64;
            if settings.get_sound() && start.elapsed() >= Duration::from_secs(threshold) {
                if let Some(play) = hooks.play_sound.as_deref_mut() {
                    play(sound::Event::Success);
                }
            }
        }
    }
}

fn shell_command_call(command_id: &str, command: &str) -> ToolCall {
    let args = serde_json::json!({ "cmd": command }).to_string();
    ToolCall {
        id: command_id.to_string(),
        kind: "function".to_string(),
        function: FunctionCall {
            name: TOOL_NAME_SHELL.to_string(),
            arguments: args,
        },
        ..Default::default()
    }
}

fn visible_assistant_content(content: &str) -> &str {
    match content.split_once("<tool_call>") {
        Some((visible, _)) => visible,
        None => content,
    }
}

fn to_session_event(ev: &Event) -> Option<SessionEvent> {
    match ev {
        Event::StreamStarted { session_id, .. } => Some(SessionEvent::StreamStarted {
            session_id: session_id.clone(),
        }),
        Event::StreamStopped {
            session_id, reason, ..
        } => Some(SessionEvent::StreamStopped {
            session_id: session_id.clone(),
            reason: reason.clone(),
        }),
        Event::SessionRecovered { session_id, .. } => Some(SessionEvent::SessionRecovered {
            session_id: session_id.clone(),
        }),
        Event::Error {
            session_id, error, ..
        } => Some(SessionEvent::Error {
            session_id: session_id.clone(),
            error: error.clone(),
        }),
        Event::ElicitationClosed { elicitation_id, .. } => Some(SessionEvent::ElicitationClosed {
            elicitation_id: elicitation_id.clone(),
        }),
        Event::ToolCallConfirmation { tool_call, .. } => Some(SessionEvent::ToolCallConfirmation {
            tool_call_id: tool_call.id.clone(),
        }),
        Event::MaxIterationsReached { .. } => Some(SessionEvent::MaxIterationsReached),
        Event::ElicitationRequest { elicitation_id, .. } => {
            Some(SessionEvent::ElicitationRequest {
                session_id: String::new(),
                elicitation_id: elicitation_id.clone(),
                meta: Default::default(),
            })
        }
        Event::ToolCall { tool_call, .. } => Some(SessionEvent::ToolCall {
            tool_call_id: tool_call.id.clone(),
        }),
        Event::SessionCompaction {
            session_id,
            status,
            outcome,
            ..
        } => Some(SessionEvent::SessionCompaction {
            session_id: session_id.clone(),
            status: status.clone(),
            outcome: outcome.clone(),
        }),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use std::io;
    use std::sync::Mutex;

    use ruagent_core::chat::Message;
    use ruagent_runtime::runtime::event::{AgentContext, Usage};
    use ruagent_runtime::session::{Item as SessionItem, Message as SessionMessage, Session};
    use ruagent_tools::builtin::filesystem::TOOL_NAME_WRITE_FILE;
    use ruagent_tui::ansi::strip;

    use super::*;
    use crate::ui::renderer::Renderer;
    use crate::ui::status::{render_context, render_status};
    use crate::ui::style::PROMPT_WIDTH;
    use crate::ui::text::display_width;
    use crate::ui::tool::{render_tool, render_tool_with_state, MAX_TOOL_OUTPUT_LINES};

    #[derive(Clone, Default)]
    struct SharedBuf(Arc<Mutex<Vec<u8>>>);

    impl io::Write for SharedBuf {
        fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
            self.0.lock().unwrap().extend_from_slice(buf);
            Ok(buf.len())
        }
        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    fn bare_state() -> EventState {
        EventState::new("/tmp/project", "", "type here")
    }

    fn run_ev(state: &mut EventState, ev: Event) {
        let ctx = Context::background();
        let mut set_title = |_: &str| {};
        let mut refresh = || {};
        let mut start = |_: &str, _: bool| {};
        let mut quit = || {};
        let mut side = |_: SideQueryDone| {};
        let mut send = |_: String, _: bool, _: bool| {};
        let mut auth = |_: &str| false;
        let should_exit = || false;
        let mut hooks = EventHooks {
            set_window_title: &mut set_title,
            play_sound: None,
            refresh_commands: &mut refresh,
            start_run: &mut start,
            quit: &mut quit,
            handle_side_query_done: &mut side,
            handle_send_msg: &mut send,
            handle_unsupported_auth_slash: &mut auth,
            is_current_operation: None,
            should_exit_after_first_response: &should_exit,
        };
        state.handle_runtime_event(&ctx, ev, &mut hooks);
    }

    fn lean_transcript_text(state: &mut EventState) -> String {
        let ss: Arc<dyn SessionStateReader> = state.session_state.clone();
        let lines = state
            .screen
            .transcript
            .lines(100, Duration::ZERO, false, Some(ss), &[]);
        strip(&lines.join("\n"))
    }

    fn shell_tool_view(status: ToolStatus) -> ToolView {
        ToolView::new(
            "root",
            ToolCall {
                id: "call-1".to_string(),
                function: FunctionCall {
                    name: TOOL_NAME_SHELL.to_string(),
                    arguments: r#"{"cmd":"echo hi"}"#.to_string(),
                },
                ..Default::default()
            },
            Tool {
                name: TOOL_NAME_SHELL.to_string(),
                ..Default::default()
            },
            status,
        )
    }

    // ---- stream_test.go (5 tests) ----

    // TestStreamingGrowthScrollsAndRendersMarkdown
    #[test]
    fn streaming_growth_scrolls_and_renders_markdown() {
        let buf = SharedBuf::default();
        let mut r = Renderer::new(Box::new(buf), 80, 10);
        let mut state = bare_state();
        state.busy = true;
        let ss: Arc<dyn SessionStateReader> = state.session_state.clone();
        let (lines, cl, cc) =
            state
                .screen
                .frame(80, 10, Duration::ZERO, true, Some(ss.clone()), &[]);
        r.frame(lines, cl, cc);

        state.screen.transcript.append_assistant("");
        state.screen.transcript.append_assistant("init");
        for i in 0..40 {
            state
                .screen
                .transcript
                .append_assistant(&format!("Paragraph {i} with some streamed text.\n\n"));
            let (lines, cl, cc) =
                state
                    .screen
                    .frame(80, 10, Duration::ZERO, true, Some(ss.clone()), &[]);
            r.frame(lines, cl, cc);
        }
        assert!(r.viewport_top() > 0);

        state.screen.transcript.flush_pending();
        assert_eq!(state.screen.transcript.block_count(), 1);
        let (lines, cl, cc) = state
            .screen
            .frame(80, 10, Duration::ZERO, true, Some(ss), &[]);
        r.frame(lines, cl, cc);
    }

    // TestBuildLinesPlacesCursorOnInput
    #[test]
    fn build_lines_places_cursor_on_input() {
        let mut state = bare_state();
        state.screen.editor.set_text("hello");
        let ss: Arc<dyn SessionStateReader> = state.session_state.clone();
        let (lines, cursor_line, cursor_col) =
            state
                .screen
                .frame(80, 24, Duration::ZERO, false, Some(ss), &[]);
        assert!(!lines.is_empty());
        assert!(lines[cursor_line].contains("hello"));
        assert_eq!(cursor_col, PROMPT_WIDTH + 5);
    }

    // TestBuildLinesShowsSpinnerWhenBusy
    #[test]
    fn build_lines_shows_spinner_when_busy() {
        let mut state = bare_state();
        state.busy = true;
        let ss: Arc<dyn SessionStateReader> = state.session_state.clone();
        let (lines, cursor_line, _) =
            state
                .screen
                .frame(80, 24, Duration::ZERO, true, Some(ss), &[]);
        assert!(lines[cursor_line - 1].contains("Working"));
    }

    // TestToolConfirmationReplacesRunningTool
    #[test]
    fn tool_confirmation_replaces_running_tool() {
        let mut state = bare_state();
        let tv = shell_tool_view(ToolStatus::Running);
        let msg = tv.message().unwrap();
        state.screen.transcript.upsert_tool(
            "root",
            msg.tool_call.clone(),
            msg.tool_definition.clone(),
            ToolStatus::Running,
        );
        assert_eq!(state.screen.transcript.tool_count(), 1);

        let ev = Event::ToolCallConfirmation {
            ctx: AgentContext::new("root"),
            tool_call: msg.tool_call.clone(),
            tool_definition: msg.tool_definition.clone(),
            metadata: BTreeMap::new(),
        };
        run_ev(&mut state, ev);

        assert_eq!(state.screen.transcript.tool_count(), 0);
        assert_eq!(state.screen.transcript.tool_by_id_count(), 0);
        assert!(state.screen.confirm.is_some());
    }

    // TestBuildLinesConfirmCursorSitsOnOptions
    #[test]
    fn build_lines_confirm_cursor_sits_on_options() {
        let mut state = bare_state();
        state.screen.confirm = Some(ConfirmModel {
            tool: "shell".to_string(),
            view: shell_tool_view(ToolStatus::Confirmation),
        });
        let ss: Arc<dyn SessionStateReader> = state.session_state.clone();
        let (lines, cursor_line, cursor_col) =
            state
                .screen
                .frame(80, 24, Duration::ZERO, false, Some(ss), &[]);
        assert!(!lines.is_empty());
        assert!(cursor_line < lines.len());
        assert!(lines[cursor_line].contains("[y] yes"));
        assert!(cursor_col > 0);
    }

    // ---- assistant_content_test.go (8 tests) ----

    // TestCanonicalAssistantContentReconcilesLeanTranscript
    #[test]
    fn canonical_assistant_content_reconciles_lean_transcript() {
        for partial in ["", "FINAL-", "ANSWER", "FINAL-ANSWER"] {
            let mut state = bare_state();
            run_ev(
                &mut state,
                Event::StreamStarted {
                    ctx: AgentContext::new("root"),
                    session_id: "session".to_string(),
                },
            );
            if !partial.is_empty() {
                run_ev(
                    &mut state,
                    Event::AgentChoice {
                        ctx: AgentContext::new("root"),
                        content: partial.to_string(),
                        session_id: "session".to_string(),
                        message_id: "answer".to_string(),
                    },
                );
            }
            let msg = SessionMessage {
                agent_name: "root".to_string(),
                message: Message {
                    role: MessageRole::Assistant,
                    message_id: "answer".to_string(),
                    content: "FINAL-ANSWER".to_string(),
                    ..Default::default()
                },
                implicit: false,
                ..Default::default()
            };
            for _ in 0..2 {
                run_ev(
                    &mut state,
                    Event::MessageAdded {
                        ctx: AgentContext::new("root"),
                        session_id: "session".to_string(),
                        message: Box::new(Some(msg.clone())),
                        assistant_message_empty: false,
                        has_tool_calls: false,
                    },
                );
            }
            assert_eq!(
                lean_transcript_text(&mut state)
                    .matches("FINAL-ANSWER")
                    .count(),
                1
            );
        }
    }

    // TestLeanRetryMessageIDsKeepAnswerVisible
    #[test]
    fn lean_retry_message_ids_keep_answer_visible() {
        let mut state = bare_state();
        run_ev(
            &mut state,
            Event::AgentChoice {
                ctx: AgentContext::new("root"),
                content: "[diagnostic](".to_string(),
                session_id: "session".to_string(),
                message_id: "attempt-one".to_string(),
            },
        );
        run_ev(
            &mut state,
            Event::AgentChoice {
                ctx: AgentContext::new("root"),
                content: "FINAL-ANSWER)".to_string(),
                session_id: "session".to_string(),
                message_id: "attempt-two".to_string(),
            },
        );
        assert!(lean_transcript_text(&mut state).contains("FINAL-ANSWER"));
    }

    // TestLeanInterleavedSessionsDoNotMergeMarkdown
    #[test]
    fn lean_interleaved_sessions_do_not_merge_markdown() {
        let mut state = bare_state();
        run_ev(
            &mut state,
            Event::AgentChoice {
                ctx: AgentContext::new("root"),
                content: "[diagnostic](".to_string(),
                session_id: "child".to_string(),
                message_id: "answer".to_string(),
            },
        );
        run_ev(
            &mut state,
            Event::AgentChoice {
                ctx: AgentContext::new("root"),
                content: "FINAL-ANSWER)".to_string(),
                session_id: "parent".to_string(),
                message_id: "answer".to_string(),
            },
        );
        assert!(lean_transcript_text(&mut state).contains("FINAL-ANSWER"));
    }

    // TestRetiredLeanEventsCannotAffectReplacement
    #[test]
    fn retired_lean_events_cannot_affect_replacement() {
        let mut state = bare_state();
        let ctx = Context::background();
        let mut set_title = |_: &str| {};
        let mut refresh = || {};
        let mut start = |_: &str, _: bool| {};
        let mut quit = || {};
        let mut side = |_: SideQueryDone| {};
        let mut send = |_: String, _: bool, _: bool| {};
        let mut auth = |_: &str| false;
        let should_exit = || false;
        let mut hooks = EventHooks {
            set_window_title: &mut set_title,
            play_sound: None,
            refresh_commands: &mut refresh,
            start_run: &mut start,
            quit: &mut quit,
            handle_side_query_done: &mut side,
            handle_send_msg: &mut send,
            handle_unsupported_auth_slash: &mut auth,
            is_current_operation: None,
            should_exit_after_first_response: &should_exit,
        };

        let old = LeanEvent {
            generation: 0,
            inner: LeanEventInner::Runtime(Box::new(Event::AgentChoice {
                ctx: AgentContext::new("root"),
                content: "OLD-ANSWER".to_string(),
                session_id: "same-session".to_string(),
                message_id: "old".to_string(),
            })),
            valid: None,
        };
        state.event_generation.fetch_add(1, Ordering::SeqCst);
        state.handle_lean_event(&ctx, old, &mut hooks);
        state.handle_lean_event(
            &ctx,
            LeanEvent {
                generation: 1,
                inner: LeanEventInner::Runtime(Box::new(Event::AgentChoice {
                    ctx: AgentContext::new("root"),
                    content: "NEW-ANSWER".to_string(),
                    session_id: "same-session".to_string(),
                    message_id: "new".to_string(),
                })),
                valid: None,
            },
            &mut hooks,
        );
        let text = lean_transcript_text(&mut state);
        assert!(!text.contains("OLD-ANSWER"));
        assert!(text.contains("NEW-ANSWER"));
    }

    // TestLeanCanonicalContentCannotRevealSuppressedToolXML
    #[test]
    fn lean_canonical_content_cannot_reveal_suppressed_tool_xml() {
        let mut state = bare_state();
        let msg = SessionMessage {
            agent_name: "root".to_string(),
            message: Message {
                role: MessageRole::Assistant,
                message_id: "answer".to_string(),
                content: r#"safe prefix<tool_call>{"arguments":"PRIVATE-TOOL-ARGUMENT"#.to_string(),
                ..Default::default()
            },
            implicit: false,
            ..Default::default()
        };
        run_ev(
            &mut state,
            Event::AgentChoice {
                ctx: AgentContext::new("root"),
                content: "safe prefix".to_string(),
                session_id: "session".to_string(),
                message_id: "answer".to_string(),
            },
        );
        run_ev(
            &mut state,
            Event::MessageAdded {
                ctx: AgentContext::new("root"),
                session_id: "session".to_string(),
                message: Box::new(Some(msg)),
                assistant_message_empty: false,
                has_tool_calls: false,
            },
        );
        let text = lean_transcript_text(&mut state);
        assert!(text.contains("safe prefix"));
        assert!(!text.contains("PRIVATE-TOOL-ARGUMENT"));
    }

    // TestLeanRecoveryClearsNestedBusyWithoutDrainingQueue
    #[test]
    fn lean_recovery_clears_nested_busy_without_draining_queue() {
        let mut state = bare_state();
        for _ in 0..3 {
            run_ev(
                &mut state,
                Event::StreamStarted {
                    ctx: AgentContext::new("root"),
                    session_id: "session".to_string(),
                },
            );
        }
        state.queue.push(PendingUserMessage {
            content: "must not run".to_string(),
            ..Default::default()
        });
        run_ev(
            &mut state,
            Event::SessionRecovered {
                ctx: AgentContext::new("root"),
                session_id: String::new(),
            },
        );
        assert_eq!(state.stream_depth, 0);
        assert!(!state.busy);
        assert_eq!(state.queue.len(), 1);
    }

    // TestLeanRecoveryRestoresRootContextUsage
    #[test]
    fn lean_recovery_restores_root_context_usage() {
        let mut state = bare_state();
        run_ev(
            &mut state,
            Event::StreamStarted {
                ctx: AgentContext::new("root"),
                session_id: "root".to_string(),
            },
        );
        run_ev(
            &mut state,
            Event::TokenUsage {
                ctx: AgentContext::new("root"),
                session_id: "root".to_string(),
                usage: Usage {
                    context_length: 100,
                    ..Default::default()
                },
                assistant_message_empty: false,
            },
        );
        run_ev(
            &mut state,
            Event::StreamStarted {
                ctx: AgentContext::new("child"),
                session_id: "child".to_string(),
            },
        );
        run_ev(
            &mut state,
            Event::TokenUsage {
                ctx: AgentContext::new("child"),
                session_id: "child".to_string(),
                usage: Usage {
                    context_length: 999,
                    ..Default::default()
                },
                assistant_message_empty: false,
            },
        );
        run_ev(
            &mut state,
            Event::SessionRecovered {
                ctx: AgentContext::new("root"),
                session_id: String::new(),
            },
        );
        run_ev(
            &mut state,
            Event::StreamStarted {
                ctx: AgentContext::new("root"),
                session_id: "root".to_string(),
            },
        );
        run_ev(
            &mut state,
            Event::StreamStopped {
                ctx: AgentContext::new("root"),
                stream_id: String::new(),
                session_id: "root".to_string(),
                reason: "normal".to_string(),
                finish_reason: None,
            },
        );
        assert_eq!(state.status.context_length, 100);
    }

    // TestReasoningResetClearsCommittedAndPendingSegments
    #[test]
    fn reasoning_reset_clears_committed_and_pending_segments() {
        let mut state = bare_state();
        for ev in [
            Event::AgentChoiceReasoning {
                ctx: AgentContext::new("root"),
                content: "OTHER-SESSION".to_string(),
                session_id: "other-session".to_string(),
                message_id: "answer".to_string(),
            },
            Event::AgentChoiceReasoning {
                ctx: AgentContext::new("root"),
                content: "OTHER-MESSAGE".to_string(),
                session_id: "s".to_string(),
                message_id: "other-message".to_string(),
            },
            Event::AgentChoiceReasoning {
                ctx: AgentContext::new("root"),
                content: "DECLINED-COMMITTED".to_string(),
                session_id: "s".to_string(),
                message_id: "answer".to_string(),
            },
            Event::AgentChoice {
                ctx: AgentContext::new("root"),
                content: "KEPT-TEXT".to_string(),
                session_id: "s".to_string(),
                message_id: "answer".to_string(),
            },
            Event::PartialToolCall {
                ctx: AgentContext::new("root"),
                tool_call: ToolCall {
                    id: "kept-tool".to_string(),
                    function: FunctionCall {
                        name: TOOL_NAME_SHELL.to_string(),
                        ..Default::default()
                    },
                    ..Default::default()
                },
                tool_definition: None,
            },
            Event::AgentChoiceReasoning {
                ctx: AgentContext::new("root"),
                content: "DECLINED-PENDING".to_string(),
                session_id: "s".to_string(),
                message_id: "answer".to_string(),
            },
            Event::AgentChoiceReasoningReset {
                ctx: AgentContext::new("root"),
                session_id: "s".to_string(),
                message_id: "answer".to_string(),
            },
        ] {
            run_ev(&mut state, ev);
        }
        let frame = lean_transcript_text(&mut state);
        assert!(!frame.contains("DECLINED"));
        assert!(frame.contains("OTHER-SESSION"));
        assert!(frame.contains("OTHER-MESSAGE"));
        assert!(frame.contains("KEPT-TEXT"));
        assert_eq!(state.screen.transcript.tool_count(), 1);

        run_ev(
            &mut state,
            Event::AgentChoiceReasoning {
                ctx: AgentContext::new("root"),
                content: "FALLBACK".to_string(),
                session_id: "s".to_string(),
                message_id: "answer".to_string(),
            },
        );
        let frame = lean_transcript_text(&mut state);
        assert!(frame.contains("FALLBACK"));
        assert!(!frame.contains("DECLINED"));
    }

    // ---- tool_test.go (root, 6 tests) ----

    // TestRenderToolOutputTruncatesOutput
    #[test]
    fn render_tool_output_truncates_output() {
        let output = "line\n".repeat(50);
        let lines = render_tool_output(&output, 80);
        assert!(lines.len() <= MAX_TOOL_OUTPUT_LINES + 1);
        assert!(lines.join("\n").contains("earlier lines"));
    }

    // TestRenderToolUsesFullTUIRenderer
    #[test]
    fn render_tool_uses_full_tui_renderer() {
        let mut tv = shell_tool_view(ToolStatus::Completed);
        tv.message_mut().unwrap().content = "hi\n".to_string();
        let joined = render_tool(&mut tv, 80).join("\n");
        assert!(joined.contains(TOOL_NAME_SHELL));
        assert!(joined.contains("echo hi"));
        assert!(joined.contains("hi"));
        assert!(!joined.contains("Took"));
    }

    // TestRenderToolWrapsCallInBox
    #[test]
    fn render_tool_wraps_call_in_box() {
        let width = 40;
        let mut tv = shell_tool_view(ToolStatus::Completed);
        let lines = render_tool(&mut tv, width);
        assert!(lines.len() >= 3);
        for line in &lines {
            assert!(display_width(line) <= width);
        }
        assert!(strip(&lines[0]).trim().is_empty());
        assert_eq!(display_width(&lines[0]), width);
        assert!(strip(&lines[1]).starts_with(' '));
        assert!(strip(&lines.join("\n")).contains(TOOL_NAME_SHELL));
    }

    // TestRenderToolDoesNotLeakAnimationSubscription
    #[test]
    fn render_tool_does_not_leak_animation_subscription() {
        let mut tv1 = shell_tool_view(ToolStatus::Running);
        let mut tv2 = shell_tool_view(ToolStatus::Running);
        render_tool_with_state(&mut tv1, 80, Duration::from_millis(300), None);
        render_tool_with_state(&mut tv2, 80, Duration::from_millis(400), None);
    }

    // TestRenderToolKeepsLastLinesWhenArgumentsTemporarilyInvalid
    #[test]
    fn render_tool_keeps_last_lines_when_arguments_temporarily_invalid() {
        let mut tv = ToolView::new(
            "root",
            ToolCall {
                id: "call-1".to_string(),
                function: FunctionCall {
                    name: "Write".to_string(),
                    arguments: r#"{"path": "/tmp/file", "content": "hello""#.to_string(),
                },
                ..Default::default()
            },
            Tool {
                name: "Write".to_string(),
                ..Default::default()
            },
            ToolStatus::Pending,
        );
        let mut first = render_tool_with_state(&mut tv, 80, Duration::ZERO, None);
        let want = first.join("\n");
        assert!(want.contains("hello"));
        first[0] = "mutated first render".to_string();

        tv.message_mut()
            .unwrap()
            .tool_call
            .function
            .arguments
            .push(',');
        let mut second = render_tool_with_state(&mut tv, 80, Duration::from_millis(100), None);
        assert_eq!(second.join("\n"), want);
        second[0] = "mutated cached render".to_string();
        assert_eq!(
            render_tool_with_state(&mut tv, 80, Duration::from_millis(200), None).join("\n"),
            want
        );
    }

    // TestRenderWriteFileKeepsPathWhenArgumentsTemporarilyInvalid
    #[test]
    fn render_write_file_keeps_path_when_arguments_temporarily_invalid() {
        let mut tv = ToolView::new(
            "root",
            ToolCall {
                id: "call-1".to_string(),
                function: FunctionCall {
                    name: TOOL_NAME_WRITE_FILE.to_string(),
                    arguments: r#"{"path": "/tmp/file""#.to_string(),
                },
                ..Default::default()
            },
            Tool {
                name: TOOL_NAME_WRITE_FILE.to_string(),
                ..Default::default()
            },
            ToolStatus::Pending,
        );
        let first = render_tool_with_state(&mut tv, 80, Duration::ZERO, None);
        assert!(first.join("\n").contains("/tmp/file"));

        tv.message_mut()
            .unwrap()
            .tool_call
            .function
            .arguments
            .push(',');
        let second = render_tool_with_state(&mut tv, 80, Duration::from_millis(100), None);
        assert!(second.join("\n").contains("/tmp/file"));
    }

    // ---- retract_test.go (1 test) ----

    // TestRetractedToolCallsAreRemoved
    #[test]
    fn retracted_tool_calls_are_removed() {
        let mut state = bare_state();
        for id in ["declined", "kept"] {
            run_ev(
                &mut state,
                Event::PartialToolCall {
                    ctx: AgentContext::new("root"),
                    tool_call: ToolCall {
                        id: id.to_string(),
                        function: FunctionCall {
                            name: TOOL_NAME_SHELL.to_string(),
                            ..Default::default()
                        },
                        ..Default::default()
                    },
                    tool_definition: None,
                },
            );
        }
        run_ev(
            &mut state,
            Event::ToolCallsRetracted {
                ctx: AgentContext::new("root"),
                tool_call_ids: vec!["declined".to_string()],
            },
        );
        assert!(state.screen.transcript.tool("declined").is_none());
        assert!(state.screen.transcript.tool("kept").is_some());
    }

    // ---- title_test.go (events-related cases: 3 tests) ----

    fn run_ev_with_title(state: &mut EventState, ev: Event, titles: &mut Vec<String>) {
        let ctx = Context::background();
        let mut set_title = |t: &str| titles.push(t.to_string());
        let mut refresh = || {};
        let mut start = |_: &str, _: bool| {};
        let mut quit = || {};
        let mut side = |_: SideQueryDone| {};
        let mut send = |_: String, _: bool, _: bool| {};
        let mut auth = |_: &str| false;
        let should_exit = || false;
        let mut hooks = EventHooks {
            set_window_title: &mut set_title,
            play_sound: None,
            refresh_commands: &mut refresh,
            start_run: &mut start,
            quit: &mut quit,
            handle_side_query_done: &mut side,
            handle_send_msg: &mut send,
            handle_unsupported_auth_slash: &mut auth,
            is_current_operation: None,
            should_exit_after_first_response: &should_exit,
        };
        state.handle_runtime_event(&ctx, ev, &mut hooks);
    }

    // TestSessionTitleEventSetsWindowTitle
    #[test]
    fn session_title_event_sets_window_title() {
        let mut state = bare_state();
        state.root_session_id = "root".to_string();
        let mut titles = Vec::new();

        run_ev_with_title(
            &mut state,
            Event::SessionTitle {
                ctx: AgentContext::new("root"),
                session_id: "root".to_string(),
                title: "Fix auth bug".to_string(),
                version: 0,
                source: String::new(),
            },
            &mut titles,
        );
        assert_eq!(titles, vec!["docker agent: Fix auth bug"]);
        assert_eq!(state.session_state.session_title(), "Fix auth bug");

        run_ev_with_title(
            &mut state,
            Event::SessionTitle {
                ctx: AgentContext::new("root"),
                session_id: "root".to_string(),
                title: "  Fix auth bug  ".to_string(),
                version: 0,
                source: String::new(),
            },
            &mut titles,
        );
        assert_eq!(titles, vec!["docker agent: Fix auth bug"]);

        run_ev_with_title(
            &mut state,
            Event::SessionTitle {
                ctx: AgentContext::new("root"),
                session_id: "child".to_string(),
                title: "Sub-agent task".to_string(),
                version: 0,
                source: String::new(),
            },
            &mut titles,
        );
        assert_eq!(titles, vec!["docker agent: Fix auth bug"]);
        assert_eq!(state.session_state.session_title().trim(), "Fix auth bug");

        run_ev_with_title(
            &mut state,
            Event::SessionTitle {
                ctx: AgentContext::new("root"),
                session_id: "root".to_string(),
                title: "Add OAuth tests".to_string(),
                version: 0,
                source: String::new(),
            },
            &mut titles,
        );
        assert_eq!(
            titles,
            vec![
                "docker agent: Fix auth bug",
                "docker agent: Add OAuth tests"
            ]
        );
    }

    // TestSessionTitleCustomAppName
    #[test]
    fn session_title_custom_app_name() {
        let mut state = bare_state();
        state.app_name = "custom agent".to_string();
        state.root_session_id = "root".to_string();
        let mut titles = Vec::new();

        run_ev_with_title(
            &mut state,
            Event::SessionTitle {
                ctx: AgentContext::new("root"),
                session_id: "root".to_string(),
                title: "Debug build".to_string(),
                version: 0,
                source: String::new(),
            },
            &mut titles,
        );
        assert_eq!(titles, vec!["custom agent: Debug build"]);
    }

    // TestLeanTUI_ManualTitleNotOverwrittenByDelayedAutoTitle
    #[test]
    fn manual_title_not_overwritten_by_delayed_auto_title() {
        let mut state = bare_state();
        let mut titles = Vec::new();

        run_ev_with_title(
            &mut state,
            Event::SessionTitle {
                ctx: AgentContext::new("root"),
                session_id: "root".to_string(),
                title: "Manual Lean Title".to_string(),
                version: 2,
                source: "manual".to_string(),
            },
            &mut titles,
        );
        run_ev_with_title(
            &mut state,
            Event::SessionTitle {
                ctx: AgentContext::new("root"),
                session_id: "root".to_string(),
                title: "Delayed Auto".to_string(),
                version: 1,
                source: "auto".to_string(),
            },
            &mut titles,
        );
        run_ev_with_title(
            &mut state,
            Event::SessionTitle {
                ctx: AgentContext::new("root"),
                session_id: "root".to_string(),
                title: "Legacy Delayed".to_string(),
                version: 0,
                source: String::new(),
            },
            &mut titles,
        );

        assert_eq!(state.session_state.session_title(), "Manual Lean Title");
        assert_eq!(titles, vec!["docker agent: Manual Lean Title"]);
    }

    // ---- serving_model_test.go (event handling for model fallback) ----

    // TestServingModelFallbackFooter
    #[test]
    fn serving_model_fallback_footer() {
        for want in ["test/fallback", "test/primary"] {
            let mut state = bare_state();
            run_ev(
                &mut state,
                Event::AgentInfo {
                    ctx: AgentContext::new("root"),
                    session_id: String::new(),
                    model: want.to_string(),
                    description: String::new(),
                    welcome_message: String::new(),
                    context_limit: 0,
                },
            );
            run_ev(
                &mut state,
                Event::ModelFallback {
                    ctx: AgentContext::new("root"),
                    failed_model: "test/primary".to_string(),
                    fallback_model: "test/fallback".to_string(),
                    reason: "401 unauthorized".to_string(),
                    attempt: 1,
                    max_attempts: 1,
                },
            );
            assert_eq!(state.status.model, want);
        }
    }

    // ---- status_test.go (7 tests) ----

    // TestAgentInfoContextLimitShownBeforeUsage
    #[test]
    fn agent_info_context_limit_shown_before_usage() {
        let mut state = bare_state();
        run_ev(
            &mut state,
            Event::AgentInfo {
                ctx: AgentContext::new("root"),
                session_id: String::new(),
                model: "test/model".to_string(),
                description: String::new(),
                welcome_message: String::new(),
                context_limit: 200_000,
            },
        );
        assert_eq!(state.status.context_limit, 200_000);
        assert!(render_context(&state.status).contains("0% · 0/200.0k"));
    }

    // TestTokenUsageEventAggregatesSessionCost
    #[test]
    fn token_usage_event_aggregates_session_cost() {
        let mut state = bare_state();
        run_ev(
            &mut state,
            Event::StreamStarted {
                ctx: AgentContext::new("root"),
                session_id: "root-session".to_string(),
            },
        );
        run_ev(
            &mut state,
            Event::TokenUsage {
                ctx: AgentContext::new("root"),
                session_id: "root-session".to_string(),
                usage: Usage {
                    input_tokens: 2_000,
                    output_tokens: 1_000,
                    context_length: 3_000,
                    context_limit: 10_000,
                    cost: 0.10,
                    ..Default::default()
                },
                assistant_message_empty: false,
            },
        );
        run_ev(
            &mut state,
            Event::StreamStarted {
                ctx: AgentContext::new("developer"),
                session_id: "child-session".to_string(),
            },
        );
        run_ev(
            &mut state,
            Event::TokenUsage {
                ctx: AgentContext::new("developer"),
                session_id: "child-session".to_string(),
                usage: Usage {
                    input_tokens: 800,
                    output_tokens: 200,
                    context_length: 1_000,
                    context_limit: 20_000,
                    cost: 0.05,
                    ..Default::default()
                },
                assistant_message_empty: false,
            },
        );

        assert_eq!(state.status.tokens, 1_000);
        assert!((state.status.cost - 0.15).abs() < 0.0001);
        assert!(state.status.cost_known);
        assert!(render_status(&state.status, 80)
            .join("\n")
            .contains("$0.15"));

        run_ev(
            &mut state,
            Event::StreamStopped {
                ctx: AgentContext::new("developer"),
                stream_id: String::new(),
                session_id: "child-session".to_string(),
                reason: "normal".to_string(),
                finish_reason: None,
            },
        );
        assert_eq!(state.status.tokens, 3_000);
        assert!((state.status.cost - 0.15).abs() < 0.0001);
    }

    // TestTokenUsageBeforeStreamUsesFirstSessionAsRoot
    #[test]
    fn token_usage_before_stream_uses_first_session_as_root() {
        let mut state = bare_state();
        run_ev(
            &mut state,
            Event::TokenUsage {
                ctx: AgentContext::new("root"),
                session_id: "root-session".to_string(),
                usage: Usage {
                    input_tokens: 2_000,
                    output_tokens: 1_000,
                    context_length: 3_000,
                    context_limit: 10_000,
                    cost: 0.10,
                    ..Default::default()
                },
                assistant_message_empty: false,
            },
        );
        run_ev(
            &mut state,
            Event::TokenUsage {
                ctx: AgentContext::new("developer"),
                session_id: "child-session".to_string(),
                usage: Usage {
                    input_tokens: 800,
                    output_tokens: 200,
                    context_length: 1_000,
                    context_limit: 20_000,
                    cost: 0.05,
                    ..Default::default()
                },
                assistant_message_empty: false,
            },
        );
        assert_eq!(state.usage.root_session_id(), "root-session");
        assert_eq!(state.status.tokens, 3_000);
        assert!((state.status.cost - 0.15).abs() < 0.0001);
    }

    // TestEmptySessionUsageDoesNotOverrideSessionScopedUsage
    #[test]
    fn empty_session_usage_does_not_override_session_scoped_usage() {
        let mut state = bare_state();
        run_ev(
            &mut state,
            Event::TokenUsage {
                ctx: AgentContext::new("root"),
                session_id: "root-session".to_string(),
                usage: Usage {
                    input_tokens: 2_000,
                    output_tokens: 1_000,
                    context_length: 3_000,
                    context_limit: 10_000,
                    cost: 0.10,
                    ..Default::default()
                },
                assistant_message_empty: false,
            },
        );
        run_ev(
            &mut state,
            Event::TokenUsage {
                ctx: AgentContext::new("root"),
                session_id: String::new(),
                usage: Usage {
                    input_tokens: 50,
                    context_length: 50,
                    cost: 0.99,
                    ..Default::default()
                },
                assistant_message_empty: false,
            },
        );
        assert_eq!(state.status.tokens, 3_000);
        assert!((state.status.cost - 0.10).abs() < 0.0001);
    }

    fn leantui_cost_item(agent_name: &str, cost: f64) -> SessionItem {
        SessionItem {
            message: Some(SessionMessage {
                agent_name: agent_name.to_string(),
                message: Message {
                    role: MessageRole::Assistant,
                    content: "done".to_string(),
                    cost,
                    ..Default::default()
                },
                implicit: false,
                ..Default::default()
            }),
            ..Default::default()
        }
    }

    // TestRestoredSessionCostDoesNotDecreaseAfterCompaction
    #[test]
    fn restored_session_cost_does_not_decrease_after_compaction() {
        let mut state = bare_state();
        let mut sess = Session::new();
        sess.input_tokens = 800;
        sess.output_tokens = 200;
        sess.messages.push(leantui_cost_item("root", 0.10));
        let mut sub = Session::new();
        sub.parent_id = sess.id.clone();
        sub.messages.push(leantui_cost_item("developer", 0.05));
        sess.messages.push(SessionItem {
            sub_session: Some(Box::new(sub)),
            ..Default::default()
        });

        let usage1 = Usage {
            input_tokens: sess.input_tokens,
            output_tokens: sess.output_tokens,
            context_length: 1_000,
            context_limit: 10_000,
            cost: sess.total_cost(),
            ..Default::default()
        };
        run_ev(
            &mut state,
            Event::TokenUsage {
                ctx: AgentContext::new("root"),
                session_id: sess.id.clone(),
                usage: usage1,
                assistant_message_empty: false,
            },
        );
        assert!((state.status.cost - 0.15).abs() < 0.0001);

        sess.apply_compaction(
            100,
            0,
            SessionItem {
                summary: "summary".to_string(),
                cost: 0.01,
                ..Default::default()
            },
        );
        let usage2 = Usage {
            input_tokens: sess.input_tokens,
            output_tokens: sess.output_tokens,
            context_length: 100,
            context_limit: 10_000,
            cost: sess.total_cost(),
            ..Default::default()
        };
        run_ev(
            &mut state,
            Event::TokenUsage {
                ctx: AgentContext::new("root"),
                session_id: sess.id.clone(),
                usage: usage2,
                assistant_message_empty: false,
            },
        );
        assert!((state.status.cost - 0.16).abs() < 0.0001);
    }

    // TestLiveSubSessionCostNotDoubleCounted
    #[test]
    fn live_sub_session_cost_not_double_counted() {
        let mut state = bare_state();
        let mut root = Session::new();
        root.messages.push(leantui_cost_item("root", 0.10));
        run_ev(
            &mut state,
            Event::StreamStarted {
                ctx: AgentContext::new("root"),
                session_id: root.id.clone(),
            },
        );
        run_ev(
            &mut state,
            Event::TokenUsage {
                ctx: AgentContext::new("root"),
                session_id: root.id.clone(),
                usage: Usage {
                    context_limit: 10_000,
                    cost: root.total_cost(),
                    ..Default::default()
                },
                assistant_message_empty: false,
            },
        );

        let mut child = Session::new();
        child.parent_id = root.id.clone();
        child.messages.push(leantui_cost_item("developer", 0.05));
        run_ev(
            &mut state,
            Event::StreamStarted {
                ctx: AgentContext::new("developer"),
                session_id: child.id.clone(),
            },
        );
        run_ev(
            &mut state,
            Event::TokenUsage {
                ctx: AgentContext::new("developer"),
                session_id: child.id.clone(),
                usage: Usage {
                    context_limit: 10_000,
                    cost: child.total_cost(),
                    ..Default::default()
                },
                assistant_message_empty: false,
            },
        );
        assert!((state.status.cost - 0.15).abs() < 0.0001);

        run_ev(
            &mut state,
            Event::StreamStopped {
                ctx: AgentContext::new("developer"),
                stream_id: String::new(),
                session_id: child.id.clone(),
                reason: "normal".to_string(),
                finish_reason: None,
            },
        );
        root.add_live_sub_session(child);
        run_ev(
            &mut state,
            Event::TokenUsage {
                ctx: AgentContext::new("root"),
                session_id: root.id.clone(),
                usage: ruagent_runtime::runtime::local::LocalRuntime::session_usage(
                    &root, 10_000, 0.0,
                ),
                assistant_message_empty: false,
            },
        );
        assert!((state.status.cost - 0.15).abs() < 0.0001);
    }

    // TestSessionCompactionDrivesGaugeState
    #[test]
    fn session_compaction_drives_gauge_state() {
        let mut state = bare_state();
        run_ev(
            &mut state,
            Event::StreamStarted {
                ctx: AgentContext::new("root"),
                session_id: "root-session".to_string(),
            },
        );
        run_ev(
            &mut state,
            Event::TokenUsage {
                ctx: AgentContext::new("root"),
                session_id: "root-session".to_string(),
                usage: Usage {
                    input_tokens: 6_000,
                    output_tokens: 3_000,
                    context_length: 9_000,
                    context_limit: 10_000,
                    compaction_threshold: 0.95,
                    ..Default::default()
                },
                assistant_message_empty: false,
            },
        );
        assert!((state.status.compaction_threshold - 0.95).abs() < 0.0001);
        assert!(render_context(&state.status).contains("90%"));

        run_ev(
            &mut state,
            Event::SessionCompaction {
                ctx: AgentContext::new("root"),
                session_id: "root-session".to_string(),
                status: "started".to_string(),
                outcome: String::new(),
            },
        );
        assert!(state.status.compacting);
        let out = render_context(&state.status);
        assert!(out.contains("compacting…"));
        assert!(!out.contains("90%"));

        run_ev(
            &mut state,
            Event::SessionCompaction {
                ctx: AgentContext::new("root"),
                session_id: "root-session".to_string(),
                status: "completed".to_string(),
                outcome: "applied".to_string(),
            },
        );
        assert!(!state.status.compacting);
        let out = render_context(&state.status);
        assert!(!out.contains("compacting…"));
        assert!(out.contains("90%"));
    }
}
