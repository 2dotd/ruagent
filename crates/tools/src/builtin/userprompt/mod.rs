//! Port of `pkg/tools/builtin/userprompt`. Tool-name constants are frozen API.
//!
//! Deviations from Go: the OTel span attributes (`cagent.tool.user_prompt.*`)
//! are dropped — the Rust runtime does not instrument tool spans yet; and
//! `mcp.Meta` becomes the core `ElicitParams.meta` value (the core elicitation
//! contract is a subset of the MCP SDK's). The handler is injectable exactly
//! like Go's `SetElicitationHandler`; nothing in the production tree wires it
//! yet (Go wires it from the TUI, which is unported), so an unwired toolset
//! answers with Go's "not available in this context" error.

use std::any::{Any, TypeId};
use std::collections::BTreeMap;
use std::sync::{Arc, RwLock};

use async_trait::async_trait;
use ruagent_core::context::Context;
use ruagent_core::elicitation::{
    ElicitationAction, ElicitationHandler, ElicitParams, ElicitationResult,
};
use ruagent_core::tools::{Tool, ToolAnnotations, ToolCallResult, ToolSet};
use ruagent_core::{Error, Result};
use serde::Deserialize;
use serde_json::{json, Value};

use crate::capabilities::Instructable;
use crate::handler::new_handler;

/// Go `types.ToolNameUserPrompt`.
pub const TOOL_NAME_USER_PROMPT: &str = "user_prompt";

/// Go `Args`.
#[derive(Deserialize)]
pub struct Args {
    /// Go jsonschema tag: `The message/question to display to the user`.
    pub message: String,
    /// Go jsonschema tag: `Optional title for the dialog window (defaults to 'Question')`.
    #[serde(default)]
    pub title: String,
    /// Go jsonschema tag: JSON Schema defining the expected response structure.
    #[serde(default)]
    pub schema: Option<Value>,
}

/// Go `Response`.
#[derive(serde::Serialize, serde::Deserialize)]
pub struct Response {
    /// The user action: accept, decline, or cancel.
    pub action: String,
    /// The user response data (only present when action is accept).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub content: Option<BTreeMap<String, Value>>,
}

/// Go `MustSchemaFor[Args]()`.
pub fn args_schema() -> Value {
    json!({
        "type": "object",
        "properties": {
            "message": {"type": "string", "description": "The message/question to display to the user"},
            "title": {"type": "string", "description": "Optional title for the dialog window (defaults to 'Question')"},
            "schema": {"type": "object", "additionalProperties": true, "description": "JSON Schema defining the expected response structure. Supports object schemas with properties or primitive type schemas."}
        },
        "required": ["message"],
        "additionalProperties": false
    })
}

/// Go `MustSchemaFor[Response]()`.
pub fn response_schema() -> Value {
    json!({
        "type": "object",
        "properties": {
            "action": {"type": "string", "description": "The user action: accept, decline, or cancel"},
            "content": {"type": "object", "additionalProperties": true, "description": "The user response data (only present when action is accept)"}
        },
        "required": ["action"],
        "additionalProperties": false
    })
}

/// Go `ToolSet`: the elicitation handler is replaceable at runtime and read
/// under a lock per call. The `Arc` lets the `'static` tool handler closure
/// share the same cell Go's method value captures.
pub struct UserPromptToolSet {
    handler: Arc<RwLock<Option<ElicitationHandler>>>,
}

impl UserPromptToolSet {
    /// Go `New`.
    pub fn new() -> Arc<Self> {
        Arc::new(Self {
            handler: Arc::new(RwLock::new(None)),
        })
    }

    /// Go `CreateToolSet` (used by the toolsets registry).
    pub fn create() -> Result<Arc<Self>> {
        Ok(Self::new())
    }

    /// Go `SetElicitationHandler`; `None` clears it (the concurrency tests
    /// rely on replacement mid-prompt).
    pub fn set_elicitation_handler(&self, handler: Option<ElicitationHandler>) {
        *self.handler.write().expect("elicitation handler lock") = handler;
    }
}

impl Default for UserPromptToolSet {
    fn default() -> Self {
        Self {
            handler: Arc::new(RwLock::new(None)),
        }
    }
}

impl Instructable for UserPromptToolSet {
    fn instructions(&self) -> String {
        r#"## User Prompt Tool

Ask the user a question when you need clarification, input, or a decision.

Optionally provide a JSON schema to structure the response:
- Enum: {"type": "string", "enum": ["option1", "option2"], "title": "Select"}
- Object: {"type": "object", "properties": {"name": {"type": "string"}}, "required": ["name"]}

Response contains "action" (accept/decline/cancel) and "content" (user data when accepted)."#
            .to_string()
    }
}

#[async_trait]
impl ToolSet for UserPromptToolSet {
    async fn tools(&self, _: &Context) -> Result<Vec<Tool>> {
        let cell = self.handler.clone();
        let handler = new_handler(args_schema(), move |ctx, a: Args| {
            let cell = cell.clone();
            async move { user_prompt(&cell, ctx, a).await }
        });
        Ok(vec![Tool {
            name: TOOL_NAME_USER_PROMPT.into(),
            category: "user_prompt".into(),
            description: "Ask the user a question and wait for their response. Use this when you need interactive input, clarification, or confirmation from the user. Optionally provide a JSON schema to define the expected response structure.".into(),
            parameters: args_schema(),
            output_schema: response_schema(),
            handler: Some(handler),
            annotations: ToolAnnotations {
                read_only_hint: Some(true),
                title: "User Prompt".into(),
                ..Default::default()
            },
            ..Default::default()
        }])
    }

    fn provide(self: Arc<Self>, cap: TypeId) -> Option<Box<dyn Any + Send + Sync>> {
        crate::provide_caps!(self, cap, dyn Instructable, Self)
    }
}

/// Go `userPrompt`. The handler is cloned out from under the read lock (and
/// the guard dropped) before the await, so a handler may replace itself —
/// Go's `TestHandlerIsCalledOutsideLock` anchors that contract.
async fn user_prompt(
    cell: &Arc<RwLock<Option<ElicitationHandler>>>,
    ctx: Context,
    params: Args,
) -> Result<ToolCallResult> {
    let handler = { cell.read().expect("elicitation handler lock").clone() };
    let Some(handler) = handler else {
        return Ok(ToolCallResult::error(
            "user_prompt tool is not available in this context (no elicitation handler configured)",
        ));
    };

    // Go: mcp.Meta{"cagent/title": params.Title} when a title is set.
    let meta = if params.title.is_empty() {
        None
    } else {
        Some(json!({"cagent/title": params.title}))
    };
    let req = ElicitParams {
        message: params.message,
        requested_schema: params.schema,
        mode: None,
        url: None,
        meta,
    };

    let result: ElicitationResult = handler(ctx, req)
        .await
        .map_err(|e| Error::Other(anyhow::anyhow!("elicitation request failed: {e}")))?;

    let response = Response {
        action: action_name(result.action),
        content: if result.content.is_empty() {
            None
        } else {
            Some(result.content)
        },
    };
    let payload = serde_json::to_string(&response)
        .map_err(|e| Error::Other(anyhow::anyhow!("failed to marshal response: {e}")))?;

    if result.action != ElicitationAction::Accept {
        return Ok(ToolCallResult::error(payload));
    }
    Ok(ToolCallResult::success(payload))
}

/// Go `string(result.Action)` — the wire enum is lowercase.
fn action_name(action: ElicitationAction) -> String {
    match action {
        ElicitationAction::Accept => "accept".to_string(),
        ElicitationAction::Decline => "decline".to_string(),
        ElicitationAction::Cancel => "cancel".to_string(),
    }
}

#[cfg(test)]
#[path = "user_prompt_tests.rs"]
mod tests;
