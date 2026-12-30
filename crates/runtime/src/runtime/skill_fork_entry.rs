//! Go `LocalRuntime.RunSkillFork` (pkg/runtime/skill_runner.go): the
//! slash-command entry point for `context: fork` skills, outside any tool
//! call.
//!
//! Go passes a nil tool runtime so `confirmForkStartup` is skipped (no tool
//! call exists to own an approval prompt) and wraps the agent in
//! `skillRuntime` for skill-content hooks. Rust's `run_skill_fork` takes a
//! non-optional `&dyn ToolRuntime`, so [`StandaloneSkillRuntime`] stands in:
//! its `confirm_and_run` runs the (no-op) action directly, matching Go's
//! skip, and its skill-content checks are the agent's `skillRuntime` ones.

use async_trait::async_trait;
use ruagent_core::tools::{ConfirmedExec, ConfirmedRun, ToolCallResult, ToolRuntime};
use ruagent_core::{Context, Result};
use ruagent_tools::builtin::skills::RunSkillArgs;

use super::event::EventSink;
use super::local::LocalRuntime;
use crate::session::SharedSession;

/// Tool runtime for standalone fork launches (Go's nil `rt`).
struct StandaloneSkillRuntime(super::skill_content::SkillRuntime);

#[async_trait]
impl ToolRuntime for StandaloneSkillRuntime {
    async fn check_skill_content(
        &self,
        ctx: &Context,
        content: ruagent_core::tools::SkillContent,
    ) -> Result<()> {
        self.0.check_skill_content(ctx, content).await
    }

    async fn confirm_and_run(
        &self,
        ctx: &Context,
        run: ConfirmedRun,
        exec: ConfirmedExec,
    ) -> Result<String> {
        exec(ctx.clone(), run).await
    }
}

impl LocalRuntime {
    /// Go `RunSkillFork`: runs the skill as an isolated sub-session of the
    /// agent `sess`'s next request starts on, forwarding its events.
    pub async fn run_skill_fork_standalone(
        &self,
        ctx: &Context,
        sess: &SharedSession,
        args: RunSkillArgs,
        events: &EventSink,
    ) -> Result<ToolCallResult> {
        let caller = self.resolve_session_agent(sess);
        let rt = StandaloneSkillRuntime(super::skill_content::SkillRuntime {
            hooks: self.inner.hooks.clone(),
            agent: caller.clone(),
            session_id: sess.read().unwrap().id.clone(),
        });
        self.run_skill_fork(ctx, sess, args, events, &rt, &caller)
            .await
    }
}

/// Key path: the slash-command entry runs the fork as a sub-session of the
/// session's agent and returns the child's answer, emitting its events.
#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use ruagent_core::Context;
    use ruagent_core::tools::ToolSet;
    use ruagent_tools::builtin::skills::{RunSkillArgs, SkillsToolSet};
    use ruagent_tools::skills::Skill;

    use crate::agent::Agent;
    use crate::runtime::{EventSink, LocalRuntime, Runtime};
    use crate::session::Session;
    use crate::team::Team;
    use crate::testutil::{FakeProvider, Script, StreamBuilder};

    #[tokio::test]
    async fn standalone_fork_returns_child_answer() {
        let skills = SkillsToolSet::new(
            vec![Skill {
                name: "summarize".into(),
                context: "fork".into(),
                inline_content: "Summarize the task in one line.".into(),
                ..Default::default()
            }],
            "",
        );
        let p = FakeProvider::with_scripts(
            "p/m",
            vec![Script::Stream(
                StreamBuilder::new()
                    .add_content("summary: done")
                    .add_stop_with_usage(3, 2),
            )],
        );
        let a = Agent::builder("root", "")
            .with_model(p.clone())
            .with_tool_sets([skills as Arc<dyn ToolSet>])
            .build();
        let rt = LocalRuntime::builder(Team::new(vec![a]))
            .with_session_compaction(false)
            .build()
            .unwrap();
        let sess = Session::new().shared();
        let (sink, mut rx) = EventSink::channel();
        let result = rt
            .run_skill_fork_for_session(
                &Context::background(),
                &sess,
                RunSkillArgs {
                    name: "summarize".into(),
                    task: "the port".into(),
                },
                &sink,
            )
            .await
            .unwrap();
        drop(sink);
        assert!(!result.is_error, "{}", result.output);
        assert!(result.output.contains("summary: done"), "{}", result.output);
        let mut events = 0;
        while rx.recv().await.is_some() {
            events += 1;
        }
        assert!(events > 0, "fork events are forwarded");

        let missing = rt
            .run_skill_fork_for_session(
                &Context::background(),
                &sess,
                RunSkillArgs {
                    name: "nope".into(),
                    task: String::new(),
                },
                &EventSink::channel().0,
            )
            .await;
        assert!(
            missing.map(|r| r.is_error).unwrap_or(true),
            "unknown skills fail"
        );
    }
}
