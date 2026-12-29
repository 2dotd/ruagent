//! Port of `pkg/tools/builtin/lsp/lsp_multiplexer.go`: one set of `lsp_*`
//! tools routed to the backend whose file types match the call's `file`.

use std::any::{Any, TypeId};
use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use async_trait::async_trait;
use ruagent_core::context::Context;
use ruagent_core::tools::{Tool, ToolCall, ToolCallResult, ToolHandler, ToolRuntime, ToolSet};
use ruagent_core::{Error, Result};
use serde::Deserialize;

use super::{LspToolSet, TOOL_NAME_LSP_WORKSPACE, TOOL_NAME_LSP_WORKSPACE_SYMBOLS};
use crate::capabilities::{get_instructions, Instructable, Kinder, Named, Startable};
use crate::errors::Joined;

/// Go `Backend`: the raw LSP toolset (file-type routing) paired with the
/// possibly wrapped toolset (tool enumeration, so per-toolset filters,
/// instructions and toon wrappers are respected).
#[derive(Clone)]
pub struct Backend {
    pub lsp: Arc<LspToolSet>,
    pub toolset: Arc<dyn ToolSet>,
}

/// Go `lspRouteTarget`.
#[derive(Clone)]
struct RouteTarget {
    lsp: Arc<LspToolSet>,
    handler: Option<Arc<dyn ToolHandler>>,
}

/// Go `Multiplexer`.
pub struct Multiplexer {
    backends: Vec<Backend>,
}

impl Multiplexer {
    /// Go `NewLSPMultiplexer`.
    pub fn new(backends: Vec<Backend>) -> Arc<Self> {
        Arc::new(Self { backends })
    }

    /// Go `Start`: a failure stops the backends already started.
    pub async fn start(&self, ctx: &Context) -> Result<()> {
        for (i, b) in self.backends.iter().enumerate() {
            if let Err(e) = b.lsp.start(ctx).await {
                for started in &self.backends[..i] {
                    let _ = started.lsp.stop(ctx).await;
                }
                return Err(Error::Other(anyhow::anyhow!(
                    "starting LSP backend {:?}: {e}",
                    b.lsp.command()
                )));
            }
        }
        Ok(())
    }

    /// Go `Stop`: stops every backend, joining the failures.
    pub async fn stop(&self, ctx: &Context) -> Result<()> {
        let mut errs = Vec::new();
        for b in &self.backends {
            if let Err(e) = b.lsp.stop(ctx).await {
                errs.push(Error::Other(anyhow::anyhow!(
                    "stopping LSP backend {:?}: {e}",
                    b.lsp.command()
                )));
            }
        }
        match crate::errors::join(errs) {
            Some(j) => Err(Error::Other(anyhow::Error::new(j))),
            None => Ok(()),
        }
    }
}

#[async_trait]
impl Startable for Multiplexer {
    async fn start(&self, ctx: &Context) -> Result<()> {
        Multiplexer::start(self, ctx).await
    }
    async fn stop(&self, ctx: &Context) -> Result<()> {
        Multiplexer::stop(self, ctx).await
    }
}

impl Kinder for Multiplexer {
    fn kind(&self) -> String {
        "LSP".into()
    }
}

/// Go `Name`: backend command basenames, comma-separated.
impl Named for Multiplexer {
    fn name(&self) -> String {
        self.backends
            .iter()
            .map(|b| b.lsp.name())
            .filter(|n| !n.is_empty())
            .collect::<Vec<_>>()
            .join(",")
    }
}

/// Go `Instructions`: identical backend instructions appear once.
impl Instructable for Multiplexer {
    fn instructions(&self) -> String {
        let mut seen = HashSet::new();
        let mut parts = Vec::new();
        for b in &self.backends {
            let instr = get_instructions(&b.toolset);
            if !instr.is_empty() && seen.insert(instr.clone()) {
                parts.push(instr);
            }
        }
        parts.join("\n\n")
    }
}

#[async_trait]
impl ToolSet for Multiplexer {
    /// Go `Tools`: the union of every backend's tools (so one backend's
    /// filter cannot hide another's), first definition wins. Workspace-wide
    /// tools broadcast; the rest route by file.
    async fn tools(&self, ctx: &Context) -> Result<Vec<Tool>> {
        let mut handlers: HashMap<String, Vec<RouteTarget>> = HashMap::new();
        let mut seen: HashMap<String, Tool> = HashMap::new();
        let mut order: Vec<String> = Vec::new();
        for b in &self.backends {
            let tools = b.toolset.tools(ctx).await.map_err(|e| {
                Error::Other(anyhow::anyhow!(
                    "getting tools from LSP backend {:?}: {e}",
                    b.lsp.command()
                ))
            })?;
            for t in tools {
                handlers
                    .entry(t.name.clone())
                    .or_default()
                    .push(RouteTarget {
                        lsp: Arc::clone(&b.lsp),
                        handler: t.handler.clone(),
                    });
                if !seen.contains_key(&t.name) {
                    order.push(t.name.clone());
                    seen.insert(t.name.clone(), t);
                }
            }
        }
        Ok(order
            .into_iter()
            .map(|name| {
                let mut t = seen.remove(&name).expect("tool recorded with its name");
                let targets = handlers.remove(&name).unwrap_or_default();
                let handler: Arc<dyn ToolHandler> =
                    if name == TOOL_NAME_LSP_WORKSPACE || name == TOOL_NAME_LSP_WORKSPACE_SYMBOLS {
                        Arc::new(Broadcast(targets))
                    } else {
                        Arc::new(RouteByFile {
                            targets,
                            schema: t.parameters.clone(),
                        })
                    };
                t.handler = Some(handler);
                t
            })
            .collect())
    }

    fn children(&self) -> Vec<Arc<dyn ToolSet>> {
        self.backends
            .iter()
            .map(|b| Arc::clone(&b.toolset))
            .collect()
    }

    fn provide(self: Arc<Self>, cap: TypeId) -> Option<Box<dyn Any + Send + Sync>> {
        crate::provide_caps!(
            self,
            cap,
            dyn Startable,
            dyn Instructable,
            dyn Kinder,
            dyn Named,
            Self
        )
    }
}

async fn call_target(
    target: &RouteTarget,
    ctx: &Context,
    call: &ToolCall,
    rt: &dyn ToolRuntime,
) -> Result<ToolCallResult> {
    match &target.handler {
        Some(h) => h.call(ctx, call, rt).await,
        None => Err(Error::Other(anyhow::anyhow!(
            "tool {} has no handler",
            call.function.name
        ))),
    }
}

/// Go `routeByFile`.
struct RouteByFile {
    targets: Vec<RouteTarget>,
    schema: serde_json::Value,
}

#[async_trait]
impl ToolHandler for RouteByFile {
    async fn call(
        &self,
        ctx: &Context,
        call: &ToolCall,
        rt: &dyn ToolRuntime,
    ) -> Result<ToolCallResult> {
        #[derive(Deserialize, Default)]
        #[serde(default)]
        struct FileOnly {
            file: String,
        }
        let args: FileOnly = match crate::handler::unmarshal_tool_arguments(call, &self.schema) {
            Ok(a) => a,
            Err(e) => {
                return Ok(ToolCallResult::error(format!(
                    "failed to parse file argument: {e}"
                )))
            }
        };
        if args.file.is_empty() {
            return Ok(ToolCallResult::error("file argument is required"));
        }
        for t in &self.targets {
            if t.lsp.handles_file(&args.file) {
                return call_target(t, ctx, call, rt).await;
            }
        }
        Ok(ToolCallResult::error(format!(
            "no LSP server configured for file: {}",
            args.file
        )))
    }
}

/// Go `broadcastLSP`: best effort across backends; failures are collected,
/// not fatal, unless no backend produced anything.
struct Broadcast(Vec<RouteTarget>);

#[async_trait]
impl ToolHandler for Broadcast {
    async fn call(
        &self,
        ctx: &Context,
        call: &ToolCall,
        rt: &dyn ToolRuntime,
    ) -> Result<ToolCallResult> {
        let mut sections = Vec::new();
        let mut errs = Vec::new();
        for t in &self.0 {
            match call_target(t, ctx, call, rt).await {
                Err(e) => errs.push(Error::Other(anyhow::anyhow!(
                    "backend {}: {e}",
                    t.lsp.command()
                ))),
                Ok(r) if r.is_error => {
                    sections.push(format!("[LSP {}] Error: {}", t.lsp.command(), r.output))
                }
                Ok(r) if !r.output.is_empty() => sections.push(r.output),
                Ok(_) => {}
            }
        }
        if sections.is_empty() && !errs.is_empty() {
            return Err(Error::Other(anyhow::Error::new(Joined(errs))));
        }
        if sections.is_empty() {
            return Ok(ToolCallResult::success("No results"));
        }
        Ok(ToolCallResult::success(sections.join("\n---\n")))
    }
}
