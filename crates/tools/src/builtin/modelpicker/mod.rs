//! Port of `pkg/tools/builtin/modelpicker`: tools for dynamically switching
//! the agent's model mid-conversation. The tools carry Go's
//! `RuntimeHandler` names and no `Handler` — the runtime owns execution
//! (Go `runtime/model_picker.go` dispatches `change_model`/`revert_model`
//! and reads [`ModelPickerToolSet::allowed_models`]), so the port sets
//! `runtime_handler` and leaves `handler` as `None`.
//!
//! Source: `modelpicker.go` (91 LOC). The fuzzy model search that lives in
//! Go's `pkg/modelpicker` is already ported at `ruagent-runtime`'s
//! `modelpicker.rs` (fzf `FuzzyMatchV1`); this slice is only the toolset.
//! Deviations from Go:
//!
//! - Go's `New`/`CreateToolSet` return `*ToolSet`; the port returns
//!   [`Arc<Self>`] so the runtime can find the concrete type through the
//!   `provide(Self)` cap (Go: `tools.Find[*modelpicker.ToolSet]`).
//! - `AllowedModels` returns Go's slice; the port returns `&[String]`.
//! - Go's `revert_model` leaves `Parameters` nil; the port uses
//!   `Value::Null` (the memory `get_memories` precedent).

use std::any::{Any, TypeId};
use std::sync::Arc;

use async_trait::async_trait;
use ruagent_core::context::Context;
use ruagent_core::tools::{Tool, ToolAnnotations, ToolSet};
use ruagent_core::Result;
use serde::Deserialize;
use serde_json::{json, Value};

use crate::capabilities::Instructable;

/// Go `ToolNameChangeModel`.
pub const TOOL_NAME_CHANGE_MODEL: &str = "change_model";
/// Go `ToolNameRevertModel`.
pub const TOOL_NAME_REVERT_MODEL: &str = "revert_model";

/// Go `category`.
const CATEGORY: &str = "model";

/// Go `ChangeModelArgs`.
#[derive(Debug, Clone, Default, Deserialize)]
pub struct ChangeModelArgs {
    pub model: String,
}

/// Go `MustSchemaFor[ChangeModelArgs]()`.
pub fn change_model_schema() -> Value {
    json!({
        "additionalProperties": false,
        "properties": {
            "model": {
                "description": "The model to switch to. Must be one of the available models.",
                "type": "string"
            }
        },
        "required": ["model"],
        "type": "object"
    })
}

/// Go `ToolSet`: provides tools for dynamically switching the agent's model
/// mid-conversation.
#[derive(Debug)]
pub struct ModelPickerToolSet {
    /// Go `models`: list of available model references.
    models: Vec<String>,
}

impl ModelPickerToolSet {
    /// Go `New`: creates a new ToolSet with the given list of allowed
    /// models.
    pub fn new(models: Vec<String>) -> Arc<Self> {
        Arc::new(Self { models })
    }

    /// Go `CreateToolSet` (used by the tools registry, registered as
    /// `model_picker`): requires at least one model.
    pub fn create_tool_set(
        toolset: &ruagent_config::latest::Toolset,
    ) -> std::result::Result<Arc<Self>, String> {
        if toolset.models.is_empty() {
            return Err("model_picker toolset requires at least one model".into());
        }
        Ok(Self::new(toolset.models.clone()))
    }

    /// Go `(*ToolSet).Instructions`.
    pub fn instructions_text(&self) -> String {
        format!(
            "## Model Switching\n\nAvailable models: {}.\n\nUse `{}` to switch to a model better suited for the current task (e.g., faster model for simple tasks, more capable model for complex reasoning).\nUse `{}` to return to the original model when done.",
            self.models.join(", "),
            TOOL_NAME_CHANGE_MODEL,
            TOOL_NAME_REVERT_MODEL
        )
    }

    /// Go `(*ToolSet).AllowedModels`: the list of models this tool allows
    /// switching to.
    pub fn allowed_models(&self) -> &[String] {
        &self.models
    }
}

impl Instructable for ModelPickerToolSet {
    /// Go `(*ToolSet).Instructions`.
    fn instructions(&self) -> String {
        self.instructions_text()
    }
}

#[async_trait]
impl ToolSet for ModelPickerToolSet {
    /// Go `(*ToolSet).Tools`.
    async fn tools(&self, _ctx: &Context) -> Result<Vec<Tool>> {
        Ok(vec![
            Tool {
                name: TOOL_NAME_CHANGE_MODEL.into(),
                // Go `RuntimeHandler: ToolNameChangeModel` — the runtime
                // owns execution; no Handler.
                runtime_handler: TOOL_NAME_CHANGE_MODEL.into(),
                category: CATEGORY.into(),
                description: format!(
                    "Change the current model to one of the available models: {}. Use this when you need a different model for the current task.",
                    self.models.join(", ")
                ),
                parameters: change_model_schema(),
                annotations: ToolAnnotations {
                    read_only_hint: Some(true),
                    title: "Change Model".into(),
                    ..Default::default()
                },
                ..Default::default()
            },
            Tool {
                name: TOOL_NAME_REVERT_MODEL.into(),
                runtime_handler: TOOL_NAME_REVERT_MODEL.into(),
                category: CATEGORY.into(),
                description: "Revert to the agent's original/default model. Use this after completing a task that required a different model.".into(),
                // Go leaves Parameters nil.
                parameters: Value::Null,
                annotations: ToolAnnotations {
                    read_only_hint: Some(true),
                    title: "Revert Model".into(),
                    ..Default::default()
                },
                ..Default::default()
            },
        ])
    }

    fn provide(self: Arc<Self>, cap: TypeId) -> Option<Box<dyn Any + Send + Sync>> {
        crate::provide_caps!(self, cap, dyn Instructable, Self)
    }
}

#[cfg(test)]
#[path = "modelpicker_tests.rs"]
mod modelpicker_tests;
