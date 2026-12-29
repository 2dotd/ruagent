//! Port of docker-agent `pkg/runtime/routing.go`: hook-routed
//! conversations. `before_agent_run` picks the agent that runs a turn,
//! `after_agent_complete` (or an agent's `force_handoff`) the next one;
//! agents switch per session.
//!
//! Deviations: the route is not saved across client-tool round trips
//! (`saveRoute`/`startRouting`'s saved activation, ACP only) and routing
//! decisions are kept on the session without store persistence.

use ruagent_core::Context;
use ruagent_hooks::{ConversationMessage, Transition};

use super::evaluator_usage::{EvaluatorAccounting, EvaluatorAccountingKey};
use super::event::{AgentContext, Event, EventSink};
use super::hooks::{self, HookResult};
use super::local::LocalRuntime;
use super::loop_steps::*;
use crate::agent::Agent;
use crate::session::routing_decision::RoutingDecision;
use crate::session::{self, SharedSession};
use std::sync::Arc;

/// Go `maxRouteTransitions`.
const MAX_ROUTE_TRANSITIONS: i32 = 100;
/// Go `maxRoutingConversation`.
const MAX_ROUTING_CONVERSATION: usize = 10;
/// Go `ErrorCodeRoutingFailed` (event.go:337).
pub const ERROR_CODE_ROUTING_FAILED: &str = "routing_failed";
/// Go `agentSwitchKindForceHandoff`.
pub const AGENT_SWITCH_KIND_FORCE_HANDOFF: &str = "force_handoff";
/// Go `turnEndReasonForceHandoff`.
pub const TURN_END_REASON_FORCE_HANDOFF: &str = "force_handoff";
const ROUTING_ACTION_NONE: &str = "none";
const ROUTING_ACTION_BLOCKED: &str = "blocked";
const TRANSITION_ACTION_ROUTE: &str = "route";

/// Go `routeState`: one routed invocation.
#[derive(Debug, Clone, Default)]
pub(crate) struct RouteState {
    invocation_id: String,
    input: String,
    conversation: Vec<ConversationMessage>,
    previous_output: String,
    step: i32,
    transitions: i32,
    activated: String,
}

impl RouteState {
    /// Go `newRouteState`.
    fn new(sess: &SharedSession) -> Self {
        let (mut input, mut exchanges, answered) = sess.read().unwrap().newest_request();
        if answered {
            input = String::new();
            exchanges = sess.read().unwrap().visible_exchanges();
        }
        let skip = exchanges.len().saturating_sub(MAX_ROUTING_CONVERSATION);
        Self {
            invocation_id: uuid::Uuid::new_v4().to_string(),
            input,
            conversation: exchanges[skip..]
                .iter()
                .map(|m| ConversationMessage {
                    role: serde_json::to_value(m.role)
                        .ok()
                        .and_then(|v| v.as_str().map(str::to_string))
                        .unwrap_or_default(),
                    content: m.content.clone(),
                })
                .collect(),
            ..Default::default()
        }
    }

    fn step_id(&self) -> String {
        format!("step-{}", self.step)
    }

    /// Go `countTransition`.
    fn count_transition(&mut self) -> Option<RouteStop> {
        self.transitions += 1;
        (self.transitions > MAX_ROUTE_TRANSITIONS).then(|| RouteStop {
            message: format!(
                "routing exceeded the limit of {MAX_ROUTE_TRANSITIONS} transitions in one invocation"
            ),
            hook_blocked: false,
        })
    }
}

/// Go `routeStop`.
#[derive(Debug, Clone)]
pub(crate) struct RouteStop {
    pub message: String,
    pub hook_blocked: bool,
}

/// Go `routeOutcome`.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum RouteOutcome {
    Finished,
    Continued,
    Stopped(String),
}

impl LocalRuntime {
    /// Go `hasControlHooks`.
    pub(crate) fn has_control_hooks(&self, a: &Agent) -> bool {
        self.inner.hooks.as_ref().is_some_and(|h| {
            h.has(a, hooks::EVENT_BEFORE_AGENT_RUN) || h.has(a, hooks::EVENT_AFTER_AGENT_COMPLETE)
        })
    }

    /// Go `beginRouting` (Go `startRouting` without the saved activation):
    /// a root conversation whose entry agent declares control hooks, or one
    /// already routed, starts a new invocation at the entry agent.
    pub(crate) fn start_routing(&self, sess: &SharedSession) -> Option<RouteState> {
        {
            let s = sess.read().unwrap();
            if !s.agent_name.is_empty() {
                return None;
            }
            if !s.routed && !self.has_control_hooks(&self.current_agent()) {
                return None;
            }
        }
        {
            let mut s = sess.write().unwrap();
            s.routed = true;
            s.route_agent.clear();
        }
        Some(RouteState::new(sess))
    }

    /// Go `restartRouting`: new input starts a new invocation.
    pub(crate) fn restart_routing(&self, sess: &SharedSession, route: &mut Option<RouteState>) {
        if route.is_some() {
            sess.write().unwrap().route_agent.clear();
            *route = Some(RouteState::new(sess));
        }
    }

    /// Go `routingUnsupported`.
    pub(crate) fn routing_unsupported(
        &self,
        route: &Option<RouteState>,
        a: &Agent,
    ) -> Option<RouteStop> {
        if route.is_some() || !self.has_control_hooks(a) {
            return None;
        }
        Some(RouteStop {
            message: format!(
                "agent {:?} declares before_agent_run/after_agent_complete routing hooks, which are supported only in a root conversation whose entry agent declares routing hooks (pinned sub-sessions and handoffs from non-routed agents are unsupported)",
                a.name()
            ),
            hook_blocked: false,
        })
    }

    /// Go `activateAgent`: `before_agent_run` may route the turn onward until
    /// an agent keeps it.
    pub(crate) async fn activate_agent(
        &self,
        ctx: &Context,
        sess: &SharedSession,
        mut a: Arc<Agent>,
        route: &mut RouteState,
        events: &EventSink,
    ) -> (Arc<Agent>, Option<RouteStop>) {
        while route.activated != a.name() {
            route.step += 1;
            route.activated = a.name().to_string();
            let result = self
                .dispatch_control_hook(
                    ctx,
                    sess,
                    &a,
                    hooks::EVENT_BEFORE_AGENT_RUN,
                    route,
                    "",
                    events,
                )
                .await;
            let (next, stop) = self.resolve_transition(&a, result.as_ref(), route);
            if next.is_none() {
                self.record_unrouted_decision(
                    sess,
                    &a,
                    route,
                    hooks::EVENT_BEFORE_AGENT_RUN,
                    result.as_ref(),
                    stop.as_ref(),
                    events,
                )
                .await;
            }
            if stop.is_some() {
                return (a, stop);
            }
            let Some(next) = next else { break };
            self.apply_route(
                ctx,
                sess,
                &a,
                &next,
                Some(route),
                hooks::EVENT_BEFORE_AGENT_RUN,
                result.as_ref(),
                events,
            )
            .await;
            a = next;
        }
        (a, None)
    }

    /// Go `routeCompletion`: after a completed answer, `after_agent_complete`
    /// or the agent's `force_handoff` may route onward.
    pub(crate) async fn route_completion(
        &self,
        ctx: &Context,
        sess: &SharedSession,
        a: &Arc<Agent>,
        content: &str,
        route: &mut RouteState,
        events: &EventSink,
    ) -> (RouteOutcome, Option<RouteStop>) {
        if content.trim().is_empty() {
            return (RouteOutcome::Finished, None);
        }
        let mut phase = hooks::EVENT_AFTER_AGENT_COMPLETE;
        let mut result = None;
        let next = if self
            .inner
            .hooks
            .as_ref()
            .is_some_and(|h| h.has(a, hooks::EVENT_AFTER_AGENT_COMPLETE))
        {
            result = self
                .dispatch_control_hook(
                    ctx,
                    sess,
                    a,
                    hooks::EVENT_AFTER_AGENT_COMPLETE,
                    route,
                    content,
                    events,
                )
                .await;
            let (next, stop) = self.resolve_transition(a, result.as_ref(), route);
            if next.is_none() {
                self.record_unrouted_decision(
                    sess,
                    a,
                    route,
                    phase,
                    result.as_ref(),
                    stop.as_ref(),
                    events,
                )
                .await;
            }
            if let Some(stop) = stop {
                return (RouteOutcome::Stopped(String::new()), Some(stop));
            }
            next
        } else if let Some(forced) = a.force_handoff() {
            phase = AGENT_SWITCH_KIND_FORCE_HANDOFF;
            if let Some(stop) = route.count_transition() {
                return (RouteOutcome::Stopped(String::new()), Some(stop));
            }
            Some(forced)
        } else {
            None
        };
        let Some(next) = next else {
            return (RouteOutcome::Finished, None);
        };
        route.previous_output = content.to_string();
        self.apply_route(
            ctx,
            sess,
            a,
            &next,
            Some(route),
            phase,
            result.as_ref(),
            events,
        )
        .await;
        (RouteOutcome::Continued, None)
    }

    /// Go `dispatchControlHook`: evaluator spend inside routing hooks is
    /// accounted like a tool batch's.
    #[allow(clippy::too_many_arguments)]
    async fn dispatch_control_hook(
        &self,
        ctx: &Context,
        sess: &SharedSession,
        a: &Arc<Agent>,
        event: &str,
        route: &RouteState,
        output: &str,
        events: &EventSink,
    ) -> Option<HookResult> {
        self.ensure_budget();
        let accounting =
            EvaluatorAccounting::new(self.clone(), sess.clone(), a.clone(), events.clone());
        let ctx = EvaluatorAccountingKey::attach(ctx, accounting);
        let sid = sess.read().unwrap().id.clone();
        self.dispatch_hook(
            &ctx,
            a,
            event,
            hooks::Input {
                session_id: sid,
                agent_name: a.name().to_string(),
                invocation_id: route.invocation_id.clone(),
                step_id: route.step_id(),
                task_input: route.input.clone(),
                previous_output: route.previous_output.clone(),
                output: output.to_string(),
                conversation: route.conversation.clone(),
                ..Default::default()
            },
        )
        .await
    }

    /// Go `resolveTransition`: a blocking verdict stops the route; a
    /// transition must target an allowed agent of the team.
    fn resolve_transition(
        &self,
        a: &Agent,
        result: Option<&HookResult>,
        route: &mut RouteState,
    ) -> (Option<Arc<Agent>>, Option<RouteStop>) {
        let Some(result) = result else {
            return (None, None);
        };
        if !result.allowed {
            return (
                None,
                Some(RouteStop {
                    message: result.message.clone(),
                    hook_blocked: true,
                }),
            );
        }
        let Some(Transition { agent: target, .. }) = &result.transition else {
            return (None, None);
        };
        let stop = |message: String| {
            (
                None,
                Some(RouteStop {
                    message,
                    hook_blocked: false,
                }),
            )
        };
        if !a.routing().allows(target) {
            return stop(format!(
                "agent {:?} is not allowed to route to {target:?}",
                a.name()
            ));
        }
        let next = match self.team().agent(target) {
            Ok(n) => n,
            Err(e) => return stop(format!("routing target {target:?}: {e}")),
        };
        if let Some(s) = route.count_transition() {
            return (None, Some(s));
        }
        (Some(next), None)
    }

    /// Go `applyRoute`: switches the session's agent, notes a completion
    /// handoff for the next agent, records the decision and emits
    /// `agent_route`.
    #[allow(clippy::too_many_arguments)]
    pub(crate) async fn apply_route(
        &self,
        ctx: &Context,
        sess: &SharedSession,
        from: &Agent,
        next: &Arc<Agent>,
        route: Option<&RouteState>,
        phase: &str,
        result: Option<&HookResult>,
        events: &EventSink,
    ) {
        let action = if phase == AGENT_SWITCH_KIND_FORCE_HANDOFF {
            AGENT_SWITCH_KIND_FORCE_HANDOFF
        } else {
            TRANSITION_ACTION_ROUTE
        };
        let sid = sess.read().unwrap().id.clone();
        self.dispatch_hook(
            ctx,
            from,
            hooks::EVENT_ON_AGENT_SWITCH,
            hooks::Input {
                session_id: sid.clone(),
                from_agent: from.name().to_string(),
                to_agent: next.name().to_string(),
                agent_switch_kind: action.to_string(),
                ..Default::default()
            },
        )
        .await;
        self.switch_session_agent(sess, next, events);
        if phase != hooks::EVENT_BEFORE_AGENT_RUN {
            let note = session::Message::implicit_user(forced_handoff_note(from.name()));
            self.add_message(sess, note, from.name(), events).await;
        }
        let decision = self
            .record_routing_decision(
                sess,
                from.name(),
                next.name(),
                route,
                phase,
                action,
                "",
                result,
                events,
            )
            .await;
        tracing::info!(from_agent = from.name(), to_agent = next.name(), session_id = %sid, invocation_id = %decision.invocation_id, step_id = %decision.step_id, phase, "Routing conversation");
        events.emit(Event::AgentRoute {
            ctx: AgentContext::new(from.name()),
            session_id: sid,
            invocation_id: decision.invocation_id.clone(),
            step_id: decision.step_id.clone(),
            phase: phase.to_string(),
            from_agent: from.name().to_string(),
            to_agent: next.name().to_string(),
            evaluator: decision.evaluator.clone(),
            selected: decision.selected.clone(),
            probability: decision.probability,
            model: decision.model.clone(),
            fallback_reason: decision.fallback_reason.clone(),
        });
        if !decision.fallback_reason.is_empty() {
            events.emit(Event::warning(
                &format!(
                    "Routing fell back to {:?} ({}).",
                    next.name(),
                    decision.fallback_reason
                ),
                from.name(),
            ));
        }
    }

    /// Go `recordRoutingDecision`: evaluator-routed hooks annotate the
    /// decision through their result metadata.
    #[allow(clippy::too_many_arguments)]
    async fn record_routing_decision(
        &self,
        sess: &SharedSession,
        from_agent: &str,
        to_agent: &str,
        route: Option<&RouteState>,
        phase: &str,
        action: &str,
        reason: &str,
        result: Option<&HookResult>,
        events: &EventSink,
    ) -> RoutingDecision {
        let meta = |k: &str| {
            result
                .and_then(|r| r.metadata.as_ref())
                .and_then(|m| m.get(k).cloned())
                .unwrap_or_default()
        };
        let decision = RoutingDecision {
            id: uuid::Uuid::new_v4().to_string(),
            invocation_id: route.map(|r| r.invocation_id.clone()).unwrap_or_default(),
            step_id: route.map(|r| r.step_id()).unwrap_or_default(),
            phase: phase.to_string(),
            from_agent: from_agent.to_string(),
            to_agent: to_agent.to_string(),
            action: action.to_string(),
            evaluator: meta("evaluator"),
            selected: meta("evaluator_choice"),
            probability: meta("evaluator_probability").parse::<f64>().ok(),
            model: meta("evaluator_model"),
            fallback_reason: meta("fallback_reason"),
            reason: reason.to_string(),
            created_at: (self.inner.now)(),
        };
        let sid = {
            let mut s = sess.write().unwrap();
            s.add_routing_decision(decision.clone());
            s.id.clone()
        };
        events.emit(Event::RoutingDecision {
            ctx: AgentContext::new(from_agent),
            session_id: sid,
            decision: serde_json::to_value(&decision).ok(),
        });
        decision
    }

    /// Go `recordUnroutedDecision`: a control hook that ran but did not
    /// route is recorded too.
    #[allow(clippy::too_many_arguments)]
    async fn record_unrouted_decision(
        &self,
        sess: &SharedSession,
        a: &Agent,
        route: &RouteState,
        phase: &str,
        result: Option<&HookResult>,
        stop: Option<&RouteStop>,
        events: &EventSink,
    ) {
        if result.is_none() {
            return;
        }
        let (action, reason) = match stop {
            Some(s) => (ROUTING_ACTION_BLOCKED, s.message.as_str()),
            None => (ROUTING_ACTION_NONE, ""),
        };
        self.record_routing_decision(
            sess,
            a.name(),
            "",
            Some(route),
            phase,
            action,
            reason,
            result,
            events,
        )
        .await;
    }

    /// Go `switchSessionAgent`: a routed session switches its own agent; a
    /// session that allows handoffs routes locally; a pinned one stays put;
    /// otherwise the runtime's current agent changes.
    pub(crate) fn switch_session_agent(
        &self,
        sess: &SharedSession,
        next: &Agent,
        events: &EventSink,
    ) {
        let name = next.name();
        {
            let mut s = sess.write().unwrap();
            if s.routed {
                s.route_agent = name.to_string();
            } else if s.try_agent_handoff(name) || !s.agent_name.is_empty() {
                return;
            } else {
                drop(s);
                self.set_current(name);
            }
        }
        let model = self
            .effective_model_id(next)
            .map(|m| m.to_string())
            .unwrap_or_default();
        events.emit(Event::agent_info(
            name,
            &model,
            next.description(),
            next.welcome_message(),
            0,
        ));
    }

    /// Go `stopRouting`: the turn-end reason of a stopped route.
    pub(crate) async fn stop_routing(
        &self,
        ctx: &Context,
        sess: &SharedSession,
        a: &Agent,
        stop: &RouteStop,
        events: &EventSink,
    ) -> &'static str {
        if ctx.is_cancelled() {
            return TURN_END_REASON_CANCELED;
        }
        if self.enforce_budget(ctx, sess, a, events).await == IterationDecision::Stop {
            return TURN_END_REASON_BUDGET_EXCEEDED;
        }
        if stop.hook_blocked {
            self.emit_hook_driven_shutdown(ctx, a, sess, &stop.message, events)
                .await;
            return TURN_END_REASON_HOOK_BLOCKED;
        }
        self.emit_error(sess, ERROR_CODE_ROUTING_FAILED, &stop.message, events)
            .await;
        self.notify_error(ctx, a, sess, &stop.message).await;
        TURN_END_REASON_ERROR
    }
}

/// Go `forcedHandoffNote`.
pub(crate) fn forced_handoff_note(from: &str) -> String {
    format!(
        "The agent {from} finished its response and the conversation was automatically handed off to you. Your available handoff agents and tools are specified in the system messages that follow. Only use those capabilities - do not attempt to use tools or hand off to agents that you see in the conversation history from previous agents, as those were available to different agents with different capabilities. Look at the conversation history for context, continue the work from where the previous agent stopped, and complete your part of the task."
    )
}

#[cfg(test)]
#[path = "routing_tests.rs"]
mod routing_tests;
