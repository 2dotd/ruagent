//! Port of `pkg/tools/builtin/think`. Tool-name constants are frozen API.
//!
//! Deviation from Go: `tools.ScratchpadAppender` (runtime.go:85) has no Rust
//! counterpart yet, so [`ThinkToolSet`] implements only Go's NopRuntime
//! branch of `callTool` — thoughts are ephemeral (`"Thoughts:\n" + thought`)
//! and never accumulate conversation-side. Go's
//! `"think scratchpad unavailable in this runtime"` error for scoped runtimes
//! disappears with it: until the scratchpad is ported there is nothing to be
//! unavailable from. Tests covering the appender paths stay in Go
//! (`think_test.go` `TestThinkTool_Handler`, `_SequentialOutput`,
//! `_ConcurrentCalls`, `_Failures`).

use std::any::{Any, TypeId};
use std::sync::Arc;

use async_trait::async_trait;
use ruagent_core::context::Context;
use ruagent_core::tools::{Tool, ToolAnnotations, ToolCallResult, ToolSet};
use ruagent_core::Result;
use serde::Deserialize;
use serde_json::{json, Value};

use crate::capabilities::Instructable;
use crate::handler::new_handler;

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

/// Go `ToolSet` has nonzero size so distinct instances have distinct pointer
/// identities; the Rust port holds an Arc per load, so the marker is only
/// documentation.
pub struct ThinkToolSet;

impl ThinkToolSet {
    /// Go `New`.
    pub fn new() -> Arc<Self> {
        Arc::new(Self)
    }

    /// Go `CreateToolSet` (used by the toolsets registry).
    pub fn create() -> Result<Arc<Self>> {
        Ok(Self::new())
    }
}

impl Default for ThinkToolSet {
    fn default() -> Self {
        Self
    }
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
        let handler = new_handler(think_schema(), |_ctx, a: Args| async move {
            // Go appends to the runtime scratchpad when it implements
            // ScratchpadAppender; unported, every thought is ephemeral.
            Ok(ToolCallResult::success(format!("Thoughts:\n{}", a.thought)))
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
