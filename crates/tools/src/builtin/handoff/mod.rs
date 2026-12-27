//! Port of `pkg/tools/builtin/handoff` (+ `handoff/types`).
//! Tool-name constants are frozen API.

use std::any::{Any, TypeId};
use std::sync::Arc;

use async_trait::async_trait;
use ruagent_core::context::Context;
use ruagent_core::tools::{Tool, ToolAnnotations, ToolSet};
use ruagent_core::Result;

use crate::capabilities::Named;

/// Go `types.ToolNameHandoff`.
pub const TOOL_NAME_HANDOFF: &str = "handoff";

/// Go `types.Args`.
#[derive(Debug, Clone, serde::Deserialize)]
pub struct Args {
    pub agent: String,
}

/// Go `handoff.New()`. The tool carries no direct handler: the runtime
/// dispatches it through `RuntimeHandler` (Go `Delegation: true` tool).
#[derive(Debug, Default)]
pub struct HandoffToolSet {}

/// Go `func New() *ToolSet`.
pub fn new() -> Arc<dyn ToolSet> {
    Arc::new(HandoffToolSet {})
}

impl Named for HandoffToolSet {
    /// Go `(*ToolSet).Name`; loader-created, so no registry WithName wrapper.
    fn name(&self) -> String {
        TOOL_NAME_HANDOFF.to_owned()
    }
}

/// Go `tools.MustSchemaFor[Args]()`: every non-omitempty field is required.
fn schema() -> serde_json::Value {
    serde_json::json!({
        "type": "object",
        "properties": {
            "agent": {
                "type": "string",
                "description": "The name of the agent to hand off the conversation to.",
            },
        },
        "required": ["agent"],
        "additionalProperties": false,
    })
}

#[async_trait]
impl ToolSet for HandoffToolSet {
    /// Go `(*ToolSet).Tools`.
    async fn tools(&self, _ctx: &Context) -> Result<Vec<Tool>> {
        Ok(vec![Tool {
            name: TOOL_NAME_HANDOFF.to_owned(),
            category: "handoff".to_owned(),
            description: "Use this function to hand off the conversation to the selected agent."
                .to_owned(),
            parameters: schema(),
            runtime_handler: TOOL_NAME_HANDOFF.to_owned(),
            delegation: true,
            annotations: ToolAnnotations {
                title: "Handoff Conversation".to_owned(),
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
        assert_eq!(t.name, "handoff");
        assert_eq!(t.category, "handoff");
        assert!(t.delegation);
        assert_eq!(t.runtime_handler, "handoff");
        assert_eq!(t.annotations.title, "Handoff Conversation");
        assert_eq!(
            t.parameters,
            serde_json::json!({
                "type": "object",
                "properties": {
                    "agent": {
                        "type": "string",
                        "description": "The name of the agent to hand off the conversation to.",
                    },
                },
                "required": ["agent"],
                "additionalProperties": false,
            })
        );
    }

    #[test]
    fn named_reports_tool_name() {
        let ts = new();
        let name = crate::named::get_name(&ts);
        assert_eq!(name, "handoff");
    }
}
