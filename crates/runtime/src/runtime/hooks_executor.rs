//! Adapter from the runtime's [`HookDispatcher`] seam onto
//! `ruagent_hooks::Executor` (Go `LocalRuntime.hooksExecByAgent` +
//! `buildHooksExecutors`, `notify`). One executor per agent, built once
//! from each agent's hooks config; read-only afterwards.

use std::collections::HashMap;
use std::sync::Arc;

use async_trait::async_trait;
use ruagent_core::Context;
use ruagent_hooks::{Decision as HDecision, EventType, Executor, Input as HInput, Registry};
use serde_json::Value;

use super::hooks::{self, Decision, HookDispatcher, HookResult, Input};
use crate::agent::Agent;
use crate::team::Team;

/// Per-agent `ruagent_hooks::Executor`s.
pub struct HooksExecutors {
    by_agent: HashMap<String, Executor>,
}

impl HooksExecutors {
    /// Go `buildHooksExecutors`: agents without hooks get no executor.
    pub fn new(team: &Team, working_dir: &str, env: Option<Vec<String>>, registry: Option<Arc<Registry>>) -> Self {
        let by_agent = team
            .agents()
            .iter()
            .filter_map(|a| {
                let cfg = a.hooks()?;
                Some((
                    a.name().to_string(),
                    Executor::with_registry(Some(cfg), working_dir, env.clone(), registry.clone()),
                ))
            })
            .collect();
        Self { by_agent }
    }
}

/// Field-by-field mapping of the runtime's [`Input`] onto Go `hooks.Input`.
fn to_hooks_input(event: &str, i: Input) -> HInput {
    let mut h = HInput {
        session_id: i.session_id,
        agent_name: i.agent_name,
        tool_name: i.tool_name,
        tool_use_id: i.tool_use_id,
        tool_input: i.tool_input.unwrap_or_default(),
        tool_error: i.tool_error,
        safety_policy: i.safety_policy,
        prompt: i.prompt,
        stop_response: i.stop_response,
        reason: i.reason,
        source: i.source,
        model_id: i.model_id,
        iteration: i.iteration.into(),
        approval_decision: i.decision,
        approval_source: i.decision_source,
        ..Default::default()
    };
    if !i.tool_response.is_empty() || event == hooks::EVENT_POST_TOOL_USE {
        h.tool_response = Some(Value::String(i.tool_response));
    }
    if !i.error_message.is_empty() {
        // Go `notify(..., "error", message)`.
        h.notification_level = "error".into();
        h.notification_message = i.error_message;
    }
    h
}

fn from_decision(d: &HDecision) -> Decision {
    if *d == HDecision::ALLOW {
        Decision::Allow
    } else if *d == HDecision::ASK {
        Decision::Ask
    } else if *d == HDecision::DENY {
        Decision::Deny
    } else {
        Decision::None
    }
}

#[async_trait]
impl HookDispatcher for HooksExecutors {
    async fn dispatch(&self, ctx: &Context, agent: &Agent, event: &str, input: Input) -> Option<HookResult> {
        let exec = self.by_agent.get(agent.name())?;
        let ev = EventType::new(event);
        if !exec.has(&ev) {
            return None;
        }
        let mut hin = to_hooks_input(event, input);
        match exec.dispatch(ctx, &ev, &mut hin).await {
            Ok(r) => Some(HookResult {
                allowed: r.allowed,
                permission_allowed: r.permission_allowed,
                message: r.message,
                decision: from_decision(&r.decision),
                decision_reason: r.decision_reason,
                modified_input: r.modified_input,
                additional_context: r.additional_context,
                summary: r.summary,
            }),
            Err(e) => {
                // Go logs dispatch failures and treats them as no opinion.
                tracing::warn!(agent = agent.name(), event, error = %e, "Hook dispatch failed");
                None
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn input_mapping_keeps_go_fields() {
        let h = to_hooks_input(
            hooks::EVENT_ON_ERROR,
            Input {
                session_id: "s".into(),
                tool_name: "shell".into(),
                iteration: 3,
                error_message: "boom".into(),
                decision: "allow".into(),
                decision_source: "yolo".into(),
                ..Default::default()
            },
        );
        assert_eq!((h.session_id.as_str(), h.tool_name.as_str(), h.iteration), ("s", "shell", 3));
        assert_eq!((h.notification_level.as_str(), h.notification_message.as_str()), ("error", "boom"));
        assert_eq!((h.approval_decision.as_str(), h.approval_source.as_str()), ("allow", "yolo"));
        assert!(h.tool_response.is_none());
        let h = to_hooks_input(hooks::EVENT_POST_TOOL_USE, Input::default());
        assert_eq!(h.tool_response, Some(Value::String(String::new())));
    }

    #[test]
    fn decisions_map() {
        assert_eq!(from_decision(&HDecision::ALLOW), Decision::Allow);
        assert_eq!(from_decision(&HDecision::ASK), Decision::Ask);
        assert_eq!(from_decision(&HDecision::DENY), Decision::Deny);
        assert_eq!(from_decision(&HDecision::default()), Decision::None);
    }

    #[tokio::test]
    async fn agents_without_hooks_have_no_opinion() {
        let team = Team::new(vec![Agent::new("root", "")]);
        let h = HooksExecutors::new(&team, ".", None, None);
        assert!(h
            .dispatch(&Context::background(), &team.agents()[0], hooks::EVENT_STOP, Input::default())
            .await
            .is_none());
    }
}
