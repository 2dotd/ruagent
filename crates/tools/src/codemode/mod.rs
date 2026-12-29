//! Port of `pkg/tools/codemode`: exposes toolsets as one
//! `run_tools_with_javascript` tool whose scripts call the tools as async
//! JavaScript functions (boa instead of goja; see `exec`). OTel span
//! attributes (script hash/length/count) are not ported.

mod exec;
mod functions;

use std::any::{Any, TypeId};
use std::sync::Arc;

use async_trait::async_trait;
use ruagent_core::context::Context;
use ruagent_core::tools::{Tool, ToolAnnotations, ToolCallResult, ToolSet};
use ruagent_core::{Error, Result};
use serde::Deserialize;
use serde_json::{json, Value};

use crate::capabilities::{Named, StartReporter, Startable};
use crate::handler::new_runtime_handler;
use crate::start_errors::{PartialStartError, TotalStartError};
use crate::startable::{StartableOpts, StartableToolSet};

pub use exec::{ScriptResult, ToolCallInfo};
pub use functions::{tool_to_typescript, type_name};

/// The code-mode tool name.
pub const TOOL_NAME_RUN_TOOLS_WITH_JAVASCRIPT: &str = "run_tools_with_javascript";

const PROMPT: &str = r#"Run a Javascript script to call MCP tools.
Instead of calling individual MCP tools directly, use this to run a Javascript script that calls as many tools as needed.
This allows you to combine multiple MCP tool calls in a single request, perform conditional logic,
and manipulate the results before returning them.

Instructions:
 - The script has access to the tools/functions listed below as plain javascript functions.
 - Every tool call returns a Promise. Use "await" to get its result; top-level "await" is supported.
 - Run independent tool calls in parallel with "await Promise.all([ToolA(args), ToolB(args)])".
 - Await dependent tool calls sequentially. Tool failures reject their Promises and can be caught with try/catch.
 - The script must return a string result.
 - "console.*" functions can be used to print debug information.
 - It's often encouraged to group multiple tool calls in a single script to reduce the number of LLM interactions.
   And it allows to do conditional logic based on tool calls.

Available tools/functions:

"#;

/// Go `RunToolsWithJavascriptArgs`.
#[derive(Deserialize)]
pub struct RunToolsWithJavascriptArgs {
    pub script: String,
}

/// Go `codeModeTool`.
pub struct CodeModeToolSet {
    managed: Vec<Arc<StartableToolSet>>,
    /// Serializes composite Start and Stop; each child wrapper still owns
    /// its child's lifecycle state.
    lifecycle: tokio::sync::Mutex<()>,
}

/// Go `Wrap`.
pub fn wrap(toolsets: Vec<Arc<dyn ToolSet>>) -> Arc<CodeModeToolSet> {
    Arc::new(CodeModeToolSet {
        managed: toolsets
            .into_iter()
            .map(|t| StartableToolSet::new(t, StartableOpts::default()))
            .collect(),
        lifecycle: tokio::sync::Mutex::new(()),
    })
}

/// Go `isExcludedTool`: host-dispatched tools (no in-process handler) and
/// repeatable/todo tools stay direct so the runtime sees their calls.
fn is_excluded_tool(tool: &Tool) -> bool {
    !tool.runtime_handler.is_empty() || tool.category == "todo" || tool.allow_repeated_calls
}

impl CodeModeToolSet {
    /// Go `availableToolsets`: children whose wrapper says they can
    /// currently contribute tools.
    async fn available(&self) -> Vec<Arc<StartableToolSet>> {
        let mut out = Vec::new();
        for m in &self.managed {
            if m.try_is_available().await {
                out.push(m.clone());
            }
        }
        out
    }

    async fn script_tools(&self, ctx: &Context) -> Result<Vec<Tool>> {
        let mut all = Vec::new();
        for ts in self.available().await {
            all.extend(ts.tools(ctx).await?);
        }
        Ok(all)
    }
}

fn args_schema() -> Value {
    json!({
        "type": "object",
        "properties": {"script": {"type": "string", "description": "Script to execute"}},
        "required": ["script"]
    })
}

fn output_schema() -> Value {
    json!({
        "type": "object",
        "properties": {
            "value": {"type": "string", "description": "The value returned by the script"},
            "stdout": {"type": "string", "description": "The standard output of the console"},
            "stderr": {"type": "string", "description": "The standard error of the console"},
            "tool_calls": {
                "type": "array",
                "description": "The list of tool calls made during script execution, only included on failure",
                "items": {
                    "type": "object",
                    "properties": {
                        "name": {"type": "string", "description": "The name of the tool that was called"},
                        "arguments": {"description": "The arguments passed to the tool"},
                        "result": {"type": "string", "description": "The raw response returned by the tool"},
                        "error": {"type": "string", "description": "The error message, if the tool call failed"}
                    },
                    "required": ["name", "arguments"]
                }
            }
        },
        "required": ["value", "stdout", "stderr"]
    })
}

#[async_trait]
impl ToolSet for CodeModeToolSet {
    async fn tools(&self, ctx: &Context) -> Result<Vec<Tool>> {
        let mut docs = Vec::new();
        let mut excluded = Vec::new();
        for tool in self.script_tools(ctx).await? {
            if is_excluded_tool(&tool) {
                excluded.push(tool);
            } else {
                docs.push(tool_to_typescript(&tool));
            }
        }
        let managed = self.managed.clone();
        let handler = new_runtime_handler(
            args_schema(),
            move |ctx, a: RunToolsWithJavascriptArgs, rt| {
                let managed = managed.clone();
                Box::pin(async move {
                    // Go re-reads the available toolsets on every run.
                    let mut tools = Vec::new();
                    for ts in &managed {
                        if ts.try_is_available().await {
                            tools.extend(ts.tools(ctx).await?);
                        }
                    }
                    let result = exec::run_javascript(ctx, rt, tools, a.script).await;
                    Ok(ToolCallResult::success(exec::marshal(&result)))
                })
            },
        );
        let mut all = vec![Tool {
            name: TOOL_NAME_RUN_TOOLS_WITH_JAVASCRIPT.into(),
            category: "code mode".into(),
            description: format!("{PROMPT}{}", docs.join("\n")),
            parameters: args_schema(),
            output_schema: output_schema(),
            handler: Some(handler),
            annotations: ToolAnnotations {
                title: "Run tools with Javascript".into(),
                ..Default::default()
            },
            ..Default::default()
        }];
        all.extend(excluded);
        Ok(all)
    }

    fn children(&self) -> Vec<Arc<dyn ToolSet>> {
        self.managed
            .iter()
            .map(|m| m.clone() as Arc<dyn ToolSet>)
            .collect()
    }

    fn provide(self: Arc<Self>, cap: TypeId) -> Option<Box<dyn Any + Send + Sync>> {
        crate::provide_caps!(self, cap, dyn Named, dyn Startable, dyn StartReporter, Self)
    }
}

impl Named for CodeModeToolSet {
    /// Loader-created, so no registry `WithName` wrapper.
    fn name(&self) -> String {
        "code_mode".into()
    }
}

#[async_trait]
impl Startable for CodeModeToolSet {
    /// Go `Start`: a failing child does not stop healthy peers.
    async fn start(&self, ctx: &Context) -> Result<()> {
        let _g = self.lifecycle.lock().await;
        let mut errs = Vec::new();
        let mut lost = false;
        for m in &self.managed {
            let was_started = m.try_is_started().await;
            if let Err(e) = m.start(ctx).await {
                let desc = crate::named::describe_toolset(m.inner());
                errs.push(Error::Other(anyhow::anyhow!("{desc}: {e}")));
                if was_started || m.should_report_recovery_failure().await {
                    lost = true;
                }
            }
        }
        if errs.is_empty() {
            Ok(())
        } else if errs.len() == self.managed.len() {
            Err(Error::Other(anyhow::Error::new(TotalStartError::new(errs))))
        } else {
            let mut e = PartialStartError::new(errs);
            e.lost_after_start = lost;
            Err(Error::Other(anyhow::Error::new(e)))
        }
    }

    async fn stop(&self, ctx: &Context) -> Result<()> {
        let _g = self.lifecycle.lock().await;
        let mut errs = Vec::new();
        for m in &self.managed {
            if let Err(e) = m.stop(ctx).await {
                errs.push(e);
            }
        }
        match crate::errors::join(errs) {
            None => Ok(()),
            Some(j) => Err(Error::Other(anyhow::Error::new(j))),
        }
    }
}

#[async_trait]
impl StartReporter for CodeModeToolSet {
    /// Go `IsStarted`: every child wrapper is healthy.
    async fn is_started(&self) -> bool {
        for m in &self.managed {
            if !m.try_is_healthy().await {
                return false;
            }
        }
        true
    }
}

#[cfg(test)]
#[path = "codemode_tests.rs"]
mod tests;
