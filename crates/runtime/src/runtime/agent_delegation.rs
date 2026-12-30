//! Port of docker-agent `pkg/runtime/agent_delegation.go`: `transfer_task`
//! and `handoff` runtime handlers, delegation guards, sub-session
//! construction and `runForwarding`.
//!
//! Deviations: no transfer stack (`agentRouter.pushTransfer`) — the
//! current-agent slot is swapped and restored; no background agents
//! (`RunAgent`/`runCollecting`, `tools/builtin/agent`), worktrees, skill
//! forks or subagent_stop hooks yet.

use std::sync::Arc;

use async_trait::async_trait;
use ruagent_core::tools::{ToolCall, ToolCallResult, ToolRuntime};
use ruagent_core::{Context, Error, Result};
use serde::Deserialize;

use super::Runtime;
use super::event::{AgentContext, Event, EventSink};
use super::hooks;
use super::local::LocalRuntime;
use super::toolexec::RuntimeToolHandler;
use crate::agent::Agent;
use crate::session::{Session, SharedSession};

pub const TOOL_NAME_TRANSFER_TASK: &str = "transfer_task";
pub const TOOL_NAME_HANDOFF: &str = "handoff";

/// Go `maxDelegationDepth`.
pub const MAX_DELEGATION_DEPTH: usize = 10;

const DELEGATION_PATH_INSTRUCTIONS: &str = "\n\nIf the task references files, treat any absolute paths in <task> as authoritative and use them as-is. If a referenced file is given by name only (e.g. \"foo.go\"), do not guess: search the workspace or ask the calling agent for the absolute path before reading or modifying the file.";

/// Go `validateAgentInList`.
pub fn validate_agent_in_list(
    current: &str,
    target: &str,
    action: &str,
    list_desc: &str,
    agents: &[Arc<Agent>],
) -> Option<ToolCallResult> {
    if agents.iter().any(|a| a.name() == target) {
        return None;
    }
    let names: Vec<_> = agents.iter().map(|a| a.name()).collect();
    Some(ToolCallResult::error(if names.is_empty() {
        format!(
            "Agent {current} cannot {action} {target}: target agent not in {list_desc}. No agents are configured in this list."
        )
    } else {
        format!(
            "Agent {current} cannot {action} {target}: target agent not in {list_desc}. Available agent IDs are: {}",
            names.join(", ")
        )
    }))
}

/// Go `validateDelegation`: the child lineage, or an actionable error.
pub fn validate_delegation(
    parent: &Session,
    caller: &str,
    target: &str,
) -> std::result::Result<Vec<String>, String> {
    let mut lineage = parent.delegation_lineage.clone();
    lineage.push(caller.into());
    if lineage.iter().any(|a| a == target) {
        let mut path = lineage.clone();
        path.push(target.into());
        return Err(format!(
            "delegation cycle detected: {}. Agent {target} is already part of the active delegation chain; complete the task directly or delegate to a different agent.",
            path.join(" -> ")
        ));
    }
    if lineage.len() > MAX_DELEGATION_DEPTH {
        return Err(format!(
            "delegation depth limit exceeded: agent {caller} is at delegation depth {} and delegating to {target} would reach depth {}, exceeding the maximum of {MAX_DELEGATION_DEPTH}. Complete the task directly instead of delegating further.",
            lineage.len() - 1,
            lineage.len()
        ));
    }
    Ok(lineage)
}

/// Go `buildTaskSystemMessage`.
pub fn build_task_system_message(task: &str, expected_output: &str, attached: &[String]) -> String {
    let mut b = String::from(
        "You are a member of a team of agents. Your goal is to complete the following task:",
    );
    b.push_str(&format!("\n\n<task>\n{task}\n</task>"));
    if !expected_output.is_empty() {
        b.push_str(&format!(
            "\n\n<expected_output>\n{expected_output}\n</expected_output>"
        ));
    }
    if !attached.is_empty() {
        b.push_str("\n\nThe user attached these files in the original conversation. They are available for you to read at these absolute paths; prefer them over any bare filenames mentioned in <task>:\n<attached_files>");
        for p in attached {
            b.push_str(&format!("\n- {p}"));
        }
        b.push_str("\n</attached_files>");
    }
    b.push_str(DELEGATION_PATH_INSTRUCTIONS);
    b
}

/// Go `mergeExcludedTools` (order-stable here; Go's map order is random).
pub fn merge_excluded_tools(parent: &[String], child: &[String]) -> Vec<String> {
    let mut out = parent.to_vec();
    for t in child {
        if !out.contains(t) {
            out.push(t.clone());
        }
    }
    out
}

/// Go `SubSessionConfig` (fields used by transfer_task).
#[derive(Debug, Clone, Default)]
pub struct SubSessionConfig {
    pub task: String,
    pub expected_output: String,
    pub system_message: String,
    pub agent_name: String,
    pub title: String,
    pub non_interactive: bool,
    pub pin_agent: bool,
    pub implicit_user_message: String,
    pub excluded_tools: Vec<String>,
    pub delegation_lineage: Option<Vec<String>>,
    /// Go `AllowHandoffs`: the child may route handoffs locally (skill forks).
    pub allow_handoffs: bool,
    /// Go `AllowedTools`: restricts the child's inherited agent tools.
    pub allowed_tools: Vec<String>,
    /// Go `ExtraToolSets`: toolsets the child gets on top of its agent's.
    pub extra_tool_sets: crate::session::ExtraToolSets,
    /// Go `DisableStructuredOutput`: the child answers in free-form text.
    pub disable_structured_output: bool,
}

/// Go `newSubSession`.
pub fn new_sub_session(parent: &Session, cfg: &SubSessionConfig, child: &Agent) -> Session {
    let sys = if cfg.system_message.is_empty() {
        build_task_system_message(&cfg.task, &cfg.expected_output, &parent.attached_files)
    } else {
        cfg.system_message.clone()
    };
    let user = if cfg.implicit_user_message.is_empty() {
        "Please proceed."
    } else {
        &cfg.implicit_user_message
    };
    let mut s = Session::new()
        .with_system_message(sys)
        .with_implicit_user_message(user)
        .with_max_iterations(child.max_iterations())
        .with_max_consecutive_tool_calls(child.max_consecutive_tool_calls())
        .with_max_old_tool_call_tokens(child.max_old_tool_call_tokens())
        .with_max_tool_result_tokens(child.max_tool_result_tokens())
        .with_title(cfg.title.clone())
        .with_safety_policy(parent.get_safety_policy())
        .with_non_interactive(cfg.non_interactive)
        .with_send_user_message(false)
        .with_parent_id(parent.id.clone())
        .with_working_dir(parent.working_dir.clone());
    s.attached_files = parent.attached_files.clone();
    s.attributes = parent.attributes.clone();
    s.permissions = parent.permissions.clone();
    s.delegation_lineage = cfg
        .delegation_lineage
        .clone()
        .unwrap_or_else(|| parent.delegation_lineage.clone());
    if cfg.pin_agent {
        s.agent_name = cfg.agent_name.clone();
    }
    s.excluded_tools = merge_excluded_tools(&parent.excluded_tools, &cfg.excluded_tools);
    // Go passes ToolsApproved: parent.IsToolsApproved() from every caller.
    s.tools_approved = parent.tools_approved;
    s.disable_structured_output = cfg.disable_structured_output;
    if cfg.allow_handoffs {
        s = s.with_agent_handoffs();
    }
    s.allowed_tools = cfg.allowed_tools.clone();
    s.extra_tool_sets = cfg.extra_tool_sets.clone();
    s
}

#[derive(Deserialize)]
struct TransferArgs {
    #[serde(default)]
    agent: String,
    #[serde(default)]
    task: String,
    #[serde(default)]
    expected_output: String,
}

#[derive(Deserialize)]
struct HandoffArgs {
    #[serde(default)]
    agent: String,
}

/// Go `handleTaskTransfer` bound to its caller and event sink.
pub struct TransferTaskHandler {
    pub rt: LocalRuntime,
    pub caller: Arc<Agent>,
    pub events: EventSink,
}

#[async_trait]
impl RuntimeToolHandler for TransferTaskHandler {
    async fn call(
        &self,
        ctx: &Context,
        sess: &SharedSession,
        tc: &ToolCall,
        _rt: &dyn ToolRuntime,
    ) -> Result<ToolCallResult> {
        let p: TransferArgs = tc
            .parse_arguments()
            .map_err(|e| Error::Other(anyhow::anyhow!("invalid arguments: {e}")))?;
        let a = &self.caller;
        if let Some(r) = validate_agent_in_list(
            a.name(),
            &p.agent,
            "transfer task to",
            "sub-agents list",
            &a.sub_agents(),
        ) {
            return Ok(r);
        }
        let lineage = match validate_delegation(&sess.read().unwrap(), a.name(), &p.agent) {
            Ok(l) => l,
            Err(e) => return Ok(ToolCallResult::error(e)),
        };
        tracing::debug!(from_agent = a.name(), to_agent = %p.agent, "Transferring task to agent");
        let non_interactive = sess.read().unwrap().non_interactive;
        self.rt
            .run_forwarding(
                ctx,
                sess,
                a,
                &self.events,
                SubSessionConfig {
                    task: p.task,
                    expected_output: p.expected_output,
                    agent_name: p.agent,
                    title: "Transferred task".into(),
                    non_interactive,
                    pin_agent: true,
                    delegation_lineage: Some(lineage),
                    ..Default::default()
                },
            )
            .await
    }
}

/// Go `handleHandoff` bound to its caller and event sink.
pub struct HandoffHandler {
    pub rt: LocalRuntime,
    pub caller: Arc<Agent>,
    pub events: EventSink,
}

#[async_trait]
impl RuntimeToolHandler for HandoffHandler {
    async fn call(
        &self,
        ctx: &Context,
        sess: &SharedSession,
        tc: &ToolCall,
        _rt: &dyn ToolRuntime,
    ) -> Result<ToolCallResult> {
        let p: HandoffArgs = tc
            .parse_arguments()
            .map_err(|e| Error::Other(anyhow::anyhow!("invalid arguments: {e}")))?;
        let ca = self.caller.name();
        if !sess.read().unwrap().agent_name.is_empty() {
            return Ok(ToolCallResult::error(
                "handoffs are disabled for this pinned session",
            ));
        }
        if let Some(r) = validate_agent_in_list(
            ca,
            &p.agent,
            "hand off to",
            "handoffs list",
            &self.caller.handoffs(),
        ) {
            return Ok(r);
        }
        let next = self.rt.team().agent(&p.agent)?;
        let sid = sess.read().unwrap().id.clone();
        self.rt
            .execute_on_agent_switch_hooks(
                ctx,
                &self.caller,
                &sid,
                ca,
                next.name(),
                hooks::AGENT_SWITCH_KIND_HANDOFF,
            )
            .await;
        self.rt.switch_agent(ca, &next, &self.events).await;
        Ok(ToolCallResult::success(format!(
            "The agent {ca} handed off the conversation to you. Your available handoff agents and tools are specified in the system messages that follow. Only use those capabilities - do not attempt to use tools or hand off to agents that you see in the conversation history from previous agents, as those were available to different agents with different capabilities. Look at the conversation history for context, but only use the handoff agents and tools that are listed in your system messages below. Complete your part of the task and hand off to the next appropriate agent in your workflow (if any are available to you), or respond directly to the user if you are the final agent."
        )))
    }
}

impl LocalRuntime {
    /// Go `switchSessionAgent`: emits AgentSwitching + AgentInfo.
    pub(crate) async fn switch_agent(&self, from: &str, to: &Agent, events: &EventSink) {
        self.set_current(to.name());
        events.emit(Event::agent_switching(true, from, to.name()));
        let model = self
            .effective_model_id(to)
            .map(|m| m.to_string())
            .unwrap_or_default();
        events.emit(Event::agent_info(
            to.name(),
            &model,
            to.description(),
            to.welcome_message(),
            0,
        ));
    }

    /// Go `runForwarding`: runs a child session, forwarding its events, and
    /// records it on the parent.
    pub(crate) async fn run_forwarding(
        &self,
        ctx: &Context,
        parent: &SharedSession,
        caller: &Arc<Agent>,
        events: &EventSink,
        cfg: SubSessionConfig,
    ) -> Result<ToolCallResult> {
        let child = self.team().agent(&cfg.agent_name)?;
        let cfg_agent_name = cfg.agent_name.clone();
        let s = new_sub_session(&parent.read().unwrap(), &cfg, &child).shared();

        // Go `swapCurrentAgent`: AgentSwitching + on_agent_switch on entry,
        // their mirror on return.
        let parent_sid = parent.read().unwrap().id.clone();
        events.emit(Event::agent_switching(true, caller.name(), child.name()));
        self.execute_on_agent_switch_hooks(
            ctx,
            caller,
            &parent_sid,
            caller.name(),
            child.name(),
            hooks::AGENT_SWITCH_KIND_TRANSFER_TASK,
        )
        .await;
        let model = self
            .effective_model_id(&child)
            .map(|m| m.to_string())
            .unwrap_or_default();
        events.emit(Event::agent_info(
            child.name(),
            &model,
            child.description(),
            child.welcome_message(),
            0,
        ));

        // Go swapCurrentAgent: the child is current until the transfer pops.
        let child_sid = s.read().unwrap().id.clone();
        let transfer = self
            .inner
            .current_agent
            .push_transfer(&child_sid, child.name());
        let mut rx = self.run_stream_with(ctx, s.clone(), Some(true));
        let mut sub_err = None;
        while let Some(e) = rx.recv().await {
            if let Event::Error { error, .. } = &e {
                sub_err.get_or_insert_with(|| error.clone());
            }
            events.emit(e);
        }

        self.execute_on_agent_switch_hooks(
            ctx,
            caller,
            &parent_sid,
            child.name(),
            caller.name(),
            hooks::AGENT_SWITCH_KIND_TRANSFER_TASK_RETURN,
        )
        .await;
        self.inner
            .current_agent
            .pop_transfer(transfer, caller.name());
        events.emit(Event::agent_switching(false, child.name(), caller.name()));
        let back = self.resolve_session_agent(parent);
        let model = self
            .effective_model_id(&back)
            .map(|m| m.to_string())
            .unwrap_or_default();
        events.emit(Event::agent_info(
            back.name(),
            &model,
            back.description(),
            back.welcome_message(),
            0,
        ));

        let sub = s.read().unwrap().clone();
        let parent_id = parent.read().unwrap().id.clone();
        // Go executeSubagentStopHooks: the caller's hooks see the child's
        // final answer.
        self.execute_subagent_stop_hooks(
            ctx,
            &parent_id,
            &sub.id,
            caller,
            &cfg_agent_name,
            &sub.get_last_assistant_message_content(),
        )
        .await;
        let (pid, persist) = {
            let mut p = parent.write().unwrap();
            p.add_live_sub_session(sub.clone());
            (p.id.clone(), !p.is_sub_session())
        };
        if persist {
            if let Err(e) = self.session_store().add_sub_session(&pid, &sub).await {
                tracing::warn!(session_id = %pid, error = %e, "Failed to persist sub-session");
            }
        }
        events.emit(Event::SubSessionCompleted {
            ctx: AgentContext::new(caller.name()),
            parent_session_id: pid,
            sub_session: Box::new(sub.clone()),
        });
        if sub_err.is_none() && ctx.is_cancelled() {
            return Err(Error::Cancelled);
        }
        if let Some(e) = sub_err {
            return Err(Error::Other(anyhow::anyhow!(e)));
        }
        Ok(ToolCallResult::success(
            sub.get_last_assistant_message_content(),
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn validate_agent_in_list_messages() {
        let subs = vec![Agent::new("a", ""), Agent::new("b", "")];
        assert!(
            validate_agent_in_list("root", "a", "transfer task to", "sub-agents list", &subs)
                .is_none()
        );
        let r = validate_agent_in_list("root", "z", "transfer task to", "sub-agents list", &subs)
            .unwrap();
        assert!(r.is_error);
        assert_eq!(
            r.output,
            "Agent root cannot transfer task to z: target agent not in sub-agents list. Available agent IDs are: a, b"
        );
        let r = validate_agent_in_list("root", "z", "hand off to", "handoffs list", &[]).unwrap();
        assert!(r.output.ends_with("No agents are configured in this list."));
    }

    // Go TestValidateDelegation_* (agent_delegation_test.go).
    #[test]
    fn delegation_cycle_and_depth() {
        let mut p = Session::new();
        assert_eq!(validate_delegation(&p, "root", "a").unwrap(), vec!["root"]);
        p.delegation_lineage = vec!["root".into(), "a".into()];
        let e = validate_delegation(&p, "b", "a").unwrap_err();
        assert!(
            e.starts_with("delegation cycle detected: root -> a -> b -> a."),
            "{e}"
        );
        p.delegation_lineage = (0..10).map(|i| format!("x{i}")).collect();
        let e = validate_delegation(&p, "y", "z").unwrap_err();
        assert!(
            e.contains("depth limit exceeded: agent y is at delegation depth 10"),
            "{e}"
        );
    }

    #[test]
    fn task_system_message_and_sub_session() {
        let m = build_task_system_message("do it", "a report", &["/tmp/f".into()]);
        assert!(m.contains("<task>\ndo it\n</task>"));
        assert!(m.contains("<expected_output>\na report\n</expected_output>"));
        assert!(m.contains("\n- /tmp/f\n</attached_files>"));
        assert!(m.ends_with(DELEGATION_PATH_INSTRUCTIONS));
        assert!(!build_task_system_message("t", "", &[]).contains("expected_output"));

        let mut parent = Session::new().with_working_dir("/w");
        parent.excluded_tools = vec!["x".into()];
        let child = Agent::builder("c", "").with_max_iterations(7).build();
        let s = new_sub_session(
            &parent,
            &SubSessionConfig {
                task: "t".into(),
                agent_name: "c".into(),
                pin_agent: true,
                excluded_tools: vec!["y".into(), "x".into()],
                ..Default::default()
            },
            &child,
        );
        assert_eq!(s.parent_id, parent.id);
        assert_eq!(s.agent_name, "c");
        assert_eq!(s.max_iterations, 7);
        assert!(!s.send_user_message);
        assert_eq!(s.working_dir, "/w");
        assert_eq!(s.excluded_tools, vec!["x", "y"]);
        assert_eq!(s.get_last_user_message_content(), "Please proceed.");
    }
}
