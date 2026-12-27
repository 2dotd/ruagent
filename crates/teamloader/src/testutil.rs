//! Shared test doubles for the teamloader wrapper tests (cfg(test) only).
//!
//! Go `mockToolSet` / `instructableToolSet` from `filter_test.go`, reused by
//! `readonly_test.go`, `instructions_test.go` and `model_override_test.go`.

use std::any::{Any, TypeId};
use std::sync::Arc;

use async_trait::async_trait;
use ruagent_core::context::Context;
use ruagent_core::tools::{Tool, ToolSet};
use ruagent_core::{Error, Result};
use ruagent_mcp::creator::{create_tool_set, CreateOpts};
use ruagent_mcp::gateway::ServerSpecResolver;
use ruagent_tools::builtin::backgroundjobs::BackgroundJobsToolSet;
use ruagent_tools::builtin::shell::ShellToolSet;
use ruagent_tools::capabilities::Instructable;

use crate::registry::ToolsetCreator;

/// Closure type behind [`MockToolSet::tools_func`].
pub type ToolsFn = Arc<dyn Fn(&Context) -> Result<Vec<Tool>> + Send + Sync>;

/// Go `mockToolSet`: a toolset whose `Tools` comes from a closure; with no
/// closure it lists nothing (like the Go zero value).
pub struct MockToolSet {
    pub tools_func: Option<ToolsFn>,
}

impl Clone for MockToolSet {
    fn clone(&self) -> Self {
        Self {
            tools_func: self.tools_func.clone(),
        }
    }
}

impl MockToolSet {
    pub fn with_func(f: impl Fn(&Context) -> Result<Vec<Tool>> + Send + Sync + 'static) -> Self {
        Self {
            tools_func: Some(Arc::new(f)),
        }
    }

    pub fn with_tools(tools: Vec<Tool>) -> Self {
        // Clone per call: the closure is `Fn`, and callers may list twice
        // (e.g. the model-override no-mutation test).
        Self::with_func(move |_| Ok(tools.clone()))
    }
}

#[async_trait]
impl ToolSet for MockToolSet {
    async fn tools(&self, ctx: &Context) -> Result<Vec<Tool>> {
        match &self.tools_func {
            Some(f) => f(ctx),
            None => Ok(Vec::new()),
        }
    }
}

/// Go `instructableToolSet`: a [`MockToolSet`] that also carries instructions.
pub struct InstructableToolSet {
    pub mock: MockToolSet,
    pub instructions: String,
}

impl Instructable for InstructableToolSet {
    fn instructions(&self) -> String {
        self.instructions.clone()
    }
}

#[async_trait]
impl ToolSet for InstructableToolSet {
    async fn tools(&self, ctx: &Context) -> Result<Vec<Tool>> {
        self.mock.tools(ctx).await
    }
    fn provide(self: Arc<Self>, cap: TypeId) -> Option<Box<dyn Any + Send + Sync>> {
        ruagent_tools::provide_caps!(self, cap, dyn Instructable, Self)
    }
}

/// Go `readOnlyTool`.
pub fn read_only_tool(name: &str, read_only: bool) -> Tool {
    Tool {
        name: name.into(),
        annotations: ruagent_core::tools::ToolAnnotations {
            read_only_hint: Some(read_only),
            ..Default::default()
        },
        ..Default::default()
    }
}

/// Go `tool` helper.
pub fn tool(name: &str) -> Tool {
    Tool {
        name: name.into(),
        ..Default::default()
    }
}

/// Go `toolNames` (readonly_integration_test.go:16): the names of the tools
/// exposed by `ts`.
pub async fn tool_names(ts: &Arc<dyn ToolSet>) -> Vec<String> {
    let all = ts
        .tools(&Context::background())
        .await
        .expect("toolset lists tools");
    all.iter().map(|t| t.name.clone()).collect()
}

/// Go `allToolNames` (merge_test.go:82): tool names across several toolsets.
pub async fn all_tool_names(sets: &[Arc<dyn ToolSet>]) -> Vec<String> {
    let mut names = Vec::new();
    for s in sets {
        names.extend(tool_names(s).await);
    }
    names
}

/// Go `shell.Creator` (builtin/shell/creator.go:15): the YAML declaration
/// plus the runtime config's working dir and env provider build the set.
/// Shared by the registry tests (`TestCreateShellTool`) and the loader tests
/// (`TestGetToolsForAgent_*` readonly wiring).
pub fn shell_creator() -> ToolsetCreator {
    Arc::new(|ctx, toolset, _parent_dir, run_config, _agent_name| {
        // The boxed future is 'static, so it owns clones of the borrowed
        // inputs instead of referencing them.
        let ctx = ctx.clone();
        let toolset = toolset.clone();
        let working_dir = run_config.working_dir.clone();
        let env = run_config.env_provider();
        Box::pin(async move {
            match ShellToolSet::create(&ctx, &toolset, &working_dir, env.as_ref()).await {
                Ok(ts) => Ok(ts as Arc<dyn ToolSet>),
                Err(e) => Err(Error::Other(anyhow::anyhow!(e))),
            }
        })
    })
}

/// Go `testToolsetRegistry`'s `"background_jobs"` entry (registry_test.go:28):
/// wraps `backgroundjobs.CreateToolSet` (`ruagent_tools::builtin::backgroundjobs`).
/// Shared by the registry tests (`TestCreateBackgroundJobsTool`) and the
/// loader's readonly tests. Creation only resolves the shell and expands the
/// env: no process is spawned.
pub fn background_jobs_creator() -> ToolsetCreator {
    Arc::new(|ctx, toolset, _parent_dir, run_config, _agent_name| {
        // The boxed future is 'static, so it owns clones of the borrowed inputs.
        let ctx = ctx.clone();
        let toolset = toolset.clone();
        let working_dir = run_config.working_dir.clone();
        let env = run_config.env_provider();
        Box::pin(async move {
            match BackgroundJobsToolSet::create(&ctx, &toolset, &working_dir, env.as_ref()).await {
                Ok(ts) => Ok(ts as Arc<dyn ToolSet>),
                Err(e) => Err(Error::Other(anyhow::anyhow!(e))),
            }
        })
    })
}

/// Go `testToolsetRegistry`'s `"mcp"` entry (registry_test.go:31): wraps
/// `mcptool.CreateToolSet` (`ruagent_mcp::creator::create_tool_set`).
/// Deviation: Go's creator reads the `docker:` catalog from the context
/// (`gateway.WithLoader` seeded by `catalogContext`); the Rust creator takes
/// it as an explicit `CreateOpts.gateway`, so the adapter threads the catalog
/// in instead — `None` matches Go's no-loader context (a `ref` toolset then
/// fails with "catalog is not available"). No subprocess is spawned and no
/// network contacted at creation: the stdio and remote clients are lazy.
/// Shared by the registry tests (`TestCreateMCPTool_*`).
pub fn mcp_creator(gateway: Option<Arc<dyn ServerSpecResolver>>) -> ToolsetCreator {
    Arc::new(move |ctx, toolset, _parent_dir, run_config, _agent_name| {
        // The boxed future is 'static, so it owns clones of the borrowed inputs.
        let ctx = ctx.clone();
        let toolset = toolset.clone();
        let working_dir = run_config.working_dir.clone();
        let env = run_config.env_provider();
        let gateway = gateway.clone();
        Box::pin(async move {
            let opts = CreateOpts {
                working_dir,
                env,
                gateway,
            };
            match create_tool_set(&ctx, &toolset, &opts).await {
                Ok(ts) => Ok(ts),
                Err(e) => Err(Error::Other(anyhow::anyhow!(e))),
            }
        })
    })
}
