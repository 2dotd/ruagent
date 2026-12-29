//! Port of `work_boundaries.go`: agent-transition rows, Work visibility
//! boundaries, and replay-reasoning splitting.

use std::sync::Arc;

use ruagent_core::tools::{Tool, ToolCall, ToolCallResult};
use serde_json::Value;

use crate::components::reasoningblock::ReasoningBlock;
use crate::types::{self, Message, MessageType, ToolStatus};

use super::common::{
    lock_msg, next_block_id, shared_message, view_ptr, with_reasoning_block, wrap_view, MsgKey,
};
use super::Model;

impl Model {
    /// Records an observed outbound transfer independently of the tool response.
    pub fn add_agent_delegation(&mut self, from: &str, to: &str) {
        self.add_work_transition(MessageType::AgentDelegation, from, to);
    }

    pub(crate) fn add_work_transition(&mut self, typ: MessageType, from: &str, to: &str) {
        if from.is_empty() || to.is_empty() || from == to {
            return;
        }
        for last in self.messages.iter().rev() {
            let msg = lock_msg(last);
            if msg.kind == MessageType::Spinner {
                continue;
            }
            if msg.kind == typ && msg.sender == from && msg.content == to {
                return;
            }
            break;
        }
        if self.work.enabled {
            self.finish_reasoning_preview(from, "", "");
        }
        let msg = shared_message(types::agent(typ, from, to));
        let mut idx = self.messages.len();
        if idx > 0 && lock_msg(&self.messages[idx - 1]).kind == MessageType::Spinner {
            idx -= 1;
        }
        let view = self.create_message_view(&msg);
        self.messages.insert(idx, msg);
        self.views.insert(idx, view);
        self.render_dirty = true;
        self.invalidate_view();
    }
}

pub(crate) fn work_transition_for_tool(call: &ToolCall) -> Option<(MessageType, String)> {
    let typ = match call.function.name.as_str() {
        ruagent_tools::builtin::handoff::TOOL_NAME_HANDOFF => MessageType::AgentHandoff,
        ruagent_tools::builtin::transfertask::TOOL_NAME_TRANSFER_TASK => {
            MessageType::AgentDelegation
        }
        _ => return None,
    };
    let value: Value = serde_json::from_str(&call.function.arguments).ok()?;
    let agent = value.get("agent")?.as_str()?.to_string();
    Some((typ, agent))
}

pub(crate) fn compact_only(msg: &Message) -> bool {
    matches!(
        msg.kind,
        MessageType::AgentHandoff | MessageType::AgentDelegation
    ) || msg.compact_only
}

impl Model {
    pub(crate) fn hidden_work_source(&self, index: usize) -> bool {
        if index >= self.messages.len() {
            return false;
        }
        if self.work.enabled {
            self.ordinary_only.contains(&MsgKey::new(&self.messages[index]))
        } else {
            compact_only(&lock_msg(&self.messages[index]))
        }
    }

    pub(crate) fn next_ordinary_source(&self, index: usize) -> usize {
        let mut i = index + 1;
        while i < self.messages.len() {
            if !compact_only(&lock_msg(&self.messages[i])) {
                return i;
            }
            i += 1;
        }
        self.messages.len()
    }

    pub(crate) fn last_ordinary_source(&self) -> isize {
        let mut i = self.messages.len();
        while i > 0 {
            i -= 1;
            if !compact_only(&lock_msg(&self.messages[i])) {
                return i as isize;
            }
        }
        -1
    }

    pub(crate) fn note_work_tool_result(
        &mut self,
        call: &Message,
        result: Option<&ToolCallResult>,
        was_completed: bool,
    ) {
        if was_completed || call.tool_status != ToolStatus::Completed {
            return;
        }
        let Some(result) = result else {
            return;
        };
        if result.is_error {
            return;
        }
        if let Some((typ, target)) = work_transition_for_tool(&call.tool_call) {
            if typ == MessageType::AgentHandoff {
                self.add_work_transition(typ, &call.sender, &target);
            }
        }
    }

    /// Separates the compact rendering at a transfer whose child transcript is
    /// absent. The original reasoning card still accumulates the parent's full
    /// saved reasoning for the ordinary transcript.
    pub(crate) fn split_replay_reasoning(
        &mut self,
        index: usize,
        block_view: &super::common::ChildView,
    ) -> (super::common::ChildView, super::common::ChildView) {
        let source = self.messages[index].clone();
        let key = MsgKey::new(&source);
        if !self.ordinary_only.contains(&key) {
            self.ordinary_only.insert(key);
            let mut part = lock_msg(&source).clone();
            part.compact_only = true;
            let part_shared = shared_message(part);
            let fragment = with_reasoning_block(block_view, |b| b.replay_fragment())
                .expect("reasoning block view");
            let insert_at = (index + 1).min(self.messages.len());
            let insert_view = insert_at.min(self.views.len());
            self.messages.insert(insert_at, part_shared);
            self.views.insert(insert_view, wrap_view(fragment));
        }
        let sender = lock_msg(&source).sender.clone();
        let compact_block = ReasoningBlock::new(
            Arc::clone(&self.ar),
            next_block_id(&mut self.block_id_counter),
            sender.clone(),
            Arc::clone(&self.session_reader),
        )
        .with_tool_renderers(Arc::clone(&self.tool_renderers));
        let mut part = types::agent(MessageType::AssistantReasoningBlock, &sender, "");
        part.compact_only = true;
        let compact_view = wrap_view(compact_block);
        self.messages.push(shared_message(part));
        self.views.push(Arc::clone(&compact_view));
        (Arc::clone(block_view), compact_view)
    }
}

pub(crate) fn add_replay_reasoning_tool(
    block: &super::common::ChildView,
    sender: &str,
    call: &ToolCall,
    def: &Tool,
    result: Option<&ToolCallResult>,
) {
    let status = if result.is_some_and(|r| r.is_error) {
        ToolStatus::Error
    } else {
        ToolStatus::Completed
    };
    with_reasoning_block(block, |b| {
        let msg = types::tool_call_message(sender, call.clone(), def.clone(), status);
        let _ = b.add_tool_call(msg);
        if let Some(result) = result {
            let _ = b.update_tool_result(&call.id, &result.output, status, Some(result));
        }
    });
    let _ = view_ptr(block);
}
