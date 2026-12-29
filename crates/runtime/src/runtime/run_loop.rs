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
use std::sync::atomic::Ordering;
use std::sync::Arc;

use async_trait::async_trait;
use ruagent_core::chat::{FinishReason, Message as ChatMessage, MessageRole};
use ruagent_core::provider::{ModelId, Provider};
use ruagent_core::tools::{Tool, ToolCall};
use ruagent_core::{Context, Error};
use tokio::sync::mpsc;

use super::agent_delegation::{
    HandoffHandler, TransferTaskHandler, TOOL_NAME_HANDOFF, TOOL_NAME_TRANSFER_TASK,
};
use super::conversation_state::{ConversationTodoLists, ThoughtAppender};
use super::prompt_file_guard::observe_prompt_sources;
use super::routing::{
    AGENT_SWITCH_KIND_FORCE_HANDOFF, RouteOutcome, RouteState, TURN_END_REASON_FORCE_HANDOFF,
};
use super::skill_runner::RunSkillHandler;
use ruagent_tools::builtin::skills::TOOL_NAME_RUN_SKILL;
use super::structured_output::{
    append_structured_output_tool, reminder_messages, structured_output_enabled,
};
use super::evaluator_usage::{EvaluatorAccounting, EvaluatorAccountingKey};
use super::event::{Event, EventSink, MessageUsage};
use super::fallback::IdleStreamRetryAllowance;
use super::hooks;
use super::local::{compute_message_cost, Inner, LocalRuntime, ModelDefinition};
use super::loop_steps::*;
use super::message_queue::QueuedMessage;
use super::session_compaction::added_context_tokens;
use super::streaming::{canonical_tool_name, StreamResult};
use super::toolexec::{
    Dispatcher, Emitter, LoopDetector, RuntimeToolHandler, resolve_model_override,
};
use crate::agent::Agent;
use crate::session::{self, SharedSession};

/// Go `defaultLoopThreshold` in runStreamLoop.
const DEFAULT_LOOP_THRESHOLD: usize = 5;

/// Go `turnControl`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TurnControl {
    Continue,
    Exit,
}

/// Go `loopState` / `runState` (the ported subset).
pub(crate) struct LoopState {
    iteration: i32,
    max_iterations: i32,
    overflow_compactions: i32,
    prev_agent_name: String,
    prev_turn_made_tool_calls: bool,
    session_start_msgs: Vec<ChatMessage>,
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

fn context_messages(r: &Option<hooks::HookResult>) -> Vec<ChatMessage> {
    match r {
        Some(r) if !r.additional_context.is_empty() => {
            vec![ChatMessage::system(&r.additional_context)]
        }
        _ => Vec::new(),
    }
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

impl LocalRuntime {
    /// Go `runStream`; `idle_retry` enables the one-shot idle retry used by
    /// direct transfer_task children.
    pub(crate) fn run_stream_with(
        &self,
        ctx: &Context,
        sess: SharedSession,
        idle_retry: Option<bool>,
    ) -> mpsc::UnboundedReceiver<Event> {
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
            rt.run_stream_loop(&ctx, &sess, idle, &sink).await;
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

    /// Go `drainSteeredQueue`: returns the pre-drain own-message count.
    async fn drain_steered(
        &self,
        ctx: &Context,
        sess: &SharedSession,
        a: &Agent,
        ls: &mut LoopState,
        events: &EventSink,
    ) -> Option<(usize, bool)> {
        let steered = self.inner.steer_queue.drain(ctx);
        if steered.is_empty() {
            return None;
        }
        let before = sess.read().unwrap().own_message_count();
        let n = steered.len();
        let mut texts = Vec::new();
        for (i, mut sm) in steered.into_iter().enumerate() {
            texts.push(sm.content.clone());
            if i < n - 1 {
                // Some chat templates glue adjacent user messages together.
                match sm.multi_content.last_mut() {
                    None => sm.content.push('\n'),
                    Some(p)
                        if p.kind.is_none()
                            || p.kind == Some(ruagent_core::chat::MessagePartType::Text) =>
                    {
                        p.text.push('\n')
                    }
                    Some(_) => {}
                }
            }
            self.add_user_message(sess, sm, events).await;
        }
        let r = self
            .dispatch_hook(
                ctx,
                a,
                "user_steering_messages_submit",
                hooks::Input {
                    session_id: Self::sid(sess),
                    prompt: texts.join("\n"),
                    ..Default::default()
                },
            )
            .await;
        if let Some(r) = &r {
            if !r.allowed {
                self.emit_hook_driven_shutdown(ctx, a, sess, &r.message, events)
                    .await;
                return Some((before, true));
            }
        }
        ls.user_prompt_msgs = context_messages(&r);
        Some((before, false))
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
            user_prompt_msgs: Vec::new(),
            loop_detector: LoopDetector::new(DEFAULT_LOOP_THRESHOLD, Vec::<String>::new()),
            exit_reason: String::new(),
            finish_reason: None,
            idle_retry,
        };
        self.run_stream_body(ctx, sess, &mut ls, events).await;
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
        self.dispatch_hook(
            &detached,
            &a,
            hooks::EVENT_SESSION_END,
            hooks::Input {
                session_id: sid.clone(),
                reason: reason.clone(),
                ..Default::default()
            },
        )
        .await;
        if !sub && !non_interactive {
            self.dispatch_hook(
                ctx,
                &a,
                hooks::EVENT_ON_USER_INPUT,
                hooks::Input {
                    session_id: sid,
                    reason: "stream stopped".into(),
                    ..Default::default()
                },
            )
            .await;
        }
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
            self.store_message(sess, m).await;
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
                let (next, stop) = self.activate_agent(ctx, sess, a.clone(), route, events).await;
                a = next;
                stop
            }
        };
        if let Some(stop) = stop {
            ls.exit_reason = self.stop_routing(ctx, sess, &a, &stop, events).await.into();
            return;
        }

        let start = self
            .dispatch_hook(
                ctx,
                &a,
                hooks::EVENT_SESSION_START,
                hooks::Input {
                    session_id: sid.clone(),
                    source: "startup".into(),
                    ..Default::default()
                },
            )
            .await;
        ls.session_start_msgs = context_messages(&start);
        ls.prompt_sources = observe_prompt_sources(&start, self.has_prompt_file_guard(&a));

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
            let r = self
                .dispatch_hook(
                    ctx,
                    &a,
                    hooks::EVENT_USER_PROMPT_SUBMIT,
                    hooks::Input {
                        session_id: sid.clone(),
                        prompt: m.message.content.clone(),
                        ..Default::default()
                    },
                )
                .await;
            if let Some(r) = &r {
                if !r.allowed {
                    tracing::warn!(agent = a.name(), session_id = %sid, reason = %r.message, "user_prompt_submit hook signalled run termination");
                    self.emit_hook_driven_shutdown(ctx, &a, sess, &r.message, events)
                        .await;
                    return;
                }
            }
            ls.user_prompt_msgs = context_messages(&r);
            let guard = self.has_prompt_file_guard(&a);
            ls.prompt_sources.extend(observe_prompt_sources(&r, guard));
        }

        events.emit(Event::stream_started(&sid, a.name()));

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
            match self.route_completion(ctx, sess, &a, &content, route, events).await {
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
                    let (next, stop) = self.activate_agent(ctx, sess, a.clone(), route, events).await;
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
            let context_limit = m.as_ref().map_or(0, |m| m.context_limit);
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

            self.check_compaction(ctx, sess, &a, context_limit, 0, events)
                .await;
            if let Some((before, stop)) = self.drain_steered(ctx, sess, &a, ls, events).await {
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
        let (ctrl, mut reason) = self.run_turn_body(ctx, t, ls).await;
        if ctx.is_cancelled() && reason == TURN_END_REASON_NORMAL {
            reason = TURN_END_REASON_CANCELED;
        }
        self.dispatch_hook(
            &ctx.without_cancel(),
            &t.a,
            hooks::EVENT_TURN_END,
            hooks::Input {
                session_id: Self::sid(t.sess),
                reason: reason.into(),
                ..Default::default()
            },
        )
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
        let turn_start = self
            .dispatch_hook(
                ctx,
                a,
                hooks::EVENT_TURN_START,
                hooks::Input {
                    session_id: sid.clone(),
                    ..Default::default()
                },
            )
            .await;
        let mut extras = ls.session_start_msgs.clone();
        extras.extend(ls.user_prompt_msgs.iter().cloned());
        extras.extend(context_messages(&turn_start));
        extras.extend(reminder_messages(ls.structured_output_reminders));
        // Go messagesWithDynamicContext: prompt files must pass the guard
        // before anything is assembled for the model.
        let mut sources = ls.prompt_sources.clone();
        sources.extend(observe_prompt_sources(&turn_start, self.has_prompt_file_guard(a)));
        if let Err(msg) = self.check_prompt_files(ctx, sess, a, &sources).await {
            if ctx.is_cancelled() {
                return Err((TurnControl::Exit, TURN_END_REASON_CANCELED));
            }
            self.emit_hook_driven_shutdown(ctx, a, sess, &msg, events).await;
            return Err((TurnControl::Exit, TURN_END_REASON_HOOK_BLOCKED));
        }
        let mut messages = sess.read().unwrap().get_messages_with_extras(a, &extras);

        // Go executeBeforeLLMCallHooks: the conversation snapshot is only
        // copied when a hook is wired; a hook may rewrite the outgoing
        // messages (redact_secrets) before the runtime's own transforms.
        let carries_messages = self
            .inner
            .hooks
            .as_ref()
            .is_some_and(|h| h.has(a, hooks::EVENT_BEFORE_LLM_CALL));
        let before = self
            .dispatch_hook(
                ctx,
                a,
                hooks::EVENT_BEFORE_LLM_CALL,
                hooks::Input {
                    session_id: sid.clone(),
                    agent_name: a.name().to_string(),
                    model_id: t.model_id.to_string(),
                    iteration: ls.iteration,
                    messages: if carries_messages {
                        messages.clone()
                    } else {
                        Vec::new()
                    },
                    ..Default::default()
                },
            )
            .await;
        if let Some(r) = before {
            if !r.allowed {
                tracing::warn!(agent = a.name(), session_id = %sid, reason = %r.message, "before_llm_call hook signalled run termination");
                self.emit_hook_driven_shutdown(ctx, a, sess, &r.message, events)
                    .await;
                return Err((TurnControl::Exit, TURN_END_REASON_HOOK_BLOCKED));
            }
            if let Some(rewritten) = r.updated_messages {
                messages = rewritten;
            }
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

        self.dispatch_hook(
            ctx,
            a,
            hooks::EVENT_AFTER_LLM_CALL,
            hooks::Input {
                session_id: sid.clone(),
                model_id: model_id.to_string(),
                stop_response: res.content.clone(),
                ..Default::default()
            },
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
            todo_lists: ConversationTodoLists::bind(store.clone(), sess, caller),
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

        // Calls whose tool permits repetition never count as a loop.
        let exempt: Vec<String> = answer
            .calls
            .iter()
            .filter(|c| {
                t.tools
                    .iter()
                    .any(|x| x.name == c.function.name && x.allow_repeated_calls)
            })
            .map(|c| c.id.clone())
            .collect();
        if ls.loop_detector.record(&answer.calls, &exempt) {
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
            ls.loop_detector.reset();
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
        if let Some((before_steer, stop)) = self.drain_steered(ctx, sess, a, ls, events).await {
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
                self.apply_route(ctx, sess, a, &next, None, AGENT_SWITCH_KIND_FORCE_HANDOFF, None, events)
                    .await;
                return (TurnControl::Continue, TURN_END_REASON_FORCE_HANDOFF);
            }
        }

        // Re-check the steer queue: closes the race with the mid-loop drain.
        if let Some((_, stop)) = self.drain_steered(ctx, sess, a, ls, events).await {
            if stop {
                return (TurnControl::Exit, TURN_END_REASON_HOOK_BLOCKED);
            }
            self.restart_routing(sess, &mut ls.route);
            let added = added_context_tokens(&sess.read().unwrap(), before);
            self.check_compaction(ctx, sess, a, t.context_limit, added, events)
                .await;
            return (TurnControl::Continue, TURN_END_REASON_STEERED);
        }

        if let Some(fu) = self.inner.follow_up_queue.dequeue(ctx) {
            let text = fu.content.clone();
            self.add_user_message(sess, fu, events).await;
            let r = self
                .dispatch_hook(
                    ctx,
                    a,
                    hooks::EVENT_USER_FOLLOWUP_SUBMIT,
                    hooks::Input {
                        session_id: Self::sid(sess),
                        prompt: text,
                        ..Default::default()
                    },
                )
                .await;
            if let Some(r) = r.as_ref().filter(|r| !r.allowed) {
                self.emit_hook_driven_shutdown(ctx, a, sess, &r.message, events)
                    .await;
                return (TurnControl::Exit, TURN_END_REASON_HOOK_BLOCKED);
            }
            ls.user_prompt_msgs = context_messages(&r);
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
