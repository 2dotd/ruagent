//! Port of `pkg/tools/builtin/transfertask` (+ `transfertask/types`).
//! Tool-name constants are frozen API.

use std::any::{Any, TypeId};
use std::sync::Arc;

use async_trait::async_trait;
use ruagent_core::context::Context;
use ruagent_core::tools::{Tool, ToolAnnotations, ToolSet};
use ruagent_core::Result;

use crate::capabilities::Named;

/// Go `types.ToolNameTransferTask`.
pub const TOOL_NAME_TRANSFER_TASK: &str = "transfer_task";

/// Go `types.Args`.
#[derive(Debug, Clone, serde::Deserialize)]
pub struct Args {
    pub agent: String,
    pub task: String,
    #[serde(default)]
    pub expected_output: String,
}

/// Go `transfertask.New()`. The tool carries no direct handler: the runtime
/// dispatches it through `RuntimeHandler` (Go `Delegation: true` tool).
#[derive(Debug, Default)]
pub struct TransferTaskToolSet {}

/// Go `func New() *ToolSet`.
pub fn new() -> Arc<dyn ToolSet> {
    Arc::new(TransferTaskToolSet {})
}

impl Named for TransferTaskToolSet {
    /// Go `(*ToolSet).Name`; loader-created, so no registry WithName wrapper.
    fn name(&self) -> String {
        TOOL_NAME_TRANSFER_TASK.to_owned()
    }
}

/// Go `tools.MustSchemaFor[Args]()`: every non-omitempty field is required.
fn schema() -> serde_json::Value {
    serde_json::json!({
        "type": "object",
        "properties": {
            "agent": {
                "type": "string",
                "description": "The name of the agent to transfer the task to.",
            },
            "task": {
                "type": "string",
                "description": "A clear and concise description of the task the member should achieve.",
            },
            "expected_output": {
                "type": "string",
                "description": "The expected output from the member (optional).",
            },
        },
        "required": ["agent", "task", "expected_output"],
        "additionalProperties": false,
    })
}

#[async_trait]
impl ToolSet for TransferTaskToolSet {
    /// Go `(*ToolSet).Tools`.
    async fn tools(&self, _ctx: &Context) -> Result<Vec<Tool>> {
        Ok(vec![Tool {
            name: TOOL_NAME_TRANSFER_TASK.to_owned(),
            category: "transfer".to_owned(),
            description: "Use this function to transfer a task to the selected team member.\n            You must provide a clear and concise description of the task the member should achieve AND the expected output.".to_owned(),
            parameters: schema(),
            runtime_handler: TOOL_NAME_TRANSFER_TASK.to_owned(),
            delegation: true,
            annotations: ToolAnnotations {
                title: "Transfer Task".to_owned(),
                read_only_hint: Some(true),
                ..Default::default()
            },
            ..Default::default()
        }])
    }

    fn provide(self: Arc<Self>, cap: TypeId) -> Option<Box<dyn Any + Send + Sync>> {
        crate::provide_caps!(self, cap, dyn Named, Self)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn tools_match_go_wire_shape() {
        let ts = new();
        let tools = ts.tools(&Context::background()).await.unwrap();
        assert_eq!(tools.len(), 1);
        let t = &tools[0];
        assert_eq!(t.name, "transfer_task");
        assert_eq!(t.category, "transfer");
        assert!(t.delegation);
        assert_eq!(t.runtime_handler, "transfer_task");
        assert_eq!(t.annotations.title, "Transfer Task");
        assert_eq!(t.annotations.read_only_hint, Some(true));
        assert_eq!(
            t.parameters,
            serde_json::json!({
                "type": "object",
                "properties": {
                    "agent": {
                        "type": "string",
                        "description": "The name of the agent to transfer the task to.",
                    },
                    "task": {
                        "type": "string",
                        "description": "A clear and concise description of the task the member should achieve.",
                    },
                    "expected_output": {
                        "type": "string",
                        "description": "The expected output from the member (optional).",
                    },
                },
                "required": ["agent", "task", "expected_output"],
                "additionalProperties": false,
            })
        );
    }

    /// Go `TestTaskTool_Instructions` and `TestTaskTool_StartStop`: the set
    /// is neither Instructable nor Startable.
    #[test]
    fn not_instructable_or_startable() {
        let ts = new();
        assert!(crate::graph::as_::<dyn crate::capabilities::Instructable>(&ts).is_none());
        assert!(crate::graph::as_::<dyn crate::capabilities::Startable>(&ts).is_none());
    }

    /// Go `TestTaskTool_Tools`: no direct handler (the runtime dispatches it).
    #[tokio::test]
    async fn tools_have_no_handler() {
        let tools = new().tools(&Context::background()).await.unwrap();
        assert!(tools[0].handler.is_none());
        assert!(tools[0]
            .description
            .contains("transfer a task to the selected team member"));
    }

    /// Go `TestTaskTool_DisplayNames`.
    #[tokio::test]
    async fn display_names() {
        for tool in new().tools(&Context::background()).await.unwrap() {
            let display = tool.display_name();
            assert!(!display.is_empty());
            assert_ne!(tool.name, display);
            assert_eq!(tool.category, "transfer");
        }
    }

    #[test]
    fn named_reports_tool_name() {
        let ts = new();
        let name = crate::named::get_name(&ts);
        assert_eq!(name, "transfer_task");
    }
}
