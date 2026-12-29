//! Port of `docker-agent/pkg/tui/page/chat/runtime_events.go`.

use std::sync::Arc;
use std::time::{Duration, Instant};

use ruagent_core::tools::{Tool, ToolCall, ToolCallResult};
use ruagent_runtime::runtime::event::Event;
use ruagent_runtime::session::TitleSource;
use ruagent_support::sound;
use ruagent_tools::builtin::shell::TOOL_NAME_SHELL;

use crate::components::messages::{
    RoutingDecision, SessionRecoveredEvent, ToolCallOutputEvent, ToolCallResponseEvent,
};
use crate::components::notification;
use crate::components::sidebar::TransferTimer;
use crate::components::transcript::with_tool_renderers;
use crate::core::cmd_handler;
use crate::core::layout::Model as _;
use crate::dialog::{common::dialog::OpenDialogMsg, new_attention_dialog};
use crate::messages::{ExitAfterFirstResponseMsg, RoutedMsg};
use crate::service::SessionTitleEvent;
use crate::tea::{self, Cmd, Msg};
use crate::types::ToolStatus;
use crate::userconfig;

use super::chat::ChatPage;
use super::effects::GlobalMsg;

impl ChatPage {
    pub(crate) fn handle_runtime_event(&mut self, msg: &Msg) -> (bool, Cmd) {
        let Some(ev) = msg.downcast_ref::<Event>() else {
            return (false, Cmd::none());
        };
        let event = ev.clone();
        match event {
            Event::Error { error, .. } => {
                if userconfig::sound_settings().sound {
                    sound::play(sound::Event::Failure);
                }
                (true, self.messages.add_error_message(&error))
            }
            Event::Warning {
                ctx,
                message,
                session_id,
            } => {
                if self.is_sub_session_event(&session_id) {
                    let label = if ctx.agent_name.is_empty() {
                        "sub-agent"
                    } else {
                        &ctx.agent_name
                    };
                    (
                        true,
                        notification::warning_cmd(format!("{label}: {message}")),
                    )
                } else {
                    (true, notification::warning_cmd(message))
                }
            }
            Event::ModelFallback {
                ctx,
                failed_model,
                fallback_model,
                reason,
                ..
            } => {
                self.sidebar
                    .set_agent_info(&ctx.agent_name, &fallback_model, "", 0, "", 0);
                let fallback_msg = format!(
                    "Model {failed_model} failed ({reason}), switching to {fallback_model}"
                );
                (true, notification::warning_cmd(fallback_msg))
            }
            Event::StreamStarted {
                ctx, session_id, ..
            } => (
                true,
                self.handle_stream_started(&ctx.agent_name, &session_id),
            ),
            Event::SessionRecovered { session_id, .. } => {
                if self.is_sub_session_event(&session_id) {
                    return (true, Cmd::none());
                }
                self.stream_depth = 0;
                self.agent_stack.clear();
                self.session_streams.reset();
                self.msg_cancel = None;
                self.stream_cancelled = false;
                let content_sess = self.content_session(&session_id);
                self.content_identity.finish(&content_sess);
                self.sidebar.reset_stream_tracking();
                let cleanup = self.messages.update(tea::msg(SessionRecoveredEvent));
                let sidebar_cmd = self.forward_to_sidebar(ev.clone());
                let finish_cmd = self.finish_work_turn();
                let pending_cmd = self.set_pending_response(false);
                (
                    true,
                    tea::batch(vec![cleanup, sidebar_cmd, finish_cmd, pending_cmd]),
                )
            }
            Event::StreamStopped {
                ctx,
                session_id,
                reason,
                ..
            } => (
                true,
                self.handle_stream_stopped(&ctx.agent_name, &session_id, &reason),
            ),
            Event::UserMessage {
                message,
                session_position,
                ..
            } => {
                self.show_startup_banner = false;
                self.consume_pending_message(&message);
                (
                    true,
                    self.messages
                        .replace_loading_with_user(&message, session_position as isize),
                )
            }
            Event::AgentChoice {
                ctx,
                session_id,
                message_id,
                content,
                ..
            } => (
                true,
                self.handle_agent_choice(&ctx.agent_name, &session_id, &message_id, &content),
            ),
            Event::AgentChoiceReasoningReset {
                ctx,
                session_id,
                message_id,
            } => {
                let content_sess = self.content_session(&session_id);
                let identity = self.content_identity.resolve(&content_sess, &message_id);
                (
                    true,
                    self.messages.reset_reasoning_content(
                        &identity.session_id,
                        &identity.message_id,
                        &ctx.agent_name,
                    ),
                )
            }
            Event::AgentChoiceReasoning {
                ctx,
                session_id,
                message_id,
                content,
                ..
            } => (
                true,
                self.handle_agent_choice_reasoning(
                    &ctx.agent_name,
                    &session_id,
                    &message_id,
                    &content,
                ),
            ),
            Event::MessageAdded {
                ctx,
                session_id,
                message,
                ..
            } => (
                true,
                self.handle_message_added(&session_id, &ctx.agent_name, message.as_ref().as_ref()),
            ),
            Event::ShellOutput {
                command_id,
                command,
                output,
                error,
                done,
                ..
            } => {
                let next_turn = if done && self.shell_commands.remove(&command_id) {
                    if self.ready_for_next_turn() {
                        self.process_next_queued_message()
                    } else {
                        Cmd::none()
                    }
                } else {
                    Cmd::none()
                };
                let shell_cmd =
                    self.handle_shell_command(&command_id, &command, &output, &error, done);
                (true, tea::batch(vec![shell_cmd, next_turn]))
            }
            Event::ToolCallsRetracted { tool_call_ids, .. } => {
                self.messages.remove_tool_calls(&tool_call_ids);
                (true, Cmd::none())
            }
            Event::PartialToolCall {
                ctx,
                tool_call,
                tool_definition,
            } => (
                true,
                self.handle_partial_tool_call(&ctx.agent_name, tool_call, tool_definition),
            ),
            Event::ToolCall {
                ctx,
                tool_call,
                tool_definition,
                ..
            } => (
                true,
                self.handle_tool_call(&ctx.agent_name, tool_call, tool_definition, ev.clone()),
            ),
            Event::ToolCallConfirmation {
                ctx,
                tool_call,
                tool_definition,
                ..
            } => (
                true,
                self.handle_tool_call_confirmation(
                    &ctx.agent_name,
                    tool_call,
                    tool_definition,
                    ev.clone(),
                ),
            ),
            Event::ToolCallOutput {
                tool_call_id,
                output,
                ..
            } => (true, self.handle_tool_call_output(&tool_call_id, &output)),
            Event::ToolCallResponse {
                tool_call_id,
                response,
                result,
                tool_definition,
                ..
            } => (
                true,
                self.handle_tool_call_response(
                    &tool_call_id,
                    &response,
                    result.as_ref(),
                    &tool_definition,
                    ev.clone(),
                ),
            ),
            Event::BackgroundAgentStatus { .. } => (true, self.forward_to_sidebar(ev.clone())),
            Event::EvaluationUsage { evaluation, .. } => {
                if let Some(sess) = self.app.as_ref().and_then(|a| a.session()) {
                    sess.write().unwrap().add_evaluation(&evaluation);
                }
                (true, Cmd::none())
            }
            Event::TokenUsage {
                ctx,
                session_id,
                usage,
                ..
            } => {
                self.handle_token_usage(&ctx.agent_name, &session_id, &usage);
                (true, Cmd::none())
            }
            Event::AgentInfo {
                ctx,
                welcome_message,
                model,
                description,
                context_limit,
                ..
            } => {
                let sidebar_cmd = self.forward_to_sidebar(ev.clone());
                if !welcome_message.is_empty() {
                    self.show_startup_banner = false;
                }
                self.sidebar.set_agent_info(
                    &ctx.agent_name,
                    &model,
                    &description,
                    context_limit,
                    "",
                    0,
                );
                self.messages.add_welcome_message(&welcome_message);
                (true, sidebar_cmd)
            }
            Event::TeamInfo {
                available_agents, ..
            } => {
                self.sidebar.set_team_info(available_agents);
                (true, Cmd::none())
            }
            Event::AgentSwitching {
                switching,
                from_agent,
                to_agent,
                ..
            } => (
                true,
                self.handle_agent_switching(switching, &from_agent, &to_agent),
            ),
            Event::RoutingDecision { decision, .. } => {
                if self.route_cancelled() {
                    return (true, Cmd::none());
                }
                let parsed = decision.as_ref().map(parse_routing_decision);
                (true, self.messages.add_routing_decision(parsed.as_ref()))
            }
            Event::AgentRoute {
                from_agent,
                to_agent,
                selected,
                probability,
                ..
            } => {
                if self.route_cancelled() {
                    return (true, Cmd::none());
                }
                (
                    true,
                    notification::info_cmd(route_summary(
                        &from_agent,
                        &to_agent,
                        &selected,
                        probability,
                    )),
                )
            }
            Event::ToolsetInfo { .. } => {
                if let Some(app) = &self.app {
                    let count = app.current_agent_skills(&self.ctx()).len();
                    self.sidebar.set_skills_info(count);
                }
                (true, self.forward_to_sidebar(ev.clone()))
            }
            Event::SessionTitle {
                session_id,
                title,
                version,
                source,
                ..
            } => {
                let parsed_source = match source.as_str() {
                    "auto" => TitleSource::Auto,
                    "manual" => TitleSource::Manual,
                    _ => TitleSource::Unset,
                };
                let cmd = self.sidebar.update(tea::msg(SessionTitleEvent {
                    session_id,
                    title,
                    version,
                    source: parsed_source,
                }));
                (true, cmd)
            }
            Event::SessionCompaction {
                ctx,
                session_id,
                status,
                outcome,
            } => {
                let sidebar_cmd = self.forward_to_sidebar(ev.clone());
                if self.is_sub_session_event(&session_id) {
                    let notice = sub_session_compaction_notice(&ctx.agent_name, &status, &outcome);
                    return (true, tea::batch(vec![sidebar_cmd, notice]));
                }
                if status == "completed" {
                    let notice_cmd = root_compaction_notice(&outcome);
                    if self.stream_depth > 0 {
                        return (true, tea::batch(vec![sidebar_cmd, notice_cmd]));
                    }
                    self.msg_cancel = None;
                    return (
                        true,
                        tea::batch(vec![
                            sidebar_cmd,
                            self.finish_work_turn(),
                            self.set_pending_response(false),
                            self.process_next_queued_message(),
                            self.messages.scroll_to_bottom(),
                            notice_cmd,
                        ]),
                    );
                }
                (true, sidebar_cmd)
            }
            Event::RagIndexingStarted { .. }
            | Event::RagIndexingProgress { .. }
            | Event::RagIndexingCompleted { .. } => (true, self.forward_to_sidebar(ev.clone())),
            Event::BudgetUsage { .. } => (true, self.forward_to_sidebar(ev.clone())),
            Event::BudgetExceeded {
                config_path,
                used,
                max,
                ..
            } => (true, self.handle_budget_exceeded(&config_path, &used, &max)),
            Event::MaxIterationsReached { .. } => {
                (true, self.handle_max_iterations_reached(ev.clone()))
            }
            Event::ElicitationRequest { .. } => (true, self.handle_elicitation_request(ev.clone())),
            _ => (false, Cmd::none()),
        }
    }

    pub(crate) fn forward_to_sidebar(&mut self, ev: Event) -> Cmd {
        self.sidebar.update(tea::msg(ev))
    }

    pub(crate) fn is_sub_session_event(&self, session_id: &str) -> bool {
        if session_id.is_empty() {
            return false;
        }
        let Some(sess) = self.app.as_ref().and_then(|a| a.session()) else {
            return false;
        };
        let guard = sess.read().unwrap();
        guard.id != session_id
    }

    fn handle_token_usage(
        &mut self,
        agent_name: &str,
        session_id: &str,
        usage: &ruagent_runtime::runtime::event::Usage,
    ) {
        if session_id.is_empty() {
            return;
        }
        self.sidebar.set_token_usage(session_id, agent_name, usage);
        if let Some(sess) = self.app.as_ref().and_then(|a| a.session()) {
            let mut guard = sess.write().unwrap();
            if session_id == guard.id {
                guard.set_usage(usage.input_tokens, usage.output_tokens);
            }
        }
    }

    fn handle_stream_started(&mut self, agent_name: &str, session_id: &str) -> Cmd {
        let content_sess = self.content_session(session_id);
        self.content_identity.finish(&content_sess);
        self.session_streams.start(&content_sess);
        if self.content_session_id == content_sess {
            self.messages.break_message_group();
        }
        self.stream_cancelled = false;
        self.stream_depth += 1;
        self.agent_stack.push(agent_name.to_string());
        self.stream_start_time = Some(Instant::now());
        let spinner_cmd = self.set_working(true);
        let pending_cmd = self.set_pending_response(true);
        tea::batch(vec![pending_cmd, spinner_cmd])
    }

    pub(crate) fn content_session(&self, session_id: &str) -> String {
        if !session_id.is_empty() {
            return session_id.to_string();
        }
        self.app
            .as_ref()
            .and_then(|a| a.session())
            .map(|s| s.read().unwrap().id.clone())
            .unwrap_or_default()
    }

    pub(crate) fn track_content_session(&mut self, session_id: &str) {
        let sid = self.content_session(session_id);
        if sid != self.content_session_id {
            self.messages.break_message_group();
            self.content_session_id = sid;
        }
    }

    fn handle_agent_choice(
        &mut self,
        agent_name: &str,
        session_id: &str,
        message_id: &str,
        content: &str,
    ) -> Cmd {
        if self.stream_cancelled {
            return Cmd::none();
        }
        self.track_content_session(session_id);
        let content_sess = self.content_session(session_id);
        let identity = self.content_identity.resolve(&content_sess, message_id);
        self.has_received_assistant_content = true;
        let _ = self.set_pending_response(false);
        let activity_cmd = self.sidebar.set_agent_activity(agent_name);
        let append_cmd = self.messages.append_assistant_content(
            &identity.session_id,
            &identity.message_id,
            agent_name,
            content,
        );
        tea::batch(vec![activity_cmd, append_cmd])
    }

    fn handle_agent_choice_reasoning(
        &mut self,
        agent_name: &str,
        session_id: &str,
        message_id: &str,
        content: &str,
    ) -> Cmd {
        if self.stream_cancelled {
            return Cmd::none();
        }
        self.track_content_session(session_id);
        let content_sess = self.content_session(session_id);
        let identity = self.content_identity.resolve(&content_sess, message_id);
        let _ = self.set_pending_response(false);
        let activity_cmd = self.sidebar.set_agent_activity(agent_name);
        let append_cmd = self.messages.append_reasoning_content(
            &identity.session_id,
            &identity.message_id,
            agent_name,
            content,
        );
        tea::batch(vec![activity_cmd, append_cmd])
    }

    fn handle_agent_switching(&mut self, switching: bool, from_agent: &str, to_agent: &str) -> Cmd {
        if self.stream_cancelled {
            return Cmd::none();
        }
        let res = self
            .sidebar
            .set_agent_switching(switching, from_agent, to_agent);
        let timers_cmd = self.schedule_transfer_timers(res.timers);
        let cmd = tea::batch(vec![res.cmd, timers_cmd]);
        if !res.accepted {
            return cmd;
        }
        if switching {
            self.messages.add_agent_delegation(from_agent, to_agent);
            return cmd;
        }
        let return_cmd = self.messages.add_agent_return(from_agent, to_agent);
        tea::batch(vec![cmd, return_cmd, self.messages.scroll_to_bottom()])
    }

    fn handle_stream_stopped(&mut self, _agent_name: &str, session_id: &str, reason: &str) -> Cmd {
        let content_sess = self.content_session(session_id);
        self.content_identity.finish(&content_sess);
        let complete_cmd = if self.session_streams.stop(&content_sess) {
            self.messages.complete_session(&content_sess)
        } else {
            Cmd::none()
        };
        if self.content_session_id == content_sess {
            self.messages.break_message_group();
        }
        if self.stream_depth > 0 {
            self.stream_depth -= 1;
            if !self.agent_stack.is_empty() {
                self.agent_stack.pop();
            }
        }

        if self.stream_depth > 0 {
            let _ = self.set_pending_response(false);
            return tea::batch(vec![
                complete_cmd,
                self.messages.scroll_to_bottom(),
                self.set_pending_response(true),
            ]);
        }

        if let Some(cb) = &self.on_run_finish {
            cb(reason);
        }
        let finalize_cmd = self.messages.finalize_stream();
        let sound_cfg = userconfig::sound_settings();
        if sound_cfg.sound && is_successful_stop(reason) {
            if let Some(started) = self.stream_start_time {
                let threshold = Duration::from_secs(sound_cfg.effective_threshold_secs());
                if started.elapsed() >= threshold {
                    sound::play(sound::Event::Success);
                }
            }
        }
        self.msg_cancel = None;
        self.stream_cancelled = false;
        let spinner_cmd = self.finish_work_turn();
        let _ = self.set_pending_response(false);
        let queue_cmd = self.process_next_queued_message();

        let should_exit = self
            .app
            .as_ref()
            .is_some_and(|a| a.should_exit_after_first_response());
        let exit_cmd = if should_exit && self.has_received_assistant_content {
            let routing_id = self.routing_id.clone();
            let application = self.app.clone();
            let origin = Some(Arc::clone(&self.route_scope));
            self.global(tea::tick(Duration::from_millis(50), move |_| {
                if routing_id.is_empty() {
                    tea::msg(ExitAfterFirstResponseMsg)
                } else {
                    tea::msg(GlobalMsg {
                        tab_id: routing_id,
                        origin,
                        application,
                        inner: tea::msg(ExitAfterFirstResponseMsg),
                    })
                }
            }))
        } else {
            Cmd::none()
        };

        tea::batch(vec![
            complete_cmd,
            finalize_cmd,
            self.messages.scroll_to_bottom(),
            spinner_cmd,
            queue_cmd,
            exit_cmd,
        ])
    }

    fn handle_partial_tool_call(
        &mut self,
        agent_name: &str,
        tool_call: ToolCall,
        tool_definition: Option<Tool>,
    ) -> Cmd {
        let _ = self.set_pending_response(false);
        let tool_def = tool_definition.unwrap_or_default();
        let activity_cmd = self.sidebar.set_agent_activity(agent_name);
        let tool_cmd = self.messages.add_or_update_tool_call(
            agent_name,
            tool_call,
            tool_def,
            ToolStatus::Pending,
        );
        tea::batch(vec![
            activity_cmd,
            tool_cmd,
            self.messages.scroll_to_bottom(),
        ])
    }

    fn handle_tool_call_confirmation(
        &mut self,
        agent_name: &str,
        tool_call: ToolCall,
        tool_definition: Tool,
        event: Event,
    ) -> Cmd {
        let spinner_cmd = self.set_working(false);
        let tool_cmd = self.messages.add_or_update_tool_call(
            agent_name,
            tool_call,
            tool_definition,
            ToolStatus::Confirmation,
        );
        let dialog_cmd = self.attention_dialog_cmd(event);
        tea::batch(vec![
            tool_cmd,
            self.messages.scroll_to_bottom(),
            spinner_cmd,
            dialog_cmd,
        ])
    }

    fn handle_tool_call(
        &mut self,
        agent_name: &str,
        tool_call: ToolCall,
        tool_definition: Tool,
        event: Event,
    ) -> Cmd {
        let _ = self.set_pending_response(false);
        let spinner_cmd = self.set_working(true);
        let sidebar_cmd = self.forward_to_sidebar(event);
        let tool_cmd = self.messages.add_or_update_tool_call(
            agent_name,
            tool_call,
            tool_definition,
            ToolStatus::Running,
        );
        tea::batch(vec![
            tool_cmd,
            self.messages.scroll_to_bottom(),
            spinner_cmd,
            sidebar_cmd,
        ])
    }

    fn handle_tool_call_output(&mut self, tool_call_id: &str, output: &str) -> Cmd {
        let ev = ToolCallOutputEvent {
            tool_call_id: tool_call_id.to_string(),
            output: output.to_string(),
        };
        tea::batch(vec![
            self.messages.append_tool_output(&ev),
            self.messages.scroll_to_bottom(),
        ])
    }

    fn handle_shell_command(
        &mut self,
        command_id: &str,
        command: &str,
        output: &str,
        error: &str,
        done: bool,
    ) -> Cmd {
        if command_id.is_empty() {
            return self.messages.add_shell_output_message(output);
        }

        let tool_def = Tool {
            name: TOOL_NAME_SHELL.to_string(),
            ..Default::default()
        };
        if !command.is_empty() {
            let arguments = serde_json::json!({ "cmd": command }).to_string();
            let tool_call = ToolCall {
                id: command_id.to_string(),
                function: ruagent_core::tools::FunctionCall {
                    name: TOOL_NAME_SHELL.to_string(),
                    arguments,
                },
                ..Default::default()
            };
            if !done {
                return tea::batch(vec![
                    self.messages.add_or_update_tool_call(
                        "",
                        tool_call,
                        tool_def,
                        ToolStatus::Running,
                    ),
                    self.messages.scroll_to_bottom(),
                ]);
            }
        }

        if !done {
            let ev = ToolCallOutputEvent {
                tool_call_id: command_id.to_string(),
                output: output.to_string(),
            };
            return tea::batch(vec![
                self.messages.append_tool_output(&ev),
                self.messages.scroll_to_bottom(),
            ]);
        }

        let response = if !error.is_empty() && output.is_empty() {
            format!("Error: {error}")
        } else {
            output.to_string()
        };
        let status = if error.is_empty() {
            ToolStatus::Completed
        } else {
            ToolStatus::Error
        };
        let resp_ev = ToolCallResponseEvent {
            tool_call_id: command_id.to_string(),
            response: response.clone(),
            result: Some(ToolCallResult {
                output: response,
                is_error: !error.is_empty(),
                ..Default::default()
            }),
        };
        tea::batch(vec![
            self.messages.add_tool_result(&resp_ev, status),
            self.messages.scroll_to_bottom(),
        ])
    }

    fn handle_tool_call_response(
        &mut self,
        tool_call_id: &str,
        response: &str,
        result: Option<&ToolCallResult>,
        tool_definition: &Tool,
        event: Event,
    ) -> Cmd {
        let spinner_cmd = self.set_working(true);
        let sidebar_cmd = self.forward_to_sidebar(event);

        let is_err = result.is_some_and(|r| r.is_error);
        let status = if is_err {
            ToolStatus::Error
        } else {
            ToolStatus::Completed
        };
        let resp_ev = ToolCallResponseEvent {
            tool_call_id: tool_call_id.to_string(),
            response: response.to_string(),
            result: result.cloned(),
        };
        let tool_cmd = self.messages.add_tool_result(&resp_ev, status);

        if tool_definition.category == "todo" && !is_err {
            let _ = self.sidebar.set_todos(result);
        }

        tea::batch(vec![
            tool_cmd,
            self.messages.scroll_to_bottom(),
            spinner_cmd,
            sidebar_cmd,
        ])
    }

    fn handle_budget_exceeded(&mut self, config_path: &str, used: &str, max: &str) -> Cmd {
        let spinner_cmd = self.set_working(false);
        let warn_cmd = notification::warning_cmd(format!(
            "Run stopped by {config_path} — used {used} of {max}."
        ));
        tea::batch(vec![spinner_cmd, warn_cmd])
    }

    fn handle_max_iterations_reached(&mut self, event: Event) -> Cmd {
        let spinner_cmd = self.set_working(false);
        let dialog_cmd = self.attention_dialog_cmd(event);
        tea::batch(vec![spinner_cmd, dialog_cmd])
    }

    fn handle_elicitation_request(&mut self, event: Event) -> Cmd {
        let spinner_cmd = self.set_working(false);
        let dialog_cmd = self.attention_dialog_cmd(event);
        tea::batch(vec![spinner_cmd, dialog_cmd])
    }

    pub(crate) fn attention_dialog_cmd(&self, event: Event) -> Cmd {
        if !self.routing_id.is_empty() {
            return Cmd::none();
        }
        let responder = self.app.as_ref().and_then(|a| a.elicitation_responder());
        let state: Option<Arc<dyn crate::dialog::toolconfirmation::ConfirmationSessionState>> =
            Some(Arc::clone(&self.session_state)
                as Arc<
                    dyn crate::dialog::toolconfirmation::ConfirmationSessionState,
                >);
        let opts = vec![with_tool_renderers(Arc::clone(&self.tool_renderers))];
        let Some(model) = new_attention_dialog(
            &self.ctx(),
            Arc::clone(&self.ar),
            responder,
            state,
            &event,
            opts,
        ) else {
            return Cmd::none();
        };
        cmd_handler(OpenDialogMsg {
            model,
            originating_event: Some(tea::msg(event)),
        })
    }

    pub(crate) fn schedule_transfer_timers(&mut self, timers: Vec<TransferTimer>) -> Cmd {
        if timers.is_empty() {
            return Cmd::none();
        }
        let cmds: Vec<Cmd> = timers
            .into_iter()
            .map(|t| self.routed_timer_cmd(t))
            .collect();
        let batched = tea::batch(cmds);
        self.tab_local(batched)
    }

    pub(crate) fn routed_timer_cmd(&self, timer: TransferTimer) -> Cmd {
        if self.routing_id.is_empty() {
            return timer.cmd();
        }
        let routing_id = self.routing_id.clone();
        let msg = timer.msg;
        tea::tick(timer.duration, move |_| {
            tea::msg(RoutedMsg {
                session_id: routing_id,
                inner: tea::msg(msg),
                valid: None,
                scope: None,
            })
        })
    }
    fn route_cancelled(&self) -> bool {
        self.stream_cancelled && self.msg_cancel.is_none()
    }
}

fn parse_routing_decision(v: &serde_json::Value) -> RoutingDecision {
    let str_field = |k: &str| {
        v.get(k)
            .and_then(|val| val.as_str())
            .unwrap_or("")
            .to_string()
    };
    RoutingDecision {
        id: str_field("id"),
        invocation_id: str_field("invocation_id"),
        step_id: str_field("step_id"),
        phase: str_field("phase"),
        from_agent: str_field("from_agent"),
        to_agent: str_field("to_agent"),
        action: str_field("action"),
        evaluator: str_field("evaluator"),
        selected: str_field("selected"),
        probability: v.get("probability").and_then(|val| val.as_f64()),
        model: str_field("model"),
        fallback_reason: str_field("fallback_reason"),
        reason: str_field("reason"),
    }
}

fn root_compaction_notice(outcome: &str) -> Cmd {
    match outcome {
        "" | "applied" => notification::success_cmd("Session compacted successfully."),
        "skipped" => notification::info_cmd("Session compaction skipped."),
        _ => Cmd::none(),
    }
}

fn sub_session_compaction_notice(agent_name: &str, status: &str, outcome: &str) -> Cmd {
    if status != "completed" {
        return Cmd::none();
    }
    let label = if agent_name.is_empty() {
        "sub-agent"
    } else {
        agent_name
    };
    match outcome {
        "" | "applied" => notification::success_cmd(format!("Compacted {label}'s session.")),
        "skipped" => notification::info_cmd(format!("Compaction skipped for {label}'s session.")),
        "failed" => notification::error_cmd(format!("Compaction failed for {label}'s session.")),
        _ => Cmd::none(),
    }
}

pub(crate) fn is_successful_stop(reason: &str) -> bool {
    matches!(reason, "" | "normal" | "continue" | "steered")
}

fn route_summary(
    from_agent: &str,
    to_agent: &str,
    selected: &str,
    probability: Option<f64>,
) -> String {
    let mut summary = format!("Routing {from_agent} → {to_agent}");
    if !selected.is_empty() {
        summary.push_str(&format!(" ({selected}"));
        if let Some(p) = probability {
            summary.push_str(&format!(" {:.0}%", p * 100.0));
        }
        summary.push(')');
    }
    summary
}
