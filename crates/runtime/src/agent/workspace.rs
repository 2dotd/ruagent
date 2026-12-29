//! Port of docker-agent `pkg/agent/workspace.go`.
//!
//! Deviations:
//! - Go patches `rebuilt.name` + `rebuilt.workingDirFactory` after the factory
//!   returns; Rust `Agent` is immutable once built, so the factory contract is
//!   to construct with the original name and install the factory itself (the
//!   production teamloader factory already builds with the right name).
//! - Go's factory may return `(nil, nil)`; Rust factories return `Result`, so
//!   only the same-agent case of the guard is representable.
//! - The factory is async (`BoxFuture<'static, ...>`) and takes an owned
//!   `Context`: teamloader's toolset creation awaits inside it.

use std::sync::Arc;

use ruagent_core::tools::ToolSet;
use ruagent_core::{Context, Error, Result};

use super::{Agent, Routing};

impl Agent {
    /// Replace an already-built agent's graph links — the Rust counterpart
    /// of Go's `WithSubAgents` + `WithHandoffs` + `WithForceHandoff` +
    /// `WithRouting` opts applied post-build in `Team.ForWorkingDir`
    /// (workspace.go:54-61). Go mutates `*Agent` through pointers, so graph
    /// cycles are free; Rust agents are immutable behind `Arc`, so the links
    /// live behind locks and are replaced in place — a cycle-safe rebind
    /// with no uniqueness or clone-rebuild games.
    ///
    /// `routing` must be a deep copy of the original agent's routing (Go's
    /// `WithRouting` defensively clones `AllowedAgents`, opts.go:200); the
    /// team rebind supplies one via [`Agent::routing`].
    pub(crate) fn relink_workspace_graph(
        self: Arc<Self>,
        subs: Vec<Arc<Agent>>,
        handoffs: Vec<Arc<Agent>>,
        force_handoff: Option<Arc<Agent>>,
        routing: Routing,
    ) {
        // Go's WithSubAgents (opts.go:175) also registers the parent on each
        // child (`subAgent.parents = append(...)`); WithHandoffs and
        // WithForceHandoff leave parents untouched. The Arc receiver gives
        // the Weak the children store — same as `AgentBuilder::build`.
        let me = Arc::downgrade(&self);
        for sub in &subs {
            sub.parents.write().unwrap().push(me.clone());
        }
        *self.sub_agents.write().unwrap() = subs;
        *self.handoffs.write().unwrap() = handoffs;
        *self.force_handoff.write().unwrap() = force_handoff;
        *self.routing.write().unwrap() = routing;
    }
    /// Go `Agent.ForWorkingDir` (workspace.go:13): builds an independent agent
    /// for `dir`, reusing provider clients and snapshotting runtime model and
    /// harness-effort overrides.
    pub async fn for_working_dir(
        self: Arc<Self>,
        ctx: &Context,
        dir: String,
    ) -> Result<Arc<Agent>> {
        if ctx.is_cancelled() {
            return Err(Error::Cancelled);
        }
        let Some(factory) = self.working_dir_factory.as_ref() else {
            return Err(Error::Config(format!(
                "agent {:?} has no working directory factory",
                self.name
            )));
        };
        let rebuilt = factory(ctx.clone(), dir).await.map_err(|e| {
            // Go wraps with %w + ErrorIs; the flattened message keeps the
            // factory's text (established deviation pattern).
            Error::Other(anyhow::anyhow!(
                "agent {:?}: creating workspace: {e}",
                self.name
            ))
        })?;
        if Arc::ptr_eq(&rebuilt, &self) {
            return Err(Error::Config(format!(
                "agent {:?}: working directory factory must return a new agent",
                self.name
            )));
        }
        // Go patches name + factory here; the factory contract covers both
        // (see module deviations). Snapshot runtime overrides: a fresh Arc
        // per agent, shared provider handles (Go slices.Clone).
        if let Some(overrides) = self.model_overrides.read().unwrap().clone() {
            rebuilt.set_model_override(overrides.as_ref().clone());
        }
        if let Some(effort) = self.harness_effort.lock().unwrap().clone() {
            rebuilt.set_harness_effort(effort);
        }
        Ok(rebuilt)
    }

    /// Go `Agent.Dispose` (workspace.go:41): permanently releases all workspace
    /// tools, including never-started resources. Unlike StopToolSets, the
    /// disposed agent must not be reused.
    pub async fn dispose(&self, ctx: &Context) -> Result<()> {
        ruagent_tools::disposal::dispose(ctx, &self.disposable_tool_sets()).await
    }

    /// Go `Agent.DisposableToolSets` (workspace.go:47): both ordinary and
    /// owned lifecycle toolsets. Teams dispose them together so shared
    /// resources are released only once.
    pub fn disposable_tool_sets(&self) -> Vec<Arc<dyn ToolSet>> {
        let toolsets = self.tool_sets();
        let mut out = Vec::with_capacity(toolsets.len() + self.owned_toolsets.len());
        out.extend(toolsets);
        for ts in self.owned_toolsets.iter() {
            out.push(ts.clone());
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use std::any::{Any, TypeId};
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::{Arc, Mutex, OnceLock};

    use async_trait::async_trait;

    use crate::agent::{Agent, WorkingDirFactory};
    use crate::testutil::{FakeProvider, StaticToolSet};
    use ruagent_config::latest::HarnessConfig;
    use ruagent_core::provider::Provider;
    use ruagent_core::tools::{Tool, ToolSet};
    use ruagent_core::{Context, Error, Result};
    use ruagent_tools::capabilities::Closer;
    use ruagent_tools::startable::{StartableOpts, StartableToolSet};

    /// Marker value proving the caller context reaches the factory (Go's
    /// `require.Same(t, t.Context(), ctx)`).
    struct CtxMarker;

    #[tokio::test]
    async fn for_working_dir_requires_factory() {
        let ctx = Context::background();
        let err = Agent::new("root", "")
            .for_working_dir(&ctx, "/tmp/ws".into())
            .await
            .unwrap_err();
        assert!(
            err.to_string().contains("no working directory factory"),
            "got: {err}"
        );
    }

    #[tokio::test]
    async fn for_working_dir_snapshots_runtime_overrides() {
        let model = FakeProvider::new("test/base");
        let override_ = FakeProvider::new("test/override");
        let harness = HarnessConfig {
            r#type: "claude-code".into(),
            effort: "low".into(),
            ..Default::default()
        };
        let dirs: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));

        // Go patches name + factory post-hoc; the Rust factory must install
        // itself (OnceLock holder) and build with the original name.
        let holder: Arc<OnceLock<WorkingDirFactory>> = Arc::new(OnceLock::new());
        let h = holder.clone();
        let d = dirs.clone();
        let m = model.clone();
        let ha = harness.clone();
        let factory: WorkingDirFactory = Arc::new(move |ctx: Context, dir: String| {
            let d = d.clone();
            let m = m.clone();
            let ha = ha.clone();
            let h = h.clone();
            Box::pin(async move {
                assert!(
                    ctx.value::<CtxMarker>().is_some(),
                    "factory did not receive the caller context"
                );
                d.lock().unwrap().push(dir);
                let f = h.get().expect("factory installed before use").clone();
                Ok(Agent::builder("root", "")
                    .with_model(m)
                    .with_harness(Some(ha))
                    .with_working_dir_factory(f)
                    .build())
            })
        });
        // `.unwrap()` would need `Debug` on the factory type; `is_ok` suffices.
        assert!(
            holder.set(factory.clone()).is_ok(),
            "factory holder accepts exactly one installation"
        );

        let model_dyn: Arc<dyn Provider> = model.clone();
        let override_dyn: Arc<dyn Provider> = override_.clone();
        let original = Agent::builder("root", "")
            .with_model(model.clone())
            .with_harness(Some(harness))
            .with_working_dir_factory(factory)
            .build();
        original.set_model_override(vec![override_dyn.clone()]);
        original.set_harness_effort("high".into());

        let ctx = Context::background().with_value(CtxMarker);
        let rebuilt = original
            .clone()
            .for_working_dir(&ctx, "workspace".into())
            .await
            .unwrap();
        assert!(!Arc::ptr_eq(&rebuilt, &original));
        assert_eq!(original.name(), rebuilt.name());
        // Single-entry pools make Go's assert.Same deterministic.
        assert!(Arc::ptr_eq(&rebuilt.model().unwrap(), &override_dyn));
        assert_eq!(rebuilt.harness().unwrap().effort, "high");
        rebuilt.set_model_override(vec![]);
        rebuilt.set_harness_effort("max".into());
        assert!(Arc::ptr_eq(&rebuilt.model().unwrap(), &model_dyn));
        assert!(Arc::ptr_eq(&original.model().unwrap(), &override_dyn));
        assert_eq!(original.harness().unwrap().effort, "high");
        let nested = rebuilt
            .for_working_dir(&ctx, "nested".into())
            .await
            .unwrap();
        assert!(Arc::ptr_eq(&nested.model().unwrap(), &model_dyn));
        assert_eq!(nested.harness().unwrap().effort, "max");
        assert_eq!(dirs.lock().unwrap().as_slice(), ["workspace", "nested"]);
    }

    #[tokio::test]
    async fn for_working_dir_factory_failures() {
        let ctx = Context::background();
        // Factory error. Go: ErrorIs(failure); Rust flattens into the message.
        let original = Agent::builder("root", "")
            .with_working_dir_factory(Arc::new(|_ctx: Context, _dir: String| {
                Box::pin(async { Err(Error::Config("tool creation failed".into())) })
            }))
            .build();
        let err = original
            .clone()
            .for_working_dir(&ctx, "workspace".into())
            .await
            .unwrap_err();
        let msg = err.to_string();
        assert!(msg.contains("creating workspace"), "got: {msg}");
        assert!(msg.contains("tool creation failed"), "got: {msg}");

        // Go loops over {nil, original}; nil is unrepresentable in Rust —
        // the same-agent case covers the guard. The factory must hand back
        // the receiver itself, so it reads the agent from a OnceLock holder.
        let holder: Arc<OnceLock<Arc<Agent>>> = Arc::new(OnceLock::new());
        let h = holder.clone();
        let returning_self: WorkingDirFactory = Arc::new(move |_ctx: Context, _dir: String| {
            let h = h.clone();
            Box::pin(async move { Ok(h.get().expect("agent installed before use").clone()) })
        });
        let original = Agent::builder("root", "")
            .with_working_dir_factory(returning_self)
            .build();
        assert!(holder.set(original.clone()).is_ok());
        let err = original
            .clone()
            .for_working_dir(&ctx, "workspace".into())
            .await
            .unwrap_err();
        assert!(
            err.to_string().contains("must return a new agent"),
            "got: {err}"
        );

        // Cancelled context. Go: ErrorIs(context.Canceled).
        ctx.cancel.cancel();
        let err = original
            .clone()
            .for_working_dir(&ctx, "workspace".into())
            .await
            .unwrap_err();
        assert!(matches!(err, Error::Cancelled), "got: {err}");
    }

    #[tokio::test]
    async fn tool_opts_clear_working_dir_factory() {
        // Edge extra: Go opts.go clears workingDirFactory in WithToolSets /
        // WithTools / WithOwnedToolSets; a stale factory would rebuild
        // toolsets the caller just replaced.
        let factory: WorkingDirFactory = Arc::new(|_ctx: Context, _dir: String| {
            Box::pin(async { unreachable!("factory must be cleared by toolset options") })
        });
        let ctx = Context::background();

        let a = Agent::builder("root", "")
            .with_working_dir_factory(factory.clone())
            .with_tool_sets([StaticToolSet::new(vec![]) as Arc<dyn ToolSet>])
            .build();
        assert!(a.for_working_dir(&ctx, "d".into()).await.is_err());

        let a = Agent::builder("root", "")
            .with_working_dir_factory(factory.clone())
            .with_tools([Tool::default()])
            .build();
        assert!(a.for_working_dir(&ctx, "d".into()).await.is_err());

        let owned = StartableToolSet::new(StaticToolSet::new(vec![]), StartableOpts::default());
        let a = Agent::builder("root", "")
            .with_working_dir_factory(factory)
            .with_owned_tool_sets([owned])
            .build();
        assert!(a.for_working_dir(&ctx, "d".into()).await.is_err());
    }

    struct ClosingToolSet {
        closed: AtomicBool,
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
            self.closed.store(true, Ordering::SeqCst);
            Ok(())
        }
    }

    #[tokio::test]
    async fn dispose_releases_plain_and_owned_toolsets() {
        // Edge extra: Go workspace.go Dispose delegates to tools.Dispose over
        // Concat(toolsets, ownedToolsets); pinned here through a Closer
        // toolset that records the close.
        let plain = Arc::new(ClosingToolSet {
            closed: AtomicBool::new(false),
        });
        let owned_inner = Arc::new(ClosingToolSet {
            closed: AtomicBool::new(false),
        });
        let owned = StartableToolSet::new(owned_inner.clone(), StartableOpts::default());
        let plain_dyn: Arc<dyn ToolSet> = plain.clone();
        let owned_dyn: Arc<dyn ToolSet> = owned.clone();
        let a = Agent::builder("root", "")
            .with_tool_sets([plain_dyn.clone()])
            .with_owned_tool_sets([owned])
            .build();
        let sets = a.disposable_tool_sets();
        assert_eq!(sets.len(), 2);
        // Go `WithToolSets` puts the plain toolset behind a lifecycle owner.
        let inner = sets[0].unwrap_toolset().expect("lifecycle owner");
        assert!(Arc::ptr_eq(&inner, &plain_dyn));
        assert!(Arc::ptr_eq(&sets[1], &owned_dyn));
        a.dispose(&Context::background()).await.unwrap();
        assert!(plain.closed.load(Ordering::SeqCst));
        assert!(owned_inner.closed.load(Ordering::SeqCst));
    }
}
