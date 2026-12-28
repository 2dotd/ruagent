//! Port of docker-agent `pkg/team/workspace.go`.
//!
//! Deviations:
//! - Go dedupes visited agents with `map[*agent.Agent]bool`; Rust dedupes by
//!   `Arc` address.
//! - Go's `ForceHandoff()` may return nil (skipped); Rust models it as
//!   `Option<Arc<Agent>>`.
//! - Graph rebind goes through [`Agent::relink_workspace_graph`] (in-place
//!   `RwLock` rebind) instead of Go's post-build pointer-mutation opts.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::time::Duration;

use ruagent_core::tools::ToolSet;
use ruagent_core::{Context, Error, Result};

use crate::agent::Agent;

use super::Team;

fn ptr(agent: &Arc<Agent>) -> usize {
    Arc::as_ptr(agent) as usize
}

impl Team {
    /// Go `Team.ForWorkingDir` (workspace.go:14): rebuild the whole agent
    /// graph before reconnecting its links. A failed rebuild never returns a
    /// partially isolated team: the defer disposes whatever was built under a
    /// 5-second budget on a context detached from the caller's cancellation,
    /// joined into the error.
    pub async fn for_working_dir(&self, ctx: &Context, dir: String) -> Result<Team> {
        let mut built: Vec<Arc<Agent>> = Vec::new();
        let outcome = async {
            // Imported agents can link to agents not listed as members of
            // this team: the worklist grows with every visited agent's
            // SubAgents, Handoffs and ForceHandoff.
            let mut originals: Vec<Arc<Agent>> = self.agents.clone();
            let mut copies: HashMap<usize, Arc<Agent>> = HashMap::new();
            let mut sources: Vec<Arc<Agent>> = Vec::new();

            let mut i = 0;
            while i < originals.len() {
                let original = originals[i].clone();
                i += 1;
                if copies.contains_key(&ptr(&original)) {
                    continue;
                }
                let rebuilt = original.clone().for_working_dir(ctx, dir.clone()).await?;
                copies.insert(ptr(&original), rebuilt.clone());
                built.push(rebuilt);
                sources.push(original.clone());
                originals.extend(original.sub_agents().iter().cloned());
                originals.extend(original.handoffs().iter().cloned());
                if let Some(target) = original.force_handoff() {
                    originals.push(target);
                }
            }

            // Reconnect the links through the copies, in build order. Every
            // linked agent was built by the BFS above, so the copies lookup
            // cannot miss.
            for original in &sources {
                let rebuilt = copies[&ptr(original)].clone();
                let copy_of = |a: &Arc<Agent>| copies[&ptr(a)].clone();
                let subs: Vec<Arc<Agent>> = original.sub_agents().iter().map(&copy_of).collect();
                let handoffs: Vec<Arc<Agent>> = original.handoffs().iter().map(&copy_of).collect();
                let force_handoff = original
                    .force_handoff()
                    .and_then(|t| copies.get(&ptr(&t)).cloned());
                rebuilt.relink_workspace_graph(subs, handoffs, force_handoff, original.routing());
            }

            let members: Vec<Arc<Agent>> = self
                .agents
                .iter()
                .map(|a| copies[&ptr(a)].clone())
                .collect();
            if ctx.is_cancelled() {
                // Go checks `ctx.Err()` after the rebind; the token-only
                // Context has no deadline, so the cause is always
                // cancellation.
                return Err(Error::Other(anyhow::anyhow!(
                    "creating workspace team: cancelled"
                )));
            }

            let mut team = Team::new(members)
                .with_runtime_safety(self.runtime_safety.clone())
                // Go workspace.go:74: `WithEvaluators(t.evaluators)` carries
                // the team scope into the workspace copy.
                .with_evaluators(Some(self.evaluators.clone()));
            if let Some(checker) = &self.permissions {
                team = team.with_permissions(checker.clone());
            }
            if !self.agent_configs.is_empty() {
                team = team.with_agent_configs(self.agent_configs.clone());
            }
            // Non-member sources become linked agents (Go workspace.go:71).
            let member_ptrs: HashSet<usize> = self.agents.iter().map(ptr).collect();
            team.linked_agents = sources
                .iter()
                .filter(|s| !member_ptrs.contains(&ptr(s)))
                .map(|s| copies[&ptr(s)].clone())
                .collect();
            Ok(team)
        }
        .await;

        match outcome {
            Ok(team) => Ok(team),
            Err(err) => {
                // Go defer (workspace.go:22-28): `errors.Join(err,
                // New(WithAgents(built...)).Dispose(cleanupCtx))` under
                // `context.WithTimeout(context.WithoutCancel(ctx), 5s)`.
                let cleanup_ctx = ctx.without_cancel();
                let cleanup = tokio::time::timeout(
                    Duration::from_secs(5),
                    Team::new(built).dispose(&cleanup_ctx),
                )
                .await;
                let mut causes = vec![err];
                match cleanup {
                    Ok(Ok(())) => {}
                    Ok(Err(e)) => causes.push(e),
                    Err(_elapsed) => causes.push(ruagent_tools::errors::deadline_exceeded()),
                }
                Err(Error::Other(anyhow::anyhow!(ruagent_tools::errors::join(
                    causes
                )
                .expect("causes is non-empty"))))
            }
        }
    }

    /// Go `Team.Dispose` (workspace.go:80): permanently releases the whole
    /// agent graph's workspace tools — members and linked agents — deduping
    /// shared agents so shared resources are released only once. The disposed
    /// team must not be reused.
    pub async fn dispose(&self, ctx: &Context) -> Result<()> {
        // Go BFS-appends each visited agent's SubAgents, Handoffs and
        // ForceHandoff onto the worklist; a nil ForceHandoff (None here) is
        // skipped by Go's `a == nil` guard.
        let mut agents: Vec<Arc<Agent>> = self
            .agents
            .iter()
            .chain(self.linked_agents.iter())
            .cloned()
            .collect();
        let mut seen: HashSet<usize> = HashSet::new();
        let mut toolsets: Vec<Arc<dyn ToolSet>> = Vec::new();
        let mut i = 0;
        while i < agents.len() {
            let a = agents[i].clone();
            i += 1;
            if !seen.insert(ptr(&a)) {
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
    use ruagent_core::{Context, Error, Result};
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

    use std::collections::HashMap;
    use std::sync::{Mutex, OnceLock};

    use super::super::tests::StopRecording;
    use crate::agent::{Routing, WorkingDirFactory};
    use ruagent_config::latest::{AgentConfig, SafetyMode};
    use ruagent_core::tools::as_cap;
    use ruagent_tools::permissions::Checker;

    /// Go `TestForWorkingDirRebindsGraph` (workspace_test.go:18). Skips the
    /// evaluator half (`pkg/evaluator` not ported; `Team` has no evaluators).
    /// Go builds bare agents then applies graph opts post-hoc (opts mutate
    /// `*Agent` through pointers); Rust agents are immutable, so the fixture
    /// replays those opts via `relink_workspace_graph` — the Rust counterpart
    /// of the post-build opts — and the factories self-install through a
    /// OnceLock holder so rebuilt agents stay rebindable (nested call).
    #[tokio::test]
    async fn for_working_dir_rebinds_graph() {
        let ctx = Context::background();
        let calls: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));

        let mk = |name: &'static str| -> Arc<Agent> {
            let holder: Arc<OnceLock<WorkingDirFactory>> = Arc::new(OnceLock::new());
            let c = calls.clone();
            let h = holder.clone();
            let factory: WorkingDirFactory = Arc::new(move |_ctx: Context, dir: String| {
                let c = c.clone();
                let h = h.clone();
                Box::pin(async move {
                    c.lock().unwrap().push(format!("{name}:{dir}"));
                    let f = h.get().expect("factory installed before use").clone();
                    Ok(Agent::builder(name, "").with_working_dir_factory(f).build())
                })
            });
            assert!(holder.set(factory.clone()).is_ok());
            Agent::builder(name, "")
                .with_working_dir_factory(factory)
                .build()
        };
        let root = mk("root");
        let worker = mk("worker");
        let target = mk("target");
        let imported = mk("imported-child");

        // Go: WithSubAgents(worker, imported)(root); WithSubAgents(worker)(target);
        // WithHandoffs(target)(worker); WithForceHandoff(root)(target);
        // WithRouting(...)(root).
        root.clone().relink_workspace_graph(
            vec![worker.clone(), imported.clone()],
            vec![],
            None,
            Routing {
                allowed_agents: vec!["worker".into(), "target".into()],
                default_agent: "worker".into(),
            },
        );
        target.clone().relink_workspace_graph(
            vec![worker.clone()],
            vec![],
            Some(root.clone()),
            Routing::default(),
        );
        worker.clone().relink_workspace_graph(
            vec![],
            vec![target.clone()],
            None,
            Routing::default(),
        );

        let checker = Checker::from_rules(vec!["*".to_string()], vec![], vec![]);
        let cfg = AgentConfig {
            name: "root".into(),
            instruction: "original config".into(),
            ..Default::default()
        };
        let original = Team::new(vec![root.clone(), worker.clone(), target.clone()])
            .with_permissions(checker.clone())
            .with_agent_configs(HashMap::from([("root".to_string(), cfg.clone())]))
            .with_runtime_safety(SafetyMode::new(SafetyMode::STRICT));

        let rebuilt = original
            .for_working_dir(&ctx, "workspace".into())
            .await
            .unwrap();
        assert_eq!(original.agent_names(), rebuilt.agent_names());
        let r = rebuilt.agent("root").unwrap();
        let w = rebuilt.agent("worker").unwrap();
        let h = rebuilt.agent("target").unwrap();
        assert!(!Arc::ptr_eq(&root, &r));
        assert!(!Arc::ptr_eq(&worker, &w));
        assert!(!Arc::ptr_eq(&target, &h));
        let r_subs = r.sub_agents();
        assert_eq!(r_subs.len(), 2);
        assert!(Arc::ptr_eq(&w, &r_subs[0]));
        assert!(!Arc::ptr_eq(&imported, &r_subs[1]));
        // Go compares the parents slice by pointer identity; Rust compares
        // Arc addresses in the same order.
        let w_parents: Vec<usize> = w
            .parents()
            .iter()
            .map(|a| Arc::as_ptr(a) as usize)
            .collect();
        assert_eq!(
            w_parents,
            vec![Arc::as_ptr(&r) as usize, Arc::as_ptr(&h) as usize]
        );
        let w_handoffs: Vec<usize> = w
            .handoffs()
            .iter()
            .map(|a| Arc::as_ptr(a) as usize)
            .collect();
        assert_eq!(w_handoffs, vec![Arc::as_ptr(&h) as usize]);
        assert!(Arc::ptr_eq(&r, &h.force_handoff().unwrap()));
        // Go mutates the rebuilt routing in place and asserts the original is
        // untouched; the Rust `routing()` getter clones the vector, so
        // write-through is structurally impossible — value equality is the
        // faithful assertion.
        assert_eq!(r.routing(), root.routing());
        // Go asserts pointer identity on the shared checker; Rust stores a
        // copy (documented deviation), so compare by value.
        assert_eq!(rebuilt.permissions(), Some(&checker));
        assert_eq!(rebuilt.agent_config("root"), Some(&cfg));
        assert_eq!(
            rebuilt.runtime_safety(),
            &SafetyMode::new(SafetyMode::STRICT)
        );
        assert_eq!(
            calls.lock().unwrap().as_slice(),
            [
                "root:workspace",
                "worker:workspace",
                "target:workspace",
                "imported-child:workspace"
            ]
        );
        // The original graph is untouched: worker.parents is still [root, target].
        let orig_parents: Vec<usize> = worker
            .parents()
            .iter()
            .map(|a| Arc::as_ptr(a) as usize)
            .collect();
        assert_eq!(
            orig_parents,
            vec![Arc::as_ptr(&root) as usize, Arc::as_ptr(&target) as usize]
        );

        let nested = rebuilt
            .for_working_dir(&ctx, "nested".into())
            .await
            .unwrap();
        assert_eq!(original.agent_names(), nested.agent_names());
    }

    /// Go `TestForWorkingDirStopsLinkedAgents` (workspace_test.go:78): a
    /// linked (non-member) agent's toolsets stop with the team. Go's
    /// `WithToolSets` wraps in NewStartable; the Rust fixture installs the
    /// Startable owner itself (`Agent::stop_tool_sets` skips plain toolsets).
    #[tokio::test]
    async fn for_working_dir_stops_linked_agents() {
        let ctx = Context::background();
        let stopped = Arc::new(StopRecording {
            stop_err: None,
            stops: AtomicUsize::new(0),
        });

        let child_factory: WorkingDirFactory = Arc::new({
            let stopped = stopped.clone();
            move |_ctx: Context, _dir: String| {
                let stopped = stopped.clone();
                Box::pin(async move {
                    let owner = StartableToolSet::new(
                        stopped as Arc<dyn ToolSet>,
                        StartableOpts::default(),
                    );
                    Ok(Agent::builder("child", "")
                        .with_tool_sets([owner as Arc<dyn ToolSet>])
                        .build())
                })
            }
        });
        let root_factory: WorkingDirFactory = Arc::new(|_ctx: Context, _dir: String| {
            Box::pin(async { Ok(Agent::builder("root", "").build()) })
        });
        let child = Agent::builder("child", "")
            .with_working_dir_factory(child_factory)
            .build();
        let root = Agent::builder("root", "")
            .with_working_dir_factory(root_factory)
            .with_sub_agents([child])
            .build();
        let workspace = Team::new(vec![root])
            .for_working_dir(&ctx, "workspace".into())
            .await
            .unwrap();
        let rebuilt = workspace.default_agent().unwrap();
        let subs = rebuilt.sub_agents();
        assert_eq!(subs.len(), 1);
        // Go starts the child's toolsets through their Startable wrappers.
        for ts in subs[0].disposable_tool_sets() {
            let owner =
                as_cap::<StartableToolSet>(&ts).expect("child toolset carries a Startable owner");
            owner.start(&ctx).await.unwrap();
        }
        workspace.stop_tool_sets(&ctx).await.unwrap();
        assert_eq!(stopped.stops.load(Ordering::SeqCst), 1);
    }

    /// Go `TestForWorkingDirFailsWithoutReturningPartialTeam`
    /// (workspace_test.go:99): a failed rebuild disposes whatever was built
    /// (workspace.go:22 defer) and never returns a partial team. Go's
    /// `ErrorIs` on the factory failure flattens into the joined message.
    #[tokio::test]
    async fn for_working_dir_failure_disposes_built_agents() {
        let ctx = Context::background();
        let stopped = Arc::new(StopRecording {
            stop_err: None,
            stops: AtomicUsize::new(0),
        });

        // First agent's factory starts its owned toolset before returning it.
        let first_factory: WorkingDirFactory = Arc::new({
            let stopped = stopped.clone();
            move |ctx: Context, _dir: String| {
                let stopped = stopped.clone();
                Box::pin(async move {
                    let owner = StartableToolSet::new(
                        stopped as Arc<dyn ToolSet>,
                        StartableOpts::default(),
                    );
                    let a = Agent::builder("first", "")
                        .with_owned_tool_sets([owner])
                        .build();
                    for ts in a.disposable_tool_sets() {
                        let o = as_cap::<StartableToolSet>(&ts)
                            .expect("owned toolset carries a Startable owner");
                        o.start(&ctx).await?;
                    }
                    Ok(a)
                })
            }
        });
        let last_factory: WorkingDirFactory = Arc::new(|_ctx: Context, _dir: String| {
            Box::pin(async { Err(Error::Other(anyhow::anyhow!("cannot isolate"))) })
        });
        let first = Agent::builder("first", "")
            .with_working_dir_factory(first_factory)
            .build();
        let last = Agent::builder("last", "")
            .with_working_dir_factory(last_factory)
            .build();

        let err = Team::new(vec![first, last])
            .for_working_dir(&ctx, "workspace".into())
            .await
            .unwrap_err();
        let msg = err.to_string();
        assert!(msg.contains("cannot isolate"), "{msg}");
        assert_eq!(
            stopped.stops.load(Ordering::SeqCst),
            1,
            "the partially built team's started toolsets are disposed"
        );
    }
}
