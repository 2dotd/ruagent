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
    /// Deviation: Go's `applyAutoInjectors` / `applyCacheDefault` layers have
    /// no Rust counterpart yet (they feed off server-side injectors), so only
    /// `ApplyAgentDefaults` + `GuardPromptFiles` + the shell warning are ported.
    pub fn new(
        team: &Team,
        working_dir: &str,
        env: Option<Vec<String>>,
        registry: Option<Arc<Registry>>,
    ) -> Self {
        // Go NewLocalRuntime: an empty working dir falls back to the process
        // cwd before the executors are built.
        let working_dir = if working_dir.is_empty() {
            std::env::current_dir()
                .ok()
                .map(|p| p.to_string_lossy().into_owned())
                .unwrap_or_default()
        } else {
            working_dir.to_string()
        };
        let by_agent = team
            .agents()
            .iter()
            .filter_map(|a| {
                // Go: ApplyAgentDefaults layers the agent-flag builtins
                // (add_date, add_prompt_files, add_environment_info,
                // redact_secrets) onto the configured hooks; every agent
                // also gets the always-on limit_large_tool_results passes.
                let cfg = ruagent_hooks::builtins::apply_agent_defaults(
                    a.hooks().cloned(),
                    &ruagent_hooks::builtins::AgentDefaults {
                        add_date: a.add_date(),
                        add_environment_info: a.add_environment_info(),
                        add_prompt_files: a.add_prompt_files().to_vec(),
                        add_prompt_files_depth: i64::from(a.add_prompt_files_depth()),
                        redact_secrets: a.redact_secrets(),
                    },
                )?;
                let cfg = ruagent_hooks::builtins::guard_prompt_files(Some(&cfg))?;
                ruagent_hooks::builtins::warn_if_safer_shell_configured(Some(&cfg));
                Some((
                    a.name().to_string(),
                    Executor::with_registry(
                        Some(&cfg),
                        &working_dir,
                        env.clone(),
                        registry.clone(),
                    ),
                ))
            })
            .collect();
        Self { by_agent }
    }

    /// The executor built for `agent`, if it has hooks.
    #[cfg(test)]
    pub(crate) fn get(&self, agent: &str) -> Option<&Executor> {
        self.by_agent.get(agent)
    }

    /// Go `NewLocalRuntime` → `buildHooksExecutors` as an embedder sees
    /// it: the stock runtime builtins plus the evaluator hook factory
    /// (runtime.go:853) on a fresh registry. Embedders without their own
    /// registry (the CLI run path, ACP) build their executors through this.
    pub fn with_stock_registry(team: &Team, working_dir: &str) -> anyhow::Result<Self> {
        let registry = Arc::new(Registry::new());
        ruagent_hooks::builtins::register_runtime(&registry)?;
        super::evaluator_usage::register_evaluator_hook(&registry, team);
        Ok(Self::new(team, working_dir, None, Some(registry)))
    }
}

/// Field-by-field mapping of the runtime's [`Input`] onto Go `hooks.Input`.
pub(crate) fn to_hooks_input(event: &str, i: Input) -> HInput {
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
        safety_label: i.safety_label,
        invocation_id: i.invocation_id,
        step_id: i.step_id,
        task_input: i.task_input,
        previous_output: i.previous_output,
        output: i.output,
        conversation: i.conversation,
        from_agent: i.from_agent,
        to_agent: i.to_agent,
        agent_switch_kind: i.agent_switch_kind,
        prompt_file: i.prompt_file,
        messages: i.messages,
        skill: i.skill,
        parent_session_id: i.parent_session_id,
        from_agent_models: i.from_agent_models,
        last_user_message: i.last_user_message,
        steering_messages: i.steering_messages,
        usage: i.usage,
        cost: i.cost,
        input_tokens: i.input_tokens,
        output_tokens: i.output_tokens,
        context_limit: i.context_limit,
        compaction_reason: i.compaction_reason,
        summary: i.summary,
        previous_max_iterations: i.previous_max_iterations,
        new_max_iterations: i.new_max_iterations,
        ..Default::default()
    };
    if !i.tool_response.is_empty() || event == hooks::EVENT_POST_TOOL_USE {
        h.tool_response = Some(Value::String(i.tool_response));
    }
    h.tool_category = i.tool_category;
    h.tool_result_meta = i.tool_result_meta;
    h.tool_documents = i.tool_documents;
    h.tool_input_hidden = i.tool_input_hidden;
    if !i.error_message.is_empty() {
        // Go `notify(..., "error", message)`.
        h.notification_level = "error".into();
        h.notification_message = i.error_message;
    }
    if !i.notification_message.is_empty() {
        // Go `notify(..., level, message)` (notification, on_max_iterations).
        h.notification_level = i.notification_level;
        h.notification_message = i.notification_message;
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

/// Go returns the executor's `*hooks.Result` as is; this maps it onto the
/// seam's [`HookResult`].
pub(crate) fn from_hooks_result(r: ruagent_hooks::HookResult) -> HookResult {
    HookResult {
        allowed: r.allowed,
        permission_allowed: r.permission_allowed,
        message: r.message,
        decision: from_decision(&r.decision),
        decision_reason: r.decision_reason,
        modified_input: r.modified_input,
        additional_context: r.additional_context,
        summary: r.summary,
        updated_tool_response: r.updated_tool_response,
        updated_tool_result_meta: r.updated_tool_result_meta,
        updated_tool_documents: r.updated_tool_documents,
        // Go `map[string]string` → the seam's ordered map.
        metadata: r.metadata.map(|m| m.into_iter().collect()),
        exit_code: r.exit_code,
        transition: r.transition,
        failed_builtins: r
            .failed_hooks
            .iter()
            .filter(|h| h.r#type == ruagent_hooks::HOOK_TYPE_BUILTIN)
            .map(|h| h.command.clone())
            .collect(),
        instruction_context: r.instruction_context,
        updated_messages: r.updated_messages,
    }
}

#[async_trait]
impl HookDispatcher for HooksExecutors {
    fn has(&self, agent: &Agent, event: &str) -> bool {
        self.by_agent
            .get(agent.name())
            .is_some_and(|e| e.has(&EventType::new(event)))
    }

    async fn dispatch(
        &self,
        ctx: &Context,
        agent: &Agent,
        event: &str,
        input: Input,
    ) -> Option<HookResult> {
        let exec = self.by_agent.get(agent.name())?;
        let ev = EventType::new(event);
        if !exec.has(&ev) {
            return None;
        }
        let mut hin = to_hooks_input(event, input);
        match exec.dispatch(ctx, &ev, &mut hin).await {
            Ok(r) => {
                // Go observeInstructions().legacyMessages(): available,
                // non-removed, non-marker sources with content become system
                // messages appended to the additional context. The session
                // state machine is ported (session::instruction_context);
                // the runtime's PrepareInstructionContext call (hooks.go:325)
                // is not wired yet.
                let folded = folded_instructions(&r.instruction_context);
                let additional_context = match (r.additional_context.is_empty(), folded.is_empty())
                {
                    (true, false) => folded,
                    (false, false) => format!("{}\n{folded}", r.additional_context),
                    _ => r.additional_context.clone(),
                };
                let mut seam = from_hooks_result(r);
                seam.additional_context = additional_context;
                Some(seam)
            }
            Err(e) => {
                // Go logs dispatch failures and treats them as no opinion.
                tracing::warn!(agent = agent.name(), event, error = %e, "Hook dispatch failed");
                None
            }
        }
    }
}

/// The instruction sources [`HooksExecutors::dispatch`] folds into the
/// additional context: available, non-removed, non-marker, with content.
pub(crate) fn folded_instructions(sources: &[ruagent_hooks::InstructionContext]) -> String {
    sources
        .iter()
        .filter(|s| !s.unavailable && !s.removed && !s.set_marker && !s.content.trim().is_empty())
        .map(|s| s.content.as_str())
        .collect::<Vec<_>>()
        .join("\n")
}

/// Go `contextMessages` reads the hook's own additional context: undoes the
/// fold so `legacyMessages` adds each instruction source exactly once.
pub(crate) fn unfolded_additional_context(r: &HookResult) -> &str {
    let folded = folded_instructions(&r.instruction_context);
    let ctx = r.additional_context.as_str();
    if folded.is_empty() {
        return ctx;
    }
    match ctx.strip_suffix(folded.as_str()) {
        Some(rest) => rest.strip_suffix('\n').unwrap_or(rest),
        None => ctx,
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
        assert_eq!(
            (h.session_id.as_str(), h.tool_name.as_str(), h.iteration),
            ("s", "shell", 3)
        );
        assert_eq!(
            (
                h.notification_level.as_str(),
                h.notification_message.as_str()
            ),
            ("error", "boom")
        );
        assert_eq!(
            (h.approval_decision.as_str(), h.approval_source.as_str()),
            ("allow", "yolo")
        );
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
        assert!(
            h.dispatch(
                &Context::background(),
                &team.agents()[0],
                hooks::EVENT_STOP,
                Input::default()
            )
            .await
            .is_none()
        );
    }
}
