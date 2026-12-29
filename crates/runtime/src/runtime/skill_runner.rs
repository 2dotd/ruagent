//! Port of docker-agent `pkg/runtime/skill_runner.go` plus the fork-mode
//! skill tool shaping of `loop.go` (`skillSubSessionTools`,
//! `filterAllowedTools`, `toolNameMatchesAny`): `run_skill` runs a skill as
//! a forwarded sub-session of the calling agent.
//!
//! Deviations:
//! - Go's OTel `invoke_workflow` span is a `tracing` debug log.
//! - A skill's `model:` override resolves through the embedder's
//!   `ModelResolver`; without one it is logged and the current model used,
//!   like Go's failure path.
//! - Go keeps a per-session `extraToolsetRuns` registry; here each extra
//!   toolset is wrapped in its own `StartableToolSet` for the fork, started
//!   lazily when the child lists its tools and stopped when the fork ends.

use std::collections::HashMap;
use std::sync::Arc;

use async_trait::async_trait;
use ruagent_core::tools::{
    ConfirmedRun, Tool, ToolCall, ToolCallResult, ToolRuntime, ToolSet, as_cap,
};
use ruagent_core::{Context, Error, Result};
use ruagent_tools::builtin::skills::{
    PreparedSkillFork, RunSkillArgs, SkillsToolSet, TOOL_NAME_RUN_SKILL,
    build_skill_system_message, build_skill_user_message,
};
use ruagent_tools::capabilities::{Runnable, Startable};
use ruagent_tools::graph::as_;
use ruagent_tools::named::describe_toolset;
use ruagent_tools::startable::{StartableOpts, StartableToolSet};
use ruagent_tools::support::glob::path_match;
use serde_json::json;

use super::agent_delegation::SubSessionConfig;
use super::event::EventSink;
use super::local::LocalRuntime;
use super::toolexec::RuntimeToolHandler;
use crate::agent::Agent;
use crate::session::{ExtraToolSets, SafetyPolicy, SharedSession};

/// Go `agentSkillsToolset`: the caller's skills toolset, if any.
pub(crate) fn agent_skills_toolset(a: &Agent) -> Option<Arc<SkillsToolSet>> {
    a.tool_sets().iter().find_map(as_::<SkillsToolSet>)
}

/// Go's `run_skill` handler binding in `processToolCalls`.
pub(crate) struct RunSkillHandler {
    pub rt: LocalRuntime,
    pub caller: Arc<Agent>,
    pub events: EventSink,
}

#[async_trait]
impl RuntimeToolHandler for RunSkillHandler {
    /// Go `handleRunSkill`.
    async fn call(
        &self,
        ctx: &Context,
        sess: &SharedSession,
        tc: &ToolCall,
        rt: &dyn ToolRuntime,
    ) -> Result<ToolCallResult> {
        let args: RunSkillArgs = tc
            .parse_arguments()
            .map_err(|e| Error::Other(anyhow::anyhow!("invalid arguments: {e}")))?;
        self.rt
            .run_skill_fork(ctx, sess, args, &self.events, rt, &self.caller)
            .await
    }
}

impl LocalRuntime {
    /// Go `runSkillFork`.
    pub(crate) async fn run_skill_fork(
        &self,
        ctx: &Context,
        sess: &SharedSession,
        args: RunSkillArgs,
        events: &EventSink,
        rt: &dyn ToolRuntime,
        caller: &Arc<Agent>,
    ) -> Result<ToolCallResult> {
        let ca = caller.name().to_string();
        let Some(st) = agent_skills_toolset(caller) else {
            return Ok(ToolCallResult::error(format!(
                "no skills are available for agent {ca}"
            )));
        };
        let (prepared, err_result, res) = st.prepare_fork_sub_session(ctx, args, rt).await;
        res?;
        if let Some(r) = err_result {
            return Ok(r);
        }
        let Some(prepared) = prepared else {
            return Ok(ToolCallResult::error("skill could not be prepared"));
        };
        tracing::debug!(agent = %ca, skill = %prepared.skill_name, task = %prepared.task, "Running skill as sub-agent");

        if let Err(e) = confirm_fork_startup(ctx, sess, &prepared, rt).await {
            return Ok(ToolCallResult::error(e.to_string()));
        }
        // Go: the skill's model override holds for the fork only.
        let mut restore = None;
        if !prepared.model.is_empty() {
            match self.with_agent_model(ctx, &ca, &prepared.model).await {
                Ok(r) => restore = Some(r),
                Err(e) => {
                    tracing::warn!(agent = %ca, skill = %prepared.skill_name, model = %prepared.model, error = %e, "Failed to apply skill model override; using current model");
                }
            }
        }

        // Each assistive toolset gets a lifecycle owner for this fork.
        let owners: Vec<Arc<StartableToolSet>> = prepared
            .tool_sets
            .iter()
            .map(|ts| StartableToolSet::new(ts.clone(), StartableOpts::default()))
            .collect();
        let attached = sess.read().unwrap().attached_files.clone();
        let cfg = SubSessionConfig {
            task: prepared.task.clone(),
            system_message: build_skill_system_message(&prepared, &attached),
            implicit_user_message: build_skill_user_message(&prepared),
            agent_name: ca.clone(),
            title: format!("Skill: {}", prepared.skill_name),
            non_interactive: sess.read().unwrap().non_interactive,
            pin_agent: true,
            allow_handoffs: true,
            excluded_tools: vec![TOOL_NAME_RUN_SKILL.to_string()],
            allowed_tools: prepared.allowed_tools.clone(),
            extra_tool_sets: ExtraToolSets(
                owners
                    .iter()
                    .map(|o| o.clone() as Arc<dyn ToolSet>)
                    .collect(),
            ),
            disable_structured_output: true,
            ..Default::default()
        };
        let result = self.run_forwarding(ctx, sess, caller, events, cfg).await;
        if let Some(restore) = restore {
            restore();
        }
        let stop_ctx = ctx.without_cancel();
        for o in &owners {
            if let Err(e) = o.stop_if_started(&stop_ctx).await {
                tracing::warn!(toolset = %describe_toolset(&(o.clone() as Arc<dyn ToolSet>)), error = %e, "Failed to stop skill toolset");
            }
        }
        result
    }

    /// Go `skillSubSessionTools`: the skill's allow-list over the inherited
    /// tools, then its assistive toolsets' tools (which bypass the list). A
    /// toolset that fails to start or list is skipped.
    pub(crate) async fn skill_sub_session_tools(
        &self,
        ctx: &Context,
        sess: &SharedSession,
        a: &Agent,
        tools: Vec<Tool>,
    ) -> Vec<Tool> {
        let (allowed, extras) = {
            let s = sess.read().unwrap();
            (s.allowed_tools.clone(), s.extra_tool_sets.0.clone())
        };
        if allowed.is_empty() && extras.is_empty() {
            return tools;
        }
        let mut tools = filter_allowed_tools(tools, &allowed);
        for ts in &extras {
            let desc = describe_toolset(ts);
            if let Some(owner) = as_cap::<StartableToolSet>(ts) {
                if let Err(e) = owner.start(ctx).await {
                    tracing::warn!(agent = a.name(), toolset = %desc, error = %e, "Skill toolset failed to start; skipping");
                    continue;
                }
            }
            match ts.tools(ctx).await {
                Ok(extra) => tools.extend(extra),
                Err(e) => {
                    tracing::warn!(agent = a.name(), toolset = %desc, error = %e, "Skill toolset listing failed; skipping");
                }
            }
        }
        tools
    }
}

/// Go `confirmForkStartup`: asks before a skill starts toolsets of its own
/// under the legacy, balanced or restricted policy.
async fn confirm_fork_startup(
    ctx: &Context,
    sess: &SharedSession,
    prepared: &PreparedSkillFork,
    rt: &dyn ToolRuntime,
) -> Result<()> {
    if !has_startable_tool_set(&prepared.tool_sets) {
        return Ok(());
    }
    let policy = sess.read().unwrap().get_safety_policy();
    if !matches!(
        policy,
        SafetyPolicy::Legacy | SafetyPolicy::Balanced | SafetyPolicy::Restricted
    ) {
        return Ok(());
    }
    rt.confirm_and_run(
        ctx,
        ConfirmedRun {
            tool_name: TOOL_NAME_RUN_SKILL.into(),
            args: HashMap::from([
                ("name".to_string(), json!(prepared.skill_name)),
                ("task".to_string(), json!(prepared.task)),
            ]),
            metadata: HashMap::from([
                ("skill".to_string(), prepared.skill_name.clone()),
                ("reason".to_string(), "startup".to_string()),
            ]),
        },
        Box::new(|_, _| Box::pin(async { Ok(String::new()) })),
    )
    .await
    .map(|_| ())
}

/// Go `hasStartableToolSet`.
fn has_startable_tool_set(tool_sets: &[Arc<dyn ToolSet>]) -> bool {
    tool_sets
        .iter()
        .any(|ts| as_::<dyn Startable>(ts).is_some() || as_::<dyn Runnable>(ts).is_some())
}

/// Go `filterAllowedTools`: an empty allow-list imposes no restriction.
pub(crate) fn filter_allowed_tools(tools: Vec<Tool>, allowed: &[String]) -> Vec<Tool> {
    if allowed.is_empty() {
        return tools;
    }
    tools
        .into_iter()
        .filter(|t| tool_name_matches_any(&t.name, allowed))
        .collect()
}

/// Go `toolNameMatchesAny`: each pattern as a `path.Match` glob, falling
/// back to an exact comparison when malformed.
pub(crate) fn tool_name_matches_any(name: &str, patterns: &[String]) -> bool {
    patterns
        .iter()
        .any(|p| p == name || path_match(p, name).unwrap_or(false))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn allowed_tools_match_globs_and_exact_names() {
        let tool = |n: &str| Tool {
            name: n.into(),
            ..Default::default()
        };
        let tools = vec![
            tool("read_file"),
            tool("read_dir"),
            tool("shell"),
            tool("[x"),
        ];
        let allowed = vec!["read_*".to_string(), "[x".to_string()];
        let kept: Vec<_> = filter_allowed_tools(tools.clone(), &allowed)
            .into_iter()
            .map(|t| t.name)
            .collect();
        assert_eq!(
            kept,
            ["read_file", "read_dir", "[x"],
            "malformed pattern falls back to exact"
        );
        assert_eq!(
            filter_allowed_tools(tools, &[]).len(),
            4,
            "empty list keeps all"
        );
    }
}

/// Key path: the model's `run_skill` call runs the fork skill as a pinned
/// sub-session of the caller (skill body as its first message, `run_skill`
/// excluded, free-form answer), and the child's answer is the tool result.
#[cfg(test)]
mod fork_tests {
    use std::sync::Arc;

    use ruagent_core::Context;
    use ruagent_core::chat::MessageRole;
    use ruagent_core::tools::ToolSet;
    use ruagent_tools::builtin::skills::{SkillsToolSet, TOOL_NAME_RUN_SKILL};
    use ruagent_tools::skills::Skill;

    use crate::agent::Agent;
    use crate::runtime::{LocalRuntime, Runtime};
    use crate::session::Session;
    use crate::team::Team;
    use crate::testutil::{FakeProvider, Script, StreamBuilder};

    fn text(c: &str) -> Script {
        Script::Stream(
            StreamBuilder::new()
                .add_content(c)
                .add_stop_with_usage(3, 2),
        )
    }

    fn call(id: &str, name: &str, args: &str) -> Script {
        Script::Stream(
            StreamBuilder::new()
                .add_tool_call_name(id, name)
                .add_tool_call_arguments(id, args)
                .add_tool_call_stop_with_usage(3, 2),
        )
    }

    #[tokio::test]
    async fn run_skill_forks_a_sub_session_and_returns_its_answer() {
        let skills = SkillsToolSet::new(
            vec![Skill {
                name: "summarize".into(),
                description: "Summarize things".into(),
                context: "fork".into(),
                inline_content: "Summarize the task in one line.".into(),
                ..Default::default()
            }],
            "",
        );
        let p = FakeProvider::with_scripts(
            "p/m",
            vec![
                call(
                    "c1",
                    TOOL_NAME_RUN_SKILL,
                    r#"{"name":"summarize","task":"the port"}"#,
                ),
                text("summary: done"),
                text("all good"),
            ],
        );
        let a = Agent::builder("root", "")
            .with_model(p.clone())
            .with_tool_sets([skills as Arc<dyn ToolSet>])
            .build();
        let rt = LocalRuntime::builder(Team::new(vec![a]))
            .with_session_compaction(false)
            .build()
            .unwrap();
        let sess = Session::new().with_user_message("go").shared();
        let mut rx = rt.run_stream(&Context::background(), sess.clone());
        while rx.recv().await.is_some() {}

        let calls = p.calls.lock().unwrap();
        assert_eq!(calls.len(), 3);
        let child_first_user = calls[1]
            .iter()
            .find(|m| m.role == MessageRole::User)
            .map(|m| m.content.clone())
            .unwrap_or_default();
        assert!(
            child_first_user.contains("Summarize the task in one line."),
            "{child_first_user}"
        );
        let child_tools = &p.tools_seen.lock().unwrap()[1];
        assert!(
            !child_tools.iter().any(|t| t.name == TOOL_NAME_RUN_SKILL),
            "run_skill is excluded inside the fork"
        );
        let tool_result = sess
            .read()
            .unwrap()
            .get_all_messages()
            .into_iter()
            .find(|m| m.message.role == MessageRole::Tool)
            .map(|m| m.message.content)
            .unwrap();
        assert!(tool_result.contains("summary: done"), "{tool_result}");
    }
}

/// Key path: skill content must pass the skill_content_guard hooks.
#[cfg(test)]
mod guard_tests {
    use std::sync::Arc;

    use async_trait::async_trait;
    use ruagent_core::Context;
    use ruagent_core::chat::MessageRole;
    use ruagent_core::tools::ToolSet;
    use ruagent_tools::builtin::skills::{SkillsToolSet, TOOL_NAME_READ_SKILL};
    use ruagent_tools::skills::Skill;

    use crate::agent::Agent;
    use crate::runtime::hooks::{self, HookDispatcher, HookResult, Input};
    use crate::runtime::{LocalRuntime, Runtime};
    use crate::session::Session;
    use crate::team::Team;
    use crate::testutil::{FakeProvider, Script, StreamBuilder};

    struct DenySkills;

    #[async_trait]
    impl HookDispatcher for DenySkills {
        fn has(&self, _: &Agent, event: &str) -> bool {
            event == hooks::EVENT_SKILL_CONTENT_GUARD
        }
        async fn dispatch(
            &self,
            _: &Context,
            _: &Agent,
            event: &str,
            input: Input,
        ) -> Option<HookResult> {
            (event == hooks::EVENT_SKILL_CONTENT_GUARD).then(|| {
                assert_eq!(input.skill.as_ref().unwrap().name, "notes");
                HookResult {
                    allowed: false,
                    ..Default::default()
                }
            })
        }
    }

    #[tokio::test]
    async fn rejected_skill_content_is_not_read() {
        let skills = SkillsToolSet::new(
            vec![Skill {
                name: "notes".into(),
                description: "Notes".into(),
                inline_content: "secret playbook".into(),
                ..Default::default()
            }],
            "",
        );
        let p = FakeProvider::with_scripts(
            "p/m",
            vec![
                Script::Stream(
                    StreamBuilder::new()
                        .add_tool_call_name("c1", TOOL_NAME_READ_SKILL)
                        .add_tool_call_arguments("c1", r#"{"name":"notes"}"#)
                        .add_tool_call_stop_with_usage(3, 2),
                ),
                Script::Stream(
                    StreamBuilder::new()
                        .add_content("ok")
                        .add_stop_with_usage(3, 2),
                ),
            ],
        );
        let a = Agent::builder("root", "")
            .with_model(p)
            .with_tool_sets([skills as Arc<dyn ToolSet>])
            .build();
        let rt = LocalRuntime::builder(Team::new(vec![a]))
            .with_session_compaction(false)
            .with_hooks(Arc::new(DenySkills))
            .build()
            .unwrap();
        let sess = Session::new().with_user_message("go").shared();
        let mut rx = rt.run_stream(&Context::background(), sess.clone());
        while rx.recv().await.is_some() {}
        let result = sess
            .read()
            .unwrap()
            .get_all_messages()
            .into_iter()
            .find(|m| m.message.role == MessageRole::Tool)
            .unwrap()
            .message;
        assert!(
            !result.content.contains("secret playbook"),
            "{}",
            result.content
        );
        assert!(
            result.is_error || result.content.contains("rejected"),
            "{}",
            result.content
        );
    }
}
