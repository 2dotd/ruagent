//! Port of `pkg/tools/builtin/think`. Tool-name constants are frozen API.
//!
//! Deviation from Go: Go type-asserts the runtime to
//! `tools.ScratchpadAppender` and treats everything but `NopRuntime` as
//! scoped. Rust asks [`ToolRuntime::scratchpad`] and
//! [`ToolRuntime::scratchpad_scoped`]; the latter defaults to `false`, so a
//! host that has not wired a scratchpad keeps ephemeral thoughts instead of
//! failing every think call.

use std::any::{Any, TypeId};
use std::sync::Arc;

use async_trait::async_trait;
use ruagent_core::context::Context;
use ruagent_core::tools::{Tool, ToolAnnotations, ToolCallResult, ToolRuntime, ToolSet};
use ruagent_core::Result;
use serde::Deserialize;
use serde_json::{json, Value};

use crate::capabilities::Instructable;
use crate::handler::new_runtime_handler;

/// Go `ToolNameThink`.
pub const TOOL_NAME_THINK: &str = "think";

/// Go `Args`.
#[derive(Deserialize)]
pub struct Args {
    /// Go jsonschema tag: `The thought to think about`.
    pub thought: String,
}

/// Go `tools.MustSchemaFor[Args]()`.
pub fn think_schema() -> Value {
    json!({
        "type": "object",
        "properties": {
            "thought": {"type": "string", "description": "The thought to think about"}
        },
        "required": ["thought"]
    })
}

/// Scratchpad owner key handed to [`ruagent_core::tools::ScratchpadAppender::append_thought`].
/// Nonzero size, like Go's `ToolSet{ _ byte }`, so distinct toolsets have
/// distinct addresses.
pub struct ScratchpadOwner {
    _byte: u8,
}

/// Go `ToolSet`.
pub struct ThinkToolSet {
    owner: Arc<ScratchpadOwner>,
}

impl ThinkToolSet {
    /// Go `New`.
    pub fn new() -> Arc<Self> {
        Arc::new(Self::default())
    }

    /// Go `CreateToolSet` (used by the toolsets registry).
    pub fn create() -> Result<Arc<Self>> {
        Ok(Self::new())
    }

    /// The owner token this toolset hands to the scratchpad appender; a
    /// host maps it back to the toolset (Go keys on the `*ToolSet` itself).
    pub fn scratchpad_owner(&self) -> &ScratchpadOwner {
        &self.owner
    }
}

impl Default for ThinkToolSet {
    fn default() -> Self {
        Self {
            owner: Arc::new(ScratchpadOwner { _byte: 0 }),
        }
    }
}

/// Go `callTool`.
async fn call_tool(
    ctx: &Context,
    owner: &ScratchpadOwner,
    params: Args,
    rt: &dyn ToolRuntime,
) -> Result<ToolCallResult> {
    let thoughts = if let Some(appender) = rt.scratchpad() {
        match appender.append_thought(ctx, owner, &params.thought).await {
            Ok(thoughts) => thoughts,
            Err(e) => return Ok(ToolCallResult::error(e.to_string())),
        }
    } else if rt.scratchpad_scoped() {
        return Ok(ToolCallResult::error(
            "think scratchpad unavailable in this runtime",
        ));
    } else {
        vec![params.thought]
    };
    Ok(ToolCallResult::success(format!(
        "Thoughts:\n{}",
        thoughts.join("\n")
    )))
}

impl Instructable for ThinkToolSet {
    fn instructions(&self) -> String {
        r"## Think Tool

Use the think tool as a scratchpad before acting. Think to:
- Check which rules or policies apply
- Verify you have all required information
- Validate planned actions before executing
- Reason through complex multi-step problems"
            .to_string()
    }
}

#[async_trait]
impl ToolSet for ThinkToolSet {
    async fn tools(&self, _: &Context) -> Result<Vec<Tool>> {
        let owner = Arc::clone(&self.owner);
        let handler = new_runtime_handler(think_schema(), move |ctx, a: Args, rt| {
            let owner = Arc::clone(&owner);
            Box::pin(async move { call_tool(ctx, &owner, a, rt).await })
        });
        Ok(vec![Tool {
            name: TOOL_NAME_THINK.into(),
            category: "think".into(),
            description: "Use the tool to think about something. It will not obtain new information or change external data; it appends to an internal conversation scratchpad. Use it when complex reasoning or some cache memory is needed.".into(),
            parameters: think_schema(),
            output_schema: json!({"type": "string"}),
            handler: Some(handler),
            annotations: ToolAnnotations {
                read_only_hint: Some(true),
                title: "Think".into(),
                ..Default::default()
            },
            ..Default::default()
        }])
    }

    fn provide(self: Arc<Self>, cap: TypeId) -> Option<Box<dyn Any + Send + Sync>> {
        crate::provide_caps!(self, cap, dyn Instructable, Self)
    }
}

#[cfg(test)]
#[path = "think_tests.rs"]
mod tests;
