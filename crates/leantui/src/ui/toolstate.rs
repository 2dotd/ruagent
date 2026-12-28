//! Port of `pkg/leantui/ui/toolstate.go`: in-flight tool-call state
//! tracking in invocation order.

use std::collections::HashMap;

use ruagent_core::tools::{Tool, ToolCall, ToolCallResult};
use ruagent_tui::types::ToolStatus;

use super::image::InlineImage;
use super::tool::{ensure_tool_definition, ToolView};

/// `ToolResult`: the runtime-free data needed to finish a tool call view.
#[derive(Debug, Clone, Default)]
pub struct ToolResult {
    pub response: String,
    pub result: Option<ToolCallResult>,
    pub agent_name: String,
    pub tool_definition: Tool,
    pub images: Vec<InlineImage>,
}

/// `ToolTracker`: holds the render state of in-flight tool calls, keyed by
/// id and kept in call order so the conversation shows them as they arrive.
#[derive(Default)]
pub struct ToolTracker {
    by_id: HashMap<String, ToolView>,
    order: Vec<String>,
}

impl ToolTracker {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn reset(&mut self) {
        self.by_id.clear();
        self.order.clear();
    }

    pub fn empty(&self) -> bool {
        self.order.is_empty()
    }

    pub fn is_empty(&self) -> bool {
        self.empty()
    }

    pub fn get(&self, id: &str) -> Option<&ToolView> {
        self.by_id.get(id)
    }

    pub fn get_mut(&mut self, id: &str) -> Option<&mut ToolView> {
        self.by_id.get_mut(id)
    }

    pub fn len(&self) -> usize {
        self.order.len()
    }

    pub fn by_id_len(&self) -> usize {
        self.by_id.len()
    }

    pub fn for_each_mut(&mut self, mut f: impl FnMut(&mut ToolView)) {
        for id in &self.order {
            if let Some(tv) = self.by_id.get_mut(id) {
                f(tv);
            }
        }
    }

    pub fn remove(&mut self, id: &str) {
        if id.is_empty() {
            return;
        }
        self.by_id.remove(id);
        self.order.retain(|s| s != id);
    }

    /// `Upsert`: creates or updates a tracked tool call. Argument fragments
    /// streamed while the call is still pending are concatenated.
    pub fn upsert(
        &mut self,
        agent_name: &str,
        tool_call: ToolCall,
        tool_def: Tool,
        status: ToolStatus,
    ) {
        let id = tool_view_id(&tool_call);
        let Some(tv) = self.by_id.get_mut(&id) else {
            let tv = ToolView::new(agent_name, tool_call, tool_def, status);
            self.by_id.insert(id.clone(), tv);
            self.order.push(id);
            return;
        };

        let Some(msg) = tv.message.as_mut() else {
            tv.message = ToolView::new(agent_name, tool_call, tool_def, status).message;
            return;
        };

        if !agent_name.is_empty() {
            msg.sender = agent_name.to_string();
        }
        if !tool_def.name.is_empty() || !tool_call.function.name.is_empty() {
            let mut definition = ensure_tool_definition(&tool_call, tool_def);
            if definition.annotations.title.is_empty()
                && definition.name == msg.tool_definition.name
            {
                definition.annotations.title = msg.tool_definition.annotations.title.clone();
            }
            msg.tool_definition = definition;
        }
        msg.set_tool_status(status);
        if !tool_call.id.is_empty() {
            msg.tool_call.id = tool_call.id;
        }
        if !tool_call.kind.is_empty() {
            msg.tool_call.kind = tool_call.kind;
        }
        if !tool_call.function.name.is_empty() {
            msg.tool_call.function.name = tool_call.function.name;
        }
        if !tool_call.function.arguments.is_empty() {
            if status == ToolStatus::Pending {
                msg.tool_call
                    .function
                    .arguments
                    .push_str(&tool_call.function.arguments);
            } else {
                msg.tool_call.function.arguments = tool_call.function.arguments;
            }
        }
    }

    /// `Finish`: marks a tool call complete and returns an immutable snapshot.
    pub fn finish(&mut self, id: &str, result: ToolResult) -> Option<ToolView> {
        let mut tv = self.by_id.get(id).cloned().unwrap_or_else(|| {
            let tool_call = ToolCall {
                id: id.to_string(),
                function: ruagent_core::tools::FunctionCall {
                    name: result.tool_definition.name.clone(),
                    ..Default::default()
                },
                ..Default::default()
            };
            ToolView::new(
                &result.agent_name,
                tool_call,
                result.tool_definition.clone(),
                ToolStatus::Completed,
            )
        });
        let msg = tv.message.as_mut()?;

        let status = if result.result.as_ref().is_some_and(|r| r.is_error) {
            ToolStatus::Error
        } else {
            ToolStatus::Completed
        };
        msg.set_tool_status(status);
        let mut definition = ensure_tool_definition(&msg.tool_call, result.tool_definition);
        if definition.annotations.title.is_empty() && definition.name == msg.tool_definition.name {
            definition.annotations.title = msg.tool_definition.annotations.title.clone();
        }
        msg.tool_definition = definition;
        msg.content = result.response.replace('\t', "    ");
        msg.tool_result = result.result.as_ref().map(ToolCallResult::without_payload);
        tv.images = result.images;

        self.remove(id);
        Some(tv)
    }

    pub fn complete(&mut self, id: &str, result: ToolResult) {
        let mut order = self.order.clone();
        if !order.iter().any(|s| s == id) {
            order.push(id.to_string());
        }
        let Some(view) = self.finish(id, result) else {
            return;
        };
        self.by_id.insert(id.to_string(), view);
        self.order = order;
    }

    /// `DrainCompleted`: commits only the completed prefix, preserving
    /// invocation order.
    pub fn drain_completed(&mut self) -> Vec<ToolView> {
        let mut views = Vec::new();
        while let Some(id) = self.order.first().cloned() {
            let is_terminal = self
                .by_id
                .get(&id)
                .and_then(|v| v.message.as_ref())
                .is_some_and(|m| {
                    m.tool_status == ToolStatus::Completed || m.tool_status == ToolStatus::Error
                });
            if !is_terminal {
                break;
            }
            if let Some(view) = self.by_id.remove(&id) {
                views.push(view);
            }
            self.order.remove(0);
        }
        views
    }

    /// `FinalizeAll`: marks every in-flight tool with a terminal status,
    /// returns snapshots in call order, and clears the tracker.
    pub fn finalize_all(&mut self, status: ToolStatus) -> Vec<ToolView> {
        let mut views = Vec::with_capacity(self.order.len());
        for id in &self.order {
            if let Some(tv) = self.by_id.get(id) {
                let mut snap = tv.clone();
                if let Some(msg) = snap.message.as_mut() {
                    if msg.tool_status == ToolStatus::Pending
                        || msg.tool_status == ToolStatus::Running
                    {
                        msg.set_tool_status(status);
                    }
                    if msg.tool_status == ToolStatus::Error && msg.content.is_empty() {
                        msg.content = "Tool call ended before a result was received.".to_string();
                    }
                    views.push(snap);
                }
            }
        }
        self.reset();
        views
    }
}

/// `ToolViewID`: returns a stable id for a tool call view.
pub fn tool_view_id(tool_call: &ToolCall) -> String {
    if !tool_call.id.is_empty() {
        tool_call.id.clone()
    } else {
        tool_call.function.name.clone()
    }
}
