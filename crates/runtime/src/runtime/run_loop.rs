//! Port of docker-agent `pkg/runtime/loop.go` (`RunStream`,
//! `runStreamLoop`, `runTurn`, `callModel`, `runTools`, `afterAnswer`,
//! `recordAssistantMessage`, `getTools`, `emptyTurnWarning`), the
//! steering/follow-up helpers of `continuation.go` and the runtime side of
//! `tool_dispatch.go` (`processToolCalls`, `sinkEmitter`).
//!
//! Deviations (packages not ported yet): no routing, harnesses, response
//! cache, durable run records, budgets, structured output, MCP apps, plan
//! subscriptions, reprobe of toolsets, per-tool model overrides or OTel
//! spans. `go` + channel becomes `tokio::spawn` + an unbounded sink; the
//! receiver closes once every sink clone is dropped, after StreamStopped.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::sync::atomic::Ordering;

use async_trait::async_trait;
use ruagent_core::chat::{FinishReason, Message as ChatMessage, MessageRole};
use ruagent_core::provider::{ModelId, Provider};
use ruagent_core::tools::{Tool, ToolCall};
use ruagent_core::{Context, Error};
use tokio::sync::mpsc;

use super::agent_delegation::{
    HandoffHandler, TOOL_NAME_HANDOFF, TOOL_NAME_TRANSFER_TASK, TransferTaskHandler,
};
use super::conversation_state::{ConversationTodoLists, ThoughtAppender};
use super::evaluator_usage::{EvaluatorAccounting, EvaluatorAccountingKey};
use super::event::{Event, EventSink, MessageUsage};
use super::fallback::IdleStreamRetryAllowance;
use super::hooks;
use super::local::{Inner, LocalRuntime, ModelDefinition, compute_message_cost};
use super::loop_steps::*;
use super::message_queue::QueuedMessage;
use super::prompt_file_guard::observe_prompt_sources;
use super::routing::{
    AGENT_SWITCH_KIND_FORCE_HANDOFF, RouteOutcome, RouteState, TURN_END_REASON_FORCE_HANDOFF,
};
use super::session_compaction::added_context_tokens;
use super::skill_runner::RunSkillHandler;
use super::streaming::{StreamResult, canonical_tool_name};
use super::structured_output::{
    append_structured_output_tool, reminder_messages, structured_output_enabled,
};
use super::toolexec::{
    Dispatcher, Emitter, LoopDetector, RuntimeToolHandler, resolve_model_override,
};
use crate::agent::Agent;
use crate::session::{self, SharedSession};
use ruagent_tools::builtin::skills::TOOL_NAME_RUN_SKILL;

/// Go `defaultLoopThreshold` in runStreamLoop.
const DEFAULT_LOOP_THRESHOLD: usize = 5;

/// Go `turnControl`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TurnControl {
    Continue,
    Exit,
}

impl LoopState {
    /// Go `recordToolCalls`: counts a batch and reports a degenerate loop.
    fn record_tool_calls(&mut self, calls: &[ToolCall], exempt: &[String]) -> bool {
        self.loop_detector.record(calls, exempt)
    }

    /// Go `resetToolCallCount`.
    fn reset_tool_call_count(&mut self) {
        self.loop_detector.reset();
    }
}

/// Go `lastSuccessfulToolCallID`: the newest non-error tool result (the
/// load point for newly deferred tools).
pub fn last_successful_tool_call_id(messages: &[ChatMessage]) -> &str {
    messages
        .iter()
        .rev()
        .find(|m| m.role == MessageRole::Tool && !m.is_error)
        .map_or("", |m| m.tool_call_id.as_str())
}

/// Go `steerResult`.
#[derive(Default)]
struct SteerResult {
    drained: bool,
    message_count_before: usize,
    stop: bool,
    stop_msg: String,
    context_msgs: Vec<ChatMessage>,
}

/// Go `appendNewlineToQueuedMessage`: some chat templates glue adjacent
/// user messages together; only a trailing text part is extended.
fn append_newline_to_queued_message(mut sm: super::QueuedMessage) -> super::QueuedMessage {
    match sm.multi_content.last_mut() {
        None => sm.content.push('\n'),
        Some(p) if p.kind == Some(ruagent_core::chat::MessagePartType::Text) => p.text.push('\n'),
        Some(_) => {}
    }
    sm
}

/// Go `loopState` / `runState` (the ported subset).
pub(crate) struct LoopState {
    iteration: i32,
    max_iterations: i32,
    overflow_compactions: i32,
    prev_agent_name: String,
    prev_turn_made_tool_calls: bool,
    session_start_msgs: Vec<ChatMessage>,
    /// Go `SessionStartLegacyMsgs`: session-start context plus its reported
    /// sources as system messages (the non-cache-stable prompt path).
    session_start_legacy_msgs: Vec<ChatMessage>,
    user_prompt_msgs: Vec<ChatMessage>,
    loop_detector: LoopDetector,
    exit_reason: String,
    finish_reason: Option<FinishReason>,
    idle_retry: Option<IdleStreamRetryAllowance>,
    /// Prompt-file instruction sources from session_start / user_prompt
    /// hooks, checked by the prompt_file_guard before each model call.
    prompt_sources: Vec<ruagent_hooks::InstructionContext>,
    /// Go `ToolModelOverride`: the model the last batch's tools asked for,
    /// used for the next model call only.
    tool_model_override: String,
    /// Go `loopState.Route`: the hook-routed invocation, if routed.
    route: Option<RouteState>,
    /// Go `StructuredOutputReminders`: transient reminders injected since
    /// the last accepted structured output; reset on agent switch.
    structured_output_reminders: i32,
}

struct Turn<'a> {
    sess: &'a SharedSession,
    a: Arc<Agent>,
    model: Arc<dyn Provider>,
    model_id: ModelId,
    m: Option<ModelDefinition>,
    context_limit: i64,
    tools: Vec<Tool>,
    events: &'a EventSink,
}

/// Go `modelAnswer`.
struct ModelAnswer {
    calls: Vec<ToolCall>,
    content: String,
    finish_reason: Option<FinishReason>,
    stopped: bool,
    messages: usize,
    /// Go `answer.Model`: the model that served the answer.
    model: ModelId,
    /// Go `answer.Validated`: a structured-output call finalized the turn.
    validated: bool,
}

/// Go `emptyTurnWarning`.
pub fn empty_turn_warning(
    res: &StreamResult,
    prev_tools: bool,
    model: &str,
    reason: FinishReason,
) -> String {
    let r = reason.as_str();
    if !res.reasoning_content.trim().is_empty() {
        format!(
            "Model {model} produced only reasoning and no reply (stop reason: {r}). Thinking-mode models can emit reasoning tokens without a final answer; the reasoning is not used as the response. Send a follow-up to continue if the task is unfinished."
        )
    } else if reason == FinishReason::Stop && prev_tools {
        format!(
            "Model {model} stopped without a final reply after using tools (stop reason: {r}). Send a follow-up to continue if the task is unfinished."
        )
    } else {
        format!(
            "Model {model} returned an empty response (stop reason: {r}). Send a follow-up to continue if the task is unfinished."
        )
    }
}

/// Go `filterExcludedTools`.
pub fn filter_excluded_tools(tools: Vec<Tool>, excluded: &[String]) -> Vec<Tool> {
    if excluded.is_empty() {
        return tools;
    }
    let set: HashSet<&str> = excluded.iter().map(String::as_str).collect();
    tools
        .into_iter()
        .filter(|t| !set.contains(t.name.as_str()))
        .collect()
}

/// Go `appendClientTools`: offers the session's client-executed tools. A
/// tool of the agent keeps its name: a client tool never shadows it.
fn append_client_tools(mut agent_tools: Vec<Tool>, client: Vec<Tool>) -> Vec<Tool> {
    if client.is_empty() {
        return agent_tools;
    }
    let taken: HashSet<String> = agent_tools.iter().map(|t| t.name.clone()).collect();
    for mut t in client {
        if taken.contains(&t.name) {
            continue;
        }
        t.client_executed = true;
        if t.parameters.is_null() {
            t.parameters = serde_json::json!({"type": "object", "properties": {}});
        }
        agent_tools.push(t);
    }
    agent_tools
}

/// Go `awaitsClient`.
fn awaits_client(sess: &SharedSession, calls: &[ToolCall], tools: &[Tool], since: usize) -> bool {
    let client: HashSet<&str> = tools
        .iter()
        .filter(|t| t.client_executed)
        .map(|t| t.name.as_str())
        .collect();
    if client.is_empty() {
        return false;
    }
    let own = sess.read().unwrap().own_messages();
    let answered: HashSet<String> = own
        .iter()
        .skip(since)
        .filter(|m| m.message.role == MessageRole::Tool)
        .map(|m| m.message.tool_call_id.clone())
        .collect();
    calls
        .iter()
        .any(|c| client.contains(c.function.name.as_str()) && !answered.contains(&c.id))
}

/// Go `sinkEmitter`.
struct SinkEmitter {
    rt: LocalRuntime,
    events: EventSink,
}

#[async_trait]
impl Emitter for SinkEmitter {
    fn emit(&self, e: Event) {
        self.events.emit(e);
    }
    async fn add_message(
        &self,
        _ctx: &Context,
        sess: &SharedSession,
        msg: session::Message,
        agent: &str,
    ) {
        self.rt.add_message(sess, msg, agent, &self.events).await;
    }
}

/// Holds a root-stream slot; the decrement runs on drop, mirroring Go's
/// `defer r.activeRootStreams.Add(-1)` inside the stream goroutine
/// (loop.go) — including when the loop panics.
struct RootStreamGuard {
    inner: Arc<Inner>,
}

impl Drop for RootStreamGuard {
    fn drop(&mut self) {
        self.inner
            .active_root_streams
            .fetch_sub(1, Ordering::SeqCst);
    }
}

/// Go `toolCallLoopSink.exemptCalls`: IDs of calls whose tool permits
/// repetition; they never count toward a tool-call loop.
fn exempt_calls(calls: &[ToolCall], tools: &[Tool]) -> Vec<String> {
    calls
        .iter()
        .filter(|c| {
            tools
                .iter()
                .any(|x| x.name == c.function.name && x.allow_repeated_calls)
        })
        .map(|c| c.id.clone())
        .collect()
}

impl LocalRuntime {
    /// Go `runStream`; `idle_retry` enables the one-shot idle retry used by
    /// direct transfer_task children.
    pub(crate) fn run_stream_with(
        &self,
        ctx: &Context,
        sess: SharedSession,
        idle_retry: Option<bool>,
    ) -> mpsc::UnboundedReceiver<Event> {
        tracing::debug!(agent = %self.stream_start_agent_name(&sess), session_id = %Self::sid(&sess), "Starting runtime stream");
        let (sink, rx) = EventSink::channel();
        let rt = self.clone();
        let ctx = ctx.clone();
        // Go runStream counts root streams only; sub-sessions share the
        // root's stream slot.
        let root_stream = !sess.read().unwrap().is_sub_session();
        if root_stream {
            self.inner
                .active_root_streams
                .fetch_add(1, Ordering::SeqCst);
            // Go loop.go:185: install a fresh budget for this run.
            // Sub-sessions deliberately skip this: they share the root's
            // tracker so a fan-out spends against one wallet rather than
            // one allowance per child.
            self.ensure_budget();
        }
        tokio::spawn(async move {
            let _root = root_stream.then(|| RootStreamGuard {
                inner: rt.inner.clone(),
            });
            let idle = idle_retry
                .filter(|b| *b)
                .map(|_| IdleStreamRetryAllowance::enabled(sess.read().unwrap().parent_id.clone()));
            // Go elicitationBridge.swap / finalizeEventChannel: nested
            // streams keep the parent's elicitation pipe.
            let previous = rt.inner.elicitation.bridge.swap(Some(sink.sender()));
            // Go runStream: the session is live for the stream's lifetime.
            let entry = rt.register_live_session(&sess);
            rt.run_stream_loop(&ctx, &sess, idle, &sink).await;
            rt.finish_live_session(&ctx, &entry).await;
            rt.inner.elicitation.bridge.restore_and_close(previous);
        });
        rx
    }

    async fn get_tools(
        &self,
        ctx: &Context,
        sess: &SharedSession,
        a: &Agent,
        events: &EventSink,
    ) -> ruagent_core::Result<Vec<Tool>> {
        if a.has_tool_sets() {
            events.emit(Event::McpInitStarted {
                ctx: super::event::AgentContext::new(a.name()),
            });
        }
        let r = a.tools(ctx).await;
        if a.has_tool_sets() {
            events.emit(Event::McpInitFinished {
                ctx: super::event::AgentContext::new(a.name()),
            });
        }
        let (excluded, client) = {
            let s = sess.read().unwrap();
            (s.excluded_tools.clone(), s.client_tools.clone())
        };
        // Go getTools: the structured-output tool rides on the same error
        // path, so a reserved-name collision or bad schema fails the turn.
        let r = r.inspect_err(|e| {
            tracing::error!(agent = a.name(), error = %e, "Failed to get agent tools");
            self.inner.telemetry.record_error(ctx, &e.to_string());
        });
        let tools = filter_excluded_tools(r?, &excluded);
        let tools = self.skill_sub_session_tools(ctx, sess, a, tools).await;
        let tools = append_structured_output_tool(tools, sess, a)?;
        Ok(append_client_tools(tools, client))
    }

    /// Go `emitHookDrivenShutdown`.
    pub(crate) async fn emit_hook_driven_shutdown(
        &self,
        ctx: &Context,
        a: &Agent,
        sess: &SharedSession,
        msg: &str,
        events: &EventSink,
    ) {
        let msg = if msg.is_empty() {
            "Agent terminated by a hook."
        } else {
            msg
        };
        self.emit_error(sess, ERROR_CODE_HOOK_BLOCKED, msg, events)
            .await;
        self.notify_error(ctx, a, sess, msg).await;
    }

    fn sid(sess: &SharedSession) -> String {
        sess.read().unwrap().id.clone()
    }

    /// Go `addUserMessage`.
    async fn add_user_message(&self, sess: &SharedSession, qm: QueuedMessage, events: &EventSink) {
        let mut m = session::Message::user(qm.content.clone());
        m.message.multi_content = qm.multi_content.clone();
        let (pos, sid) = {
            let mut s = sess.write().unwrap();
            (s.add_message(m.clone()), s.id.clone())
        };
        self.store_message(sess, &m).await;
        let mut e = Event::user_message(&qm.content, &sid, qm.multi_content, pos as i64);
        if let Event::UserMessage { message_id, .. } = &mut e {
            *message_id = m.message.message_id.clone();
        }
        events.emit(e);
    }

    /// Go `drainSteeredQueue`: appends the queued messages and fires
    /// user_steering_messages_submit.
    async fn drain_steered_queue(
        &self,
        ctx: &Context,
        sess: &SharedSession,
        a: &Agent,
        events: &EventSink,
    ) -> SteerResult {
        let steered = self.inner.steer_queue.drain(ctx);
        if steered.is_empty() {
            return SteerResult::default();
        }
        let before = sess.read().unwrap().own_message_count();
        let n = steered.len();
        let mut contents = Vec::with_capacity(n);
        let mut attached = false;
        for (i, mut sm) in steered.into_iter().enumerate() {
            let (text, has_document) = hooks::prompt_text(&sm.content, &sm.multi_content);
            attached |= has_document;
            contents.push(text);
            if i < n - 1 {
                sm = append_newline_to_queued_message(sm);
            }
            self.add_user_message(sess, sm, events).await;
        }
        let (stop, stop_msg, context_msgs) = self
            .execute_user_steering_messages_submit_hooks(
                &hooks::prompt_hook_context(ctx, attached),
                sess,
                a,
                contents,
            )
            .await;
        SteerResult {
            drained: true,
            message_count_before: before,
            stop,
            stop_msg,
            context_msgs,
        }
    }

    /// Go `drainAndEmitSteered`: a routed invocation keeps input queued
    /// until its boundary.
    async fn drain_and_emit_steered(
        &self,
        ctx: &Context,
        sess: &SharedSession,
        a: &Agent,
        events: &EventSink,
    ) -> SteerResult {
        if sess.read().unwrap().is_routed() {
            return SteerResult::default();
        }
        self.drain_steered_queue(ctx, sess, a, events).await
    }

    /// Go `drainSteeredQueueAtBoundary`.
    async fn drain_steered_queue_at_boundary(
        &self,
        ctx: &Context,
        sess: &SharedSession,
        a: &Agent,
        ls: &LoopState,
        events: &EventSink,
    ) -> SteerResult {
        if ls.route.is_some() {
            return self.drain_steered_queue(ctx, sess, a, events).await;
        }
        self.drain_and_emit_steered(ctx, sess, a, events).await
    }

    /// Go `applySteering`: `true` when the hook blocked the run.
    async fn apply_steering(
        &self,
        ctx: &Context,
        sess: &SharedSession,
        a: &Agent,
        ls: &mut LoopState,
        sr: SteerResult,
        events: &EventSink,
    ) -> bool {
        if sr.stop {
            tracing::warn!(agent = a.name(), session_id = %Self::sid(sess), reason = %sr.stop_msg, "user_steering_messages_submit hook signalled run termination");
            self.emit_hook_driven_shutdown(ctx, a, sess, &sr.stop_msg, events)
                .await;
            return true;
        }
        ls.user_prompt_msgs = sr.context_msgs;
        false
    }

    /// Drain + apply: `Some((pre-drain own-message count, blocked))`.
    async fn drain_steered(
        &self,
        ctx: &Context,
        sess: &SharedSession,
        a: &Agent,
        ls: &mut LoopState,
        at_boundary: bool,
        events: &EventSink,
    ) -> Option<(usize, bool)> {
        let sr = if at_boundary {
            self.drain_steered_queue_at_boundary(ctx, sess, a, ls, events)
                .await
        } else {
            self.drain_and_emit_steered(ctx, sess, a, events).await
        };
        if !sr.drained {
            return None;
        }
        let before = sr.message_count_before;
        Some((
            before,
            self.apply_steering(ctx, sess, a, ls, sr, events).await,
        ))
    }

    /// Go `streamStartAgentName`: routed root sessions restart at the entry
    /// agent.
    fn stream_start_agent_name(&self, sess: &SharedSession) -> String {
        let (routed, unpinned) = {
            let s = sess.read().unwrap();
            (s.is_routed(), s.agent_name.is_empty())
        };
        if routed && unpinned {
            return self.current_name();
        }
        self.session_agent_name(sess)
    }

    /// Go `continueSteered`: after drained steering, the routed conversation
    /// restarts and compaction accounts for the added messages.
    async fn continue_steered(
        &self,
        ctx: &Context,
        t: &Turn<'_>,
        ls: &mut LoopState,
        blocked: bool,
        message_count_before: usize,
    ) -> (TurnControl, &'static str) {
        if blocked {
            return (TurnControl::Exit, TURN_END_REASON_HOOK_BLOCKED);
        }
        self.restart_routing(t.sess, &mut ls.route);
        let added = added_context_tokens(&t.sess.read().unwrap(), message_count_before);
        self.check_compaction(ctx, t.sess, &t.a, t.context_limit, added, t.events)
            .await;
        (TurnControl::Continue, TURN_END_REASON_STEERED)
    }

    /// Go `runStreamLoop`.
    pub(crate) async fn run_stream_loop(
        &self,
        ctx: &Context,
        sess: &SharedSession,
        idle_retry: Option<IdleStreamRetryAllowance>,
        events: &EventSink,
    ) {
        let stream_id = uuid::Uuid::new_v4().to_string();
        let mut ls = LoopState {
            iteration: 0,
            max_iterations: sess.read().unwrap().max_iterations,
            overflow_compactions: 0,
            prev_agent_name: String::new(),
            structured_output_reminders: 0,
            route: None,
            tool_model_override: String::new(),
            prompt_sources: Vec::new(),
            prev_turn_made_tool_calls: false,
            session_start_msgs: Vec::new(),
            session_start_legacy_msgs: Vec::new(),
            user_prompt_msgs: Vec::new(),
            loop_detector: LoopDetector::new(DEFAULT_LOOP_THRESHOLD, Vec::<String>::new()),
            exit_reason: String::new(),
            finish_reason: None,
            idle_retry,
        };
        // Go loop.go:216: seed the session ID at the run-loop boundary so
        // gateway-bound calls can correlate back to this session.
        let sid = Self::sid(sess);
        let ctx = &ruagent_platform::httpclient::context_with_session_id(ctx, sid.clone());
        self.inner
            .telemetry
            .record_session_start(ctx, &self.stream_start_agent_name(sess), &sid);
        let plan_subscriptions = self.subscribe_plan_changes(sess, events);
        self.run_stream_body(ctx, sess, &mut ls, events).await;
        // Released before the stream's last events so no subscription
        // outlives its sink.
        for unsub in plan_subscriptions {
            unsub();
        }
        self.finalize(ctx, sess, &stream_id, &ls, events).await;
    }

    /// Go `finalizeEventChannel`.
    async fn finalize(
        &self,
        ctx: &Context,
        sess: &SharedSession,
        stream_id: &str,
        ls: &LoopState,
        events: &EventSink,
    ) {
        let a = self.resolve_session_agent(sess);
        let mut reason = ls.exit_reason.clone();
        if ctx.is_cancelled() && reason.is_empty() {
            reason = TURN_END_REASON_CANCELED.into();
        }
        let (sid, sub, non_interactive) = {
            let s = sess.read().unwrap();
            (s.id.clone(), s.is_sub_session(), s.non_interactive)
        };
        let mut e = Event::stream_stopped(&sid, a.name(), &reason, ls.finish_reason.clone());
        if let Event::StreamStopped { stream_id: id, .. } = &mut e {
            *id = stream_id.into();
        }
        events.emit(e);
        let detached = ctx.without_cancel();
        self.execute_session_end_hooks(&detached, sess, &a).await;
        if !sub && !non_interactive {
            self.execute_on_user_input_hooks(ctx, &a, &sid, "stream stopped")
                .await;
        }
        self.inner.telemetry.record_session_end(ctx);
    }

    async fn run_stream_body(
        &self,
        ctx: &Context,
        sess: &SharedSession,
        ls: &mut LoopState,
        events: &EventSink,
    ) {
        let sid = Self::sid(sess);
        self.store_session_metadata(sess).await;
        // Go loop.go:463: every team agent's toolsets ask through this run's
        // handler scope.
        for name in self.team().agent_names() {
            if let Ok(configured) = self.team().agent(&name) {
                self.configure_toolset_handlers(&configured);
            }
        }
        let mut a = self.resolve_session_agent(sess);

        // Announce and store the prompt the run answers.
        let prompt = {
            let s = sess.read().unwrap();
            if s.send_user_message {
                s.messages.iter().enumerate().rev().find_map(|(i, it)| {
                    it.message
                        .as_ref()
                        .filter(|m| m.message.role == MessageRole::User)
                        .map(|m| (i, m.clone()))
                })
            } else {
                None
            }
        };
        if let Some((pos, m)) = &prompt {
            self.store_run_prompt(sess, m).await;
            let mut e = Event::user_message(
                &m.message.content,
                &sid,
                m.message.multi_content.clone(),
                *pos as i64,
            );
            if let Event::UserMessage { message_id, .. } = &mut e {
                *message_id = m.message.message_id.clone();
            }
            events.emit(e);
        }

        // Go runStreamLoop: routed conversations restart at the entry agent
        // and let before_agent_run pick the agent that runs.
        ls.route = self.start_routing(sess);
        let stop = match ls.route.as_mut() {
            None => self.routing_unsupported(&None, &a),
            Some(route) => {
                let (next, stop) = self
                    .activate_agent(ctx, sess, a.clone(), route, events)
                    .await;
                a = next;
                stop
            }
        };
        if let Some(stop) = stop {
            ls.exit_reason = self.stop_routing(ctx, sess, &a, &stop, events).await.into();
            return;
        }

        let start = self.execute_session_start_hooks(ctx, sess, &a).await;
        ls.session_start_legacy_msgs = start.legacy_messages();
        ls.session_start_msgs = start.messages;
        ls.prompt_sources = start.sources;

        // Go loop.go:451: surface the run budget from the first frame,
        // before any model call, so the configured ceilings are visible
        // immediately rather than only after the first priced turn.
        if let Some(b) = self.current_budget() {
            events.emit(Event::budget_usage(&sid, a.name(), &b.snapshot()));
        }

        self.emit_team_info(a.name(), events);
        Self::emit_agent_warnings(&a, events);
        let tools = match self.get_tools(ctx, sess, &a, events).await {
            Ok(t) => t,
            Err(e) => {
                self.emit_error(
                    sess,
                    ERROR_CODE_TOOL_FAILED,
                    &format!("failed to get tools: {e}"),
                    events,
                )
                .await;
                return;
            }
        };
        events.emit(Event::toolset_info(tools.len(), false, a.name()));

        if let Some((_, m)) = &prompt {
            let (prompt, attached) =
                hooks::prompt_text(&m.message.content, &m.message.multi_content);
            let hook_ctx = hooks::prompt_hook_context(ctx, attached);
            let (r, (stop, msg, context_msgs)) = self
                .execute_user_prompt_submit_hooks(&hook_ctx, sess, &a, &prompt)
                .await;
            if stop {
                tracing::warn!(agent = a.name(), session_id = %sid, reason = %msg, "user_prompt_submit hook signalled run termination");
                self.emit_hook_driven_shutdown(ctx, &a, sess, &msg, events)
                    .await;
                return;
            }
            ls.user_prompt_msgs = context_msgs;
            // Rust also keeps prompt-file sources a user_prompt_submit hook
            // reports under the guard.
            let guard = self.has_prompt_file_guard(&a);
            ls.prompt_sources.extend(observe_prompt_sources(&r, guard));
        }

        events.emit(Event::stream_started(&sid, a.name()));

        // Go runStreamLoop: a harness agent hands the whole turn to its
        // external driver.
        if a.has_harness() {
            // Go records prompt acceptance for AG-UI sessions only.
            let agui = sess.read().unwrap().origin == crate::session::ORIGIN_AGUI;
            let pending = prompt.as_ref().map(|(_, m)| m).filter(|_| agui);
            ls.exit_reason = self
                .run_harness_agent(ctx, sess, &a, pending, events)
                .await
                .into();
            return;
        }

        let threshold = match sess.read().unwrap().max_consecutive_tool_calls {
            n if n > 0 => n as usize,
            _ => DEFAULT_LOOP_THRESHOLD,
        };
        ls.loop_detector = LoopDetector::new(threshold, Vec::<String>::new());

        // Go runStreamLoop: on a response-cache hit the stored answer is
        // replayed and the model skipped.
        if self.try_replay_cached_response(ctx, sess, &a, events).await {
            let Some(route) = ls.route.as_mut() else {
                return;
            };
            // A replayed answer is a completion like any other.
            let content = sess.read().unwrap().get_last_assistant_message_content();
            match self
                .route_completion(ctx, sess, &a, &content, route, events)
                .await
            {
                (RouteOutcome::Continued, _) => {}
                (_, Some(stop)) => {
                    ls.exit_reason = self.stop_routing(ctx, sess, &a, &stop, events).await.into();
                    return;
                }
                _ => return,
            }
        }

        loop {
            if self.is_paused() {
                events.emit(Event::Paused {
                    ctx: super::event::AgentContext::new(a.name()),
                    session_id: sid.clone(),
                });
                if !self.wait_if_paused(ctx).await {
                    return;
                }
            }

            a = self.resolve_session_agent(sess);
            let stop = match ls.route.as_mut() {
                Some(route) => {
                    let (next, stop) = self
                        .activate_agent(ctx, sess, a.clone(), route, events)
                        .await;
                    a = next;
                    stop
                }
                None => self.routing_unsupported(&None, &a),
            };
            if let Some(stop) = stop {
                ls.exit_reason = self.stop_routing(ctx, sess, &a, &stop, events).await.into();
                return;
            }
            if a.name() != ls.prev_agent_name {
                ls.prev_turn_made_tool_calls = false;
                ls.structured_output_reminders = 0;
                ls.tool_model_override.clear();
                ls.prev_agent_name = a.name().into();
            }
            Self::emit_agent_warnings(&a, events);
            let tools = match self.get_tools(ctx, sess, &a, events).await {
                Ok(t) => t,
                Err(e) => {
                    self.emit_error(
                        sess,
                        ERROR_CODE_TOOL_FAILED,
                        &format!("failed to get tools: {e}"),
                        events,
                    )
                    .await;
                    return;
                }
            };
            events.emit(Event::toolset_info(tools.len(), false, a.name()));

            let (new_max, d) = self
                .enforce_max_iterations(ctx, sess, &a, ls.iteration, ls.max_iterations, events)
                .await;
            if d == IterationDecision::Stop {
                ls.exit_reason = if ctx.is_cancelled() {
                    TURN_END_REASON_CANCELED
                } else {
                    STREAM_STOP_REASON_MAX_ITERATIONS
                }
                .into();
                return;
            }
            ls.max_iterations = new_max;

            // Go loop.go:638: check the run budget. Placed next to the
            // iteration cap because both are "should this run keep going"
            // questions answered at the turn boundary, before a model call
            // is paid for.
            if self.enforce_budget(ctx, sess, &a, events).await == IterationDecision::Stop {
                ls.exit_reason = TURN_END_REASON_BUDGET_EXCEEDED.into();
                return;
            }

            if ctx.is_cancelled() {
                tracing::debug!(agent = a.name(), session_id = %sid, "Runtime stream context cancelled, stopping loop");
                return;
            }

            let Some(mut model) = a.model() else {
                self.emit_error(
                    sess,
                    ERROR_CODE_MODEL_ERROR,
                    &format!("agent {} has no valid model", a.name()),
                    events,
                )
                .await;
                return;
            };
            // Go loop.go:655: per-tool model routing uses the model the
            // previous batch's tools asked for, for this turn only.
            let tool_override = std::mem::take(&mut ls.tool_model_override);
            if !tool_override.is_empty() {
                match self.resolve_model_ref(ctx, &tool_override).await {
                    Ok(m) => {
                        tracing::info!(agent = a.name(), r#override = %m.id(), primary = %model.id(), "Using per-tool model override for this turn");
                        model = m;
                    }
                    Err(e) => {
                        tracing::warn!(model_override = %tool_override, error = %e, "Failed to resolve per-tool model override; using agent default");
                    }
                }
            }
            let model_id = model.id();
            let mut info = Event::agent_info(
                a.name(),
                &model_id.to_string(),
                a.description(),
                a.welcome_message(),
                0,
            );
            let m = self.model_definition(ctx, &model_id).await;
            // Go loop.go:694: the primary's window capped by a dedicated
            // compaction model's.
            let context_limit = self
                .effective_context_limit(ctx, &a, m.as_ref().map_or(0, |m| m.context_limit))
                .await;
            if let Event::AgentInfo {
                session_id,
                context_limit: cl,
                ..
            } = &mut info
            {
                *session_id = sid.clone();
                *cl = context_limit;
            }
            events.emit(info);

            self.before_turn(ctx, sess, &a, context_limit, events).await;
            if let Some((before, stop)) = self.drain_steered(ctx, sess, &a, ls, false, events).await
            {
                if stop {
                    return;
                }
                let added = added_context_tokens(&sess.read().unwrap(), before);
                self.check_compaction(ctx, sess, &a, context_limit, added, events)
                    .await;
            }

            // Go loop.go:713: proactive compaction may have exhausted the
            // budget since the first check.
            if self.enforce_budget(ctx, sess, &a, events).await == IterationDecision::Stop {
                ls.exit_reason = TURN_END_REASON_BUDGET_EXCEEDED.into();
                return;
            }
            ls.iteration += 1;

            let t = Turn {
                sess,
                a: a.clone(),
                model,
                model_id,
                m,
                context_limit,
                tools,
                events,
            };
            let (ctrl, reason) = self.run_turn(ctx, &t, ls).await;
            ls.exit_reason = reason.into();
            if ctrl == TurnControl::Exit {
                return;
            }
        }
    }

    /// Go `runTurn`: model step, tools step, after-answer step; turn_end
    /// fires on every exit path.
    async fn run_turn(
        &self,
        ctx: &Context,
        t: &Turn<'_>,
        ls: &mut LoopState,
    ) -> (TurnControl, &'static str) {
        ls.finish_reason = None;
        // Go runQueuedCompaction: an explicit /compact of a live session runs
        // at its next turn boundary.
        if let Some(entry) = self.live_session_entry(&Self::sid(t.sess)) {
            self.run_queued_compaction(ctx, &entry).await;
        }
        let (ctrl, mut reason) = self.run_turn_body(ctx, t, ls).await;
        if ctx.is_cancelled() && reason == TURN_END_REASON_NORMAL {
            reason = TURN_END_REASON_CANCELED;
        }
        self.execute_turn_end_hooks(&ctx.without_cancel(), t.sess, &t.a, reason)
            .await;
        (ctrl, reason)
    }

    async fn run_turn_body(
        &self,
        ctx: &Context,
        t: &Turn<'_>,
        ls: &mut LoopState,
    ) -> (TurnControl, &'static str) {
        let mut answer = match self.call_model(ctx, t, ls).await {
            Ok(a) => a,
            Err(r) => return r,
        };
        let before_tools = answer.messages;
        if let Some(r) = self.run_tools(ctx, t, ls, &mut answer, before_tools).await {
            return r;
        }
        if answer.stopped {
            return self.after_answer(ctx, t, ls, &answer, before_tools).await;
        }
        let added = added_context_tokens(&t.sess.read().unwrap(), before_tools);
        self.check_compaction(ctx, t.sess, &t.a, t.context_limit, added, t.events)
            .await;
        (TurnControl::Continue, TURN_END_REASON_CONTINUE)
    }

    /// Go `callModel`.
    async fn call_model(
        &self,
        ctx: &Context,
        t: &Turn<'_>,
        ls: &mut LoopState,
    ) -> Result<ModelAnswer, (TurnControl, &'static str)> {
        let (sess, a, events) = (t.sess, &t.a, t.events);
        let sid = Self::sid(sess);
        // Go loop.go:1018: turnStart bounds this turn's active time,
        // attributed to the agent below so the run budget can show how
        // long each agent spent working.
        let budget_turn_start = (self.inner.now)();
        let turn_start = self.execute_turn_start_hooks(ctx, sess, a).await;
        // Go callModel: legacy extras = session start (legacy), user prompt,
        // turn start (legacy) and the structured-output reminder.
        let reminders = reminder_messages(ls.structured_output_reminders);
        let mut extras = ls.session_start_legacy_msgs.clone();
        extras.extend(ls.user_prompt_msgs.iter().cloned());
        extras.extend(turn_start.legacy_messages());
        extras.extend(reminders.iter().cloned());
        let mut stable_sources = hooks::instruction_sources(
            &ls.session_start_msgs,
            &ls.user_prompt_msgs,
            &turn_start,
            &ls.prompt_sources,
        );
        stable_sources.push(hooks::instruction_source(
            "runtime/structured-output",
            "structured-output reminder",
            &reminders,
        ));
        // Go messagesWithDynamicContext: prompt files must pass the guard
        // before anything is assembled for the model.
        let mut sources = ls.prompt_sources.clone();
        sources.extend(turn_start.sources.iter().cloned());
        let mut messages = match self
            .messages_with_dynamic_context(ctx, sess, a, &sources, &stable_sources, &extras)
            .await
        {
            Ok(m) => m,
            Err(msg) => {
                if ctx.is_cancelled() {
                    return Err((TurnControl::Exit, TURN_END_REASON_CANCELED));
                }
                self.emit_hook_driven_shutdown(ctx, a, sess, &msg, events)
                    .await;
                return Err((TurnControl::Exit, TURN_END_REASON_HOOK_BLOCKED));
            }
        };

        // Go executeBeforeLLMCallHooks: a hook may rewrite the outgoing
        // messages (redact_secrets) before the runtime's own transforms.
        let (stop, msg, rewritten) = self
            .execute_before_llm_call_hooks(
                ctx,
                sess,
                a,
                &t.model_id.to_string(),
                ls.iteration,
                &messages,
            )
            .await;
        if stop {
            tracing::warn!(agent = a.name(), session_id = %sid, reason = %msg, "before_llm_call hook signalled run termination");
            self.emit_hook_driven_shutdown(ctx, a, sess, &msg, events)
                .await;
            return Err((TurnControl::Exit, TURN_END_REASON_HOOK_BLOCKED));
        }
        if let Some(rewritten) = rewritten {
            messages = rewritten;
        }

        // Go loop.go:1092: the idle-retry admission callback belongs to this
        // loop invocation so a denial can stop this exact session before
        // generic model-error handling runs.
        let mut admit_idle_retry = || async {
            if self.enforce_budget(ctx, sess, a, events).await == IterationDecision::Stop {
                Err(Error::BudgetExhausted)
            } else {
                Ok(())
            }
        };
        let res = self
            .inner
            .fallback
            .execute(
                ctx,
                a,
                t.model.clone(),
                &messages,
                &t.tools,
                sess,
                events,
                ls.idle_retry.as_mut(),
                Some(&mut admit_idle_retry),
            )
            .await;
        let (res, used) = match res {
            Ok(r) => r,
            Err(e) => {
                // Go loop.go:1107: a budget admission denial ends the turn
                // here; the stop message is already on the wire.
                if matches!(e, Error::BudgetExhausted) {
                    return Err((TurnControl::Exit, TURN_END_REASON_BUDGET_EXCEEDED));
                }
                let outcome = self
                    .handle_stream_error(ctx, sess, a, &e, &mut ls.overflow_compactions, events)
                    .await;
                return Err(match outcome {
                    StreamErrorOutcome::Retry => (TurnControl::Continue, TURN_END_REASON_ERROR),
                    StreamErrorOutcome::Fatal => (TurnControl::Exit, TURN_END_REASON_ERROR),
                });
            }
        };

        let mut model_id = t.model_id.clone();
        let mut m = t.m.clone();
        if used.id() != model_id {
            tracing::info!(agent = a.name(), primary = %model_id, used = %used.id(), "Used fallback model");
            model_id = used.id();
            m = self.model_definition(ctx, &model_id).await;
        }
        ls.overflow_compactions = 0;
        let cost = compute_message_cost(res.usage.as_ref(), m.as_ref());
        if let Some(u) = &res.usage {
            // Go loop.go:1156: the catalogue name, "unknown" when unpriced.
            let model_name = m
                .as_ref()
                .map_or_else(|| "unknown".to_string(), |d| d.name.clone());
            self.inner.telemetry.record_token_usage(
                ctx,
                &model_name,
                u.prompt_tokens(),
                u.output_tokens,
                cost.unwrap_or(0.0),
            );
        }

        // Go loop.go:1172: fold this turn into the run budget from the same
        // computed value, so what the ceiling counts can never disagree with
        // what the session bills or what after_llm_call reports. Sub-sessions
        // reach the root run's tracker here, which is how delegated spend
        // lands on the parent's budget. Deviation: `StreamResult` carries no
        // usage attempts yet (streaming.rs), so the terminal usage is charged
        // as-is.
        let turn_active = ((self.inner.now)() - budget_turn_start)
            .to_std()
            .unwrap_or(std::time::Duration::ZERO);
        let turn_usage = super::budget::budget_usage(res.usage.as_ref(), &[]);
        self.record_budget(sess, a, turn_usage.as_ref(), cost, turn_active, events);

        self.execute_after_llm_call_hooks(
            ctx,
            sess,
            a,
            &model_id.to_string(),
            &res.content,
            res.usage.as_ref(),
            cost,
        )
        .await;

        let empty_turn = res.content.trim().is_empty() && res.calls.is_empty();
        if res.finish_reason == Some(FinishReason::Refusal) {
            tracing::warn!(agent = a.name(), model = %model_id, "Model refused to respond");
            events.emit(Event::warning(
                &format!("Model {model_id} refused to respond (stop reason: refusal)."),
                a.name(),
            ));
        } else if empty_turn {
            let reason = res.finish_reason.clone().unwrap_or(FinishReason::Null);
            events.emit(Event::warning(
                &empty_turn_warning(
                    &res,
                    ls.prev_turn_made_tool_calls,
                    &model_id.to_string(),
                    reason,
                ),
                a.name(),
            ));
        }

        let msg_usage = self
            .record_assistant_message(sess, a, &res, &t.tools, &model_id.to_string(), cost, events)
            .await;
        let mut usage = {
            let s = sess.read().unwrap();
            Self::session_usage(
                &s,
                t.context_limit,
                a.compaction_trigger().effective_fraction(t.context_limit),
            )
        };
        usage.last_message = msg_usage;
        usage.unpriced = cost.is_none() && res.usage.is_some();
        let mut ue = Event::token_usage(&sid, a.name(), usage);
        if let Event::TokenUsage {
            assistant_message_empty,
            ..
        } = &mut ue
        {
            *assistant_message_empty = empty_turn;
        }
        self.store_usage(sess).await;
        events.emit(ue);

        Ok(ModelAnswer {
            messages: sess.read().unwrap().own_message_count(),
            calls: res.calls,
            content: res.content,
            finish_reason: res.finish_reason.clone(),
            stopped: res.stopped,
            model: model_id.clone(),
            validated: false,
        })
    }

    /// Go `recordAssistantMessage`.
    #[allow(clippy::too_many_arguments)]
    async fn record_assistant_message(
        &self,
        sess: &SharedSession,
        a: &Agent,
        res: &StreamResult,
        tools: &[Tool],
        model_id: &str,
        cost: Option<f64>,
        events: &EventSink,
    ) -> Option<MessageUsage> {
        let mut content = res.content.clone();
        if content.trim().is_empty() && res.calls.is_empty() {
            if res.usage.is_none() {
                tracing::debug!(
                    agent = a.name(),
                    "Skipping empty assistant message without usage"
                );
                return None;
            }
            content.clear();
        }
        let mut calls = res.calls.clone();
        for c in &mut calls {
            let safe = canonical_tool_name(&c.function.name);
            if safe != c.function.name {
                tracing::warn!(agent = a.name(), original = %c.function.name, sanitized = %safe, "Sanitizing malformed tool call name");
                c.function.name = safe;
            }
        }
        let by_name: HashMap<&str, &Tool> = tools.iter().map(|t| (t.name.as_str(), t)).collect();
        let defs = calls
            .iter()
            .filter_map(|c| by_name.get(c.function.name.as_str()).map(|t| (*t).clone()))
            .collect();
        let mut msg = ChatMessage {
            message_id: res.message_id.clone(),
            role: MessageRole::Assistant,
            content,
            reasoning_content: res.reasoning_content.clone(),
            thinking_signature: res.thinking_signature.clone(),
            tool_calls: calls,
            tool_definitions: defs,
            created_at: self.now_rfc3339(),
            usage: res.usage.clone(),
            model: model_id.into(),
            cost: cost.unwrap_or(0.0),
            finish_reason: res.finish_reason.clone(),
            ..Default::default()
        };
        // Sealed after name sanitization so the hash reflects what is persisted.
        ruagent_core::chat::attach_provider_state(&mut msg, res.provider_state.clone());
        if cost.is_none()
            && res
                .usage
                .as_ref()
                .is_some_and(|u| u.input_tokens > 0 || u.output_tokens > 0)
        {
            tracing::warn!(
                agent = a.name(),
                model = model_id,
                "Model is missing from the pricing catalogue; recording $0 cost despite token usage"
            );
        }
        self.add_message(
            sess,
            session::Message::agent(a.name(), msg),
            a.name(),
            events,
        )
        .await;
        res.usage.clone().map(|u| MessageUsage {
            usage: u,
            cost: cost.unwrap_or(0.0),
            model: model_id.into(),
            finish_reason: res.finish_reason.clone(),
        })
    }

    /// Go `processToolCalls` + `toolDispatcher`. `pub(crate)` so the
    /// evaluator-hook integration tests can drive the full pipeline.
    pub(crate) async fn process_tool_calls(
        &self,
        ctx: &Context,
        sess: &SharedSession,
        caller: &Arc<Agent>,
        calls: &[ToolCall],
        tools: &[Tool],
        events: &EventSink,
    ) -> (bool, String) {
        // Go tool_dispatch.go:48-50: the budget installs with the first
        // batch and the per-batch evaluator accounting rides on ctx so the
        // guard can admit spend or charge it.
        self.ensure_budget();
        let accounting =
            EvaluatorAccounting::new(self.clone(), sess.clone(), caller.clone(), events.clone());
        let ctx = EvaluatorAccountingKey::attach(ctx, accounting.clone());

        let mut handlers: HashMap<String, Arc<dyn RuntimeToolHandler>> = HashMap::new();
        handlers.insert(
            TOOL_NAME_TRANSFER_TASK.into(),
            Arc::new(TransferTaskHandler {
                rt: self.clone(),
                caller: caller.clone(),
                events: events.clone(),
            }),
        );
        handlers.insert(
            TOOL_NAME_HANDOFF.into(),
            Arc::new(HandoffHandler {
                rt: self.clone(),
                caller: caller.clone(),
                events: events.clone(),
            }),
        );
        // Go tool_dispatch.go:84-93: conversation state and recall ride on
        // the per-batch dispatcher.
        let store = self.inner.session_store.clone();
        let recall_rt = self.clone();
        handlers.insert(
            TOOL_NAME_RUN_SKILL.into(),
            Arc::new(RunSkillHandler {
                rt: self.clone(),
                caller: caller.clone(),
                events: events.clone(),
            }),
        );
        // Go `registerDefaultTools`: the session_context handlers.
        handlers.insert(
            ruagent_tools::builtin::sessioncontext::TOOL_NAME_LIST_SESSIONS.into(),
            Arc::new(super::sessioncontext_handlers::ListSessionsHandler {
                store: store.clone(),
            }),
        );
        handlers.insert(
            ruagent_tools::builtin::sessioncontext::TOOL_NAME_READ_SESSION.into(),
            Arc::new(super::sessioncontext_handlers::ReadSessionHandler {
                store: store.clone(),
            }),
        );
        // Go processToolCalls: model_picker's change/revert handlers.
        for (name, revert) in [
            (
                ruagent_tools::builtin::modelpicker::TOOL_NAME_CHANGE_MODEL,
                false,
            ),
            (
                ruagent_tools::builtin::modelpicker::TOOL_NAME_REVERT_MODEL,
                true,
            ),
        ] {
            handlers.insert(
                name.into(),
                Arc::new(super::model_picker::ModelPickerHandler {
                    rt: self.clone(),
                    caller: caller.clone(),
                    events: events.clone(),
                    revert,
                }),
            );
        }
        let d = Dispatcher {
            agent: caller.clone(),
            emitter: Arc::new(SinkEmitter {
                rt: self.clone(),
                events: events.clone(),
            }),
            hooks: self.inner.hooks.clone(),
            permissions: self.inner.permissions.clone(),
            approval: self.inner.approval.clone(),
            handlers,
            resume: self.inner.resume.clone(),
            // Go `PrepareConfirmation: r.armResume`.
            prepare_confirmation: Some(Arc::new(|rx| while rx.try_recv().is_ok() {})),
            todo_lists: ConversationTodoLists::bind_todo_lists(store.clone(), sess, caller),
            todo_order: Default::default(),
            append_thought: Some(Arc::new(ThoughtAppender::bind(store, sess, caller).await)),
            recall: Some(Arc::new(move |ctx: &Context, message: &str| {
                recall_rt.recall(
                    ctx,
                    QueuedMessage {
                        content: message.to_string(),
                        ..Default::default()
                    },
                )
            })),
        };
        let (stop_run, stop_msg) = d.process(&ctx, sess, calls, tools).await;

        // Go tool_dispatch.go:99-103: a batch that charged spend ends the
        // run when the budget tripped during it.
        if accounting.used() {
            if let Some(message) = self.budget_exceeded_for(caller.name()) {
                return (true, message);
            }
        }
        (stop_run, stop_msg)
    }

    /// Go `runTools`. `Some` ends the turn.
    async fn run_tools(
        &self,
        ctx: &Context,
        t: &Turn<'_>,
        ls: &mut LoopState,
        answer: &mut ModelAnswer,
        before: usize,
    ) -> Option<(TurnControl, &'static str)> {
        let (sess, a, events) = (t.sess, &t.a, t.events);
        // Go runTools: structured-output calls are intercepted before
        // dispatch; an exclusive valid call finalizes the turn with the
        // validated JSON as the answer.
        let so = self
            .handle_structured_output_calls(
                ctx,
                sess,
                a,
                &answer.calls,
                &t.tools,
                &answer.model.to_string(),
                events,
            )
            .await;
        if let Some(output) = so.finalized {
            answer.content = output;
            answer.stopped = true;
            answer.validated = true;
        }
        let (stop_run, stop_msg) = if so.dispatch.is_empty() {
            (false, String::new())
        } else {
            self.process_tool_calls(ctx, sess, a, &so.dispatch, &t.tools, events)
                .await
        };

        // Go loop.go:1270: the budget is only enforced when a tool batch
        // signalled stop; otherwise a breach waits for the turn boundary.
        if stop_run && self.enforce_budget(ctx, sess, a, events).await == IterationDecision::Stop {
            return Some((TurnControl::Exit, TURN_END_REASON_BUDGET_EXCEEDED));
        }

        let exempt = exempt_calls(&answer.calls, &t.tools);
        if ls.record_tool_calls(&answer.calls, &exempt) {
            let tool = answer
                .calls
                .first()
                .map_or("unknown", |c| c.function.name.as_str());
            let n = ls.loop_detector.consecutive();
            tracing::warn!(
                agent = a.name(),
                tool,
                consecutive = n,
                "Repetitive tool call loop detected"
            );
            let msg = format!(
                "Agent terminated: detected {n} consecutive identical calls to {tool}. This indicates a degenerate loop where the model is not making progress."
            );
            self.emit_error(sess, ERROR_CODE_LOOP_DETECTED, &msg, events)
                .await;
            self.notify_error(ctx, a, sess, &msg).await;
            ls.reset_tool_call_count();
            return Some((TurnControl::Exit, TURN_END_REASON_LOOP_DETECTED));
        }
        if stop_run {
            tracing::warn!(agent = a.name(), reason = %stop_msg, "post_tool_use hook signalled run termination");
            self.emit_hook_driven_shutdown(ctx, a, sess, &stop_msg, events)
                .await;
            return Some((TurnControl::Exit, TURN_END_REASON_HOOK_BLOCKED));
        }
        if awaits_client(sess, &answer.calls, &t.tools, before) {
            return Some((TurnControl::Exit, TURN_END_REASON_CLIENT_TOOL_CALLS));
        }
        ls.prev_turn_made_tool_calls = !answer.calls.is_empty();
        ls.tool_model_override = resolve_model_override(&answer.calls, &t.tools);
        if let Some((before_steer, stop)) =
            self.drain_steered(ctx, sess, a, ls, false, events).await
        {
            if stop {
                return Some((TurnControl::Exit, TURN_END_REASON_HOOK_BLOCKED));
            }
            let added = added_context_tokens(&sess.read().unwrap(), before.min(before_steer));
            self.check_compaction(ctx, sess, a, t.context_limit, added, events)
                .await;
            return Some((TurnControl::Continue, TURN_END_REASON_STEERED));
        }
        None
    }

    /// Go `afterAnswer`.
    async fn after_answer(
        &self,
        ctx: &Context,
        t: &Turn<'_>,
        ls: &mut LoopState,
        answer: &ModelAnswer,
        before: usize,
    ) -> (TurnControl, &'static str) {
        let (sess, a, events) = (t.sess, &t.a, t.events);
        // Go afterAnswer: tool-mode structured output never accepts a
        // plain-text stop; remind (bounded) or fail with a coded error.
        if structured_output_enabled(sess, a) {
            if !answer.validated {
                let go_on = self
                    .structured_output_stop(
                        ctx,
                        sess,
                        a,
                        &answer.model.model,
                        &mut ls.structured_output_reminders,
                        events,
                    )
                    .await;
                return if go_on {
                    (TurnControl::Continue, TURN_END_REASON_CONTINUE)
                } else {
                    (TurnControl::Exit, TURN_END_REASON_ERROR)
                };
            }
            ls.structured_output_reminders = 0;
        }
        // Streams carry no media deltas yet, so every answer is text-only.
        if a.structured_output().is_none()
            && !answer.content.is_empty()
            && super::image_generation_intent::has_explicit_image_generation_intent(
                &sess.read().unwrap().get_last_user_message_content(),
            )
        {
            events.emit(Event::warning(
                super::image_generation_intent::MISSING_GENERATED_IMAGE_WARNING,
                a.name(),
            ));
        }
        tracing::debug!(agent = a.name(), "Conversation stopped");
        self.execute_stop_hooks(ctx, sess, a, &answer.content).await;

        // Go afterAnswer: routed conversations decide continuation here;
        // otherwise an agent's force_handoff routes on natural stop.
        if let Some(route) = ls.route.as_mut() {
            match self
                .route_completion(ctx, sess, a, &answer.content, route, events)
                .await
            {
                (RouteOutcome::Continued, _) => {
                    return (TurnControl::Continue, TURN_END_REASON_CONTINUE);
                }
                (RouteOutcome::Stopped(_), Some(stop)) => {
                    return (
                        TurnControl::Exit,
                        self.stop_routing(ctx, sess, a, &stop, events).await,
                    );
                }
                _ => {}
            }
        } else if let Some(next) = a.force_handoff() {
            let routable = {
                let s = sess.read().unwrap();
                s.agent_name.is_empty() || s.allows_agent_handoffs()
            };
            if routable {
                self.apply_route(
                    ctx,
                    sess,
                    a,
                    &next,
                    None,
                    AGENT_SWITCH_KIND_FORCE_HANDOFF,
                    None,
                    events,
                )
                .await;
                return (TurnControl::Continue, TURN_END_REASON_FORCE_HANDOFF);
            }
        }

        // Re-check the steer queue: closes the race with the mid-loop drain.
        if let Some((_, blocked)) = self.drain_steered(ctx, sess, a, ls, true, events).await {
            return self.continue_steered(ctx, t, ls, blocked, before).await;
        }

        if let Some(fu) = self.inner.follow_up_queue.dequeue(ctx) {
            let (text, attached) = hooks::prompt_text(&fu.content, &fu.multi_content);
            self.add_user_message(sess, fu, events).await;
            let (stop, msg, context_msgs) = self
                .execute_user_followup_submit_hooks(
                    &hooks::prompt_hook_context(ctx, attached),
                    sess,
                    a,
                    &text,
                )
                .await;
            if stop {
                self.emit_hook_driven_shutdown(ctx, a, sess, &msg, events)
                    .await;
                return (TurnControl::Exit, TURN_END_REASON_HOOK_BLOCKED);
            }
            ls.user_prompt_msgs = context_msgs;
            self.restart_routing(sess, &mut ls.route);
            let added = added_context_tokens(&sess.read().unwrap(), before);
            self.check_compaction(ctx, sess, a, t.context_limit, added, events)
                .await;
            return (TurnControl::Continue, TURN_END_REASON_CONTINUE);
        }

        ls.finish_reason = answer.finish_reason.clone();
        (TurnControl::Exit, TURN_END_REASON_NORMAL)
    }
}

#[cfg(test)]
mod tests;
