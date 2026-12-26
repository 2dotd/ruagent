//! Port of docker-agent `pkg/team/workspace.go`.
//!
//! Deviations:
//! - `ForWorkingDir` (graph rebuild + link rebind) stays blocked: it needs
//!   the rebuilt sub-agent graph rebind plus a disposal registry, and is not
//!   on mgr-a's consumer list.
//! - Go dedupes visited agents with `map[*agent.Agent]bool`; Rust dedupes by
//!   `Arc` address. Go's private `linkedAgents` field is only populated by
//!   `ForWorkingDir`'s rebind, so the Rust team (always empty there) has no
//!   counterpart field.
//! - Go's `ForceHandoff()` may return nil (skipped); Rust models it as
//!   `Option<Arc<Agent>>`.

use std::collections::HashSet;
use std::sync::Arc;

use ruagent_core::tools::ToolSet;
use ruagent_core::{Context, Result};

use crate::agent::Agent;

use super::Team;

impl Team {
    /// Go `Team.Dispose` (workspace.go:80): permanently releases the whole
    /// agent graph's workspace tools, deduping shared agents so shared
    /// resources are released only once. The disposed team must not be
    /// reused.
    pub async fn dispose(&self, ctx: &Context) -> Result<()> {
        // Go BFS-appends each visited agent's SubAgents, Handoffs and
        // ForceHandoff onto the worklist; a nil ForceHandoff (None here) is
        // skipped by Go's `a == nil` guard.
        let mut agents: Vec<Arc<Agent>> = self.agents.clone();
        let mut seen: HashSet<usize> = HashSet::new();
        let mut toolsets: Vec<Arc<dyn ToolSet>> = Vec::new();
        let mut i = 0;
        while i < agents.len() {
            let a = agents[i].clone();
            i += 1;
            if !seen.insert(Arc::as_ptr(&a) as usize) {
                continue;
            }
            toolsets.extend(a.disposable_tool_sets());
            agents.extend(a.sub_agents().iter().cloned());
            agents.extend(a.handoffs().iter().cloned());
            if let Some(fh) = a.force_handoff() {
                agents.push(fh);
            }
        }
        ruagent_tools::disposal::dispose(ctx, &toolsets).await
    }
}

#[cfg(test)]
mod tests {
    use std::any::{Any, TypeId};
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Arc;

    use async_trait::async_trait;

    use crate::agent::Agent;
    use crate::team::Team;
    use ruagent_core::tools::{Tool, ToolSet};
    use ruagent_core::{Context, Result};
    use ruagent_tools::capabilities::Closer;
    use ruagent_tools::startable::{StartableOpts, StartableToolSet};

    /// ToolSet recording close counts (a counter, not a flag, so the
    /// dedupe assertion can pin "exactly once").
    struct ClosingToolSet {
        closes: AtomicUsize,
    }

    #[async_trait]
    impl ToolSet for ClosingToolSet {
        async fn tools(&self, _ctx: &Context) -> Result<Vec<Tool>> {
            Ok(Vec::new())
        }
        fn provide(self: Arc<Self>, cap: TypeId) -> Option<Box<dyn Any + Send + Sync>> {
            ruagent_tools::provide_caps!(self, cap, dyn Closer)
        }
    }

    #[async_trait]
    impl Closer for ClosingToolSet {
        async fn close(&self) -> Result<()> {
            self.closes.fetch_add(1, Ordering::SeqCst);
            Ok(())
        }
    }

    #[tokio::test]
    async fn dispose_dedupes_shared_agents_and_expands_graph() {
        // Edge extra (Dispose has no dedicated Go test — workspace_test.go
        // only exercises it through ForWorkingDir's failure cleanup): pins
        // the BFS expansion over SubAgents/Handoffs/ForceHandoff and the
        // seen-set dedupe. The child is reachable via both sub_agents and
        // handoffs; the force-handoff target carries an owned (Startable)
        // toolset.
        let ctx = Context::background();
        Team::default().dispose(&ctx).await.unwrap(); // empty team: no-op.

        let root_ts = Arc::new(ClosingToolSet {
            closes: AtomicUsize::new(0),
        });
        let child_ts = Arc::new(ClosingToolSet {
            closes: AtomicUsize::new(0),
        });
        let fh_ts = Arc::new(ClosingToolSet {
            closes: AtomicUsize::new(0),
        });

        let child = Agent::builder("child", "")
            .with_tool_sets([child_ts.clone() as Arc<dyn ToolSet>])
            .build();
        let fh = Agent::builder("fh", "")
            .with_owned_tool_sets([StartableToolSet::new(
                fh_ts.clone(),
                StartableOpts::default(),
            )])
            .build();
        let root = Agent::builder("root", "")
            .with_tool_sets([root_ts.clone() as Arc<dyn ToolSet>])
            .with_sub_agents([child.clone()])
            .with_handoffs([child])
            .with_force_handoff(fh)
            .build();
        let team = Team::new(vec![root]);

        team.dispose(&ctx).await.unwrap();
        assert_eq!(root_ts.closes.load(Ordering::SeqCst), 1);
        assert_eq!(
            child_ts.closes.load(Ordering::SeqCst),
            1,
            "shared child closes exactly once"
        );
        assert_eq!(fh_ts.closes.load(Ordering::SeqCst), 1);
    }
}
