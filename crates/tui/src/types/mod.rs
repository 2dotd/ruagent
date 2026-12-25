//! Port of docker-agent `pkg/tui/types` (`types.go`): the shared chat
//! message view-model (`Message`, `MessageType`, `ToolStatus`,
//! `AssistantMedia`) plus the hover-action labels. The `tools.*` types come
//! from `ruagent-core` (the port of `pkg/tools`); `image.Inline` from
//! [`crate::image`].

use std::time::SystemTime;

use ruagent_core::tools::{Tool, ToolCall, ToolCallResult};

use crate::image::Inline;

/// `types.MessageType`. The zero value (`User`) is the Rust `Default`, like
/// Go's iota.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum MessageType {
    #[default]
    User,
    Assistant,
    /// Collapsed reasoning + tool calls block.
    AssistantReasoningBlock,
    Spinner,
    Error,
    ShellOutput,
    Cancelled,
    ToolCall,
    ToolResult,
    Welcome,
    Loading,
    /// UI-only delegation-return transition shown when a sub-agent hands
    /// control back to its parent. It is live feedback for the
    /// AgentSwitching runtime event, which is not persisted to the session,
    /// so it never reappears when a session is reloaded.
    AgentReturn,
    AgentHandoff,
    AgentDelegation,
}

/// Hover-action row labels. `CopiedFeedbackLabel` must keep the exact
/// display width of `MessageCopyLabel` so the swap never shifts the layout
/// of the line it happens on.
pub const USER_MESSAGE_EDIT_LABEL: &str = "✎ edit";
pub const MESSAGE_COPY_LABEL: &str = "⎘ copy";
pub const ERROR_RETRY_LABEL: &str = "↻ retry";
/// `AgentReturnLabel`: the connector between the child and parent badges of
/// a delegation-return transition (see [`agent_return`]).
pub const AGENT_RETURN_LABEL: &str = "returned control to";
/// Joins adjacent action labels (e.g. edit + copy) on a message's
/// hover-action row.
pub const MESSAGE_ACTION_SEPARATOR: &str = "  ";
pub const COPIED_FEEDBACK_LABEL: &str = "copied";

const MAX_LIVE_TOOL_OUTPUT_SIZE: usize = 100_000;
const LIVE_TOOL_OUTPUT_TRUNCATED_LABEL: &str = "[earlier live output truncated]\n";

/// `types.ToolStatus`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum ToolStatus {
    #[default]
    Pending,
    Confirmation,
    Running,
    Completed,
    Error,
}

/// One generated-media item attached to an assistant message (an
/// artifact-backed image produced by the model itself, resolved by the chat
/// page). `image` is `Some` only when the artifact bytes were resolved and
/// decoded for terminal rendering; `fallback` always carries the safe
/// textual description shown when inline rendering is unavailable
/// (graphics disabled, undecodable bytes, or unresolvable artifact).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct AssistantMedia {
    /// Links an item awaiting asynchronous resolution to the result that
    /// replaces it. Zero means static: the item is final and never replaced.
    pub id: u64,
    /// Stable manifest identity; never rendered.
    pub key: String,
    pub image: Option<Inline>,
    pub fallback: String,
}

/// `types.Message`: a single message in the chat.
#[derive(Debug, Clone, Default)]
pub struct Message {
    /// Display-only reasoning fragment hidden from the ordinary transcript.
    pub compact_only: bool,
    pub session_id: String,
    pub message_id: String,
    /// Go `Type` (keyword in Rust; `kind` matches the `ToolCall.kind`
    /// precedent for `type` fields).
    pub kind: MessageType,
    pub content: String,
    /// Agent name for assistant messages.
    pub sender: String,
    /// Associated tool call for tool messages.
    pub tool_call: ToolCall,
    /// Definition of the tool being called.
    pub tool_definition: Tool,
    /// Status for tool calls.
    pub tool_status: ToolStatus,
    /// Compact Work renders switch attempts as tools, without
    /// agent-transition badges.
    pub compact_work_tool: bool,
    /// The lean TUI supplies its own progress footer.
    pub hide_tool_progress: bool,
    /// Result of tool call (when completed).
    pub tool_result: Option<ToolCallResult>,
    /// Prepared terminal images from the result.
    pub images: Vec<Inline>,
    /// Generated media rendered as part of an assistant turn, after the
    /// message's text content.
    pub assistant_media: Vec<AssistantMedia>,
    /// When a tool call entered [`ToolStatus::Running`].
    pub started_at: Option<SystemTime>,
    /// Freezes the elapsed time when a tool call ends.
    pub finished_at: Option<SystemTime>,
    /// Index of this message in session.Messages (when known). Used for
    /// operations like branching on edits.
    pub session_position: Option<usize>,
}

/// Tabs become four spaces in displayed content (every content-bearing
/// constructor except the spinner and the agent-transition connectors).
fn expand_tabs(content: &str) -> String {
    content.replace('\t', "    ")
}

/// `types.Agent`.
pub fn agent(typ: MessageType, agent_name: &str, content: &str) -> Message {
    Message {
        kind: typ,
        sender: agent_name.into(),
        content: expand_tabs(content),
        ..Default::default()
    }
}

/// `types.ShellOutput`.
pub fn shell_output(content: &str) -> Message {
    Message {
        kind: MessageType::ShellOutput,
        content: expand_tabs(content),
        ..Default::default()
    }
}

/// `types.Spinner`.
pub fn spinner() -> Message {
    Message {
        kind: MessageType::Spinner,
        ..Default::default()
    }
}

/// `types.SpinnerLabeled`: a pending-response spinner that names the agent
/// we're waiting on. `sender` drives the accent color; `content` holds the
/// label (e.g. "root → x"). Empty content renders the default spinner.
pub fn spinner_labeled(sender: &str, label: &str) -> Message {
    Message {
        kind: MessageType::Spinner,
        sender: sender.into(),
        content: label.into(),
        ..Default::default()
    }
}

/// `types.Error`.
pub fn error(content: &str) -> Message {
    Message {
        kind: MessageType::Error,
        content: expand_tabs(content),
        ..Default::default()
    }
}

/// `types.User`.
pub fn user(content: &str) -> Message {
    Message {
        kind: MessageType::User,
        content: expand_tabs(content),
        ..Default::default()
    }
}

/// `types.Cancelled`.
pub fn cancelled() -> Message {
    Message {
        kind: MessageType::Cancelled,
        ..Default::default()
    }
}

/// `types.AgentReturn`: the delegation-return transition — `from_agent`
/// (the child) returned control to `to_agent` (the parent). `sender`
/// carries the child so the accent/badge machinery colors it like any other
/// agent attribution; `content` carries the parent name rather than
/// copyable text — the message type is UI-only and is neither selectable
/// nor copyable.
pub fn agent_return(from_agent: &str, to_agent: &str) -> Message {
    Message {
        kind: MessageType::AgentReturn,
        sender: from_agent.into(),
        content: to_agent.into(),
        ..Default::default()
    }
}

/// `types.Welcome`.
pub fn welcome(content: &str) -> Message {
    Message {
        kind: MessageType::Welcome,
        content: expand_tabs(content),
        ..Default::default()
    }
}

/// `types.Loading`.
pub fn loading(description: &str) -> Message {
    Message {
        kind: MessageType::Loading,
        content: expand_tabs(description),
        ..Default::default()
    }
}

/// `types.ToolCallMessage`.
pub fn tool_call_message(
    agent_name: &str,
    tool_call: ToolCall,
    tool_definition: Tool,
    status: ToolStatus,
) -> Message {
    let mut msg = Message {
        kind: MessageType::ToolCall,
        sender: agent_name.into(),
        tool_call,
        tool_definition,
        ..Default::default()
    };
    msg.set_tool_status(status);
    msg
}

impl Message {
    /// `Message.SetToolStatus`: records execution timestamps as a tool
    /// changes status. `Running` stamps `started_at` once; `Completed` /
    /// `Error` stamp `finished_at` once (and only when `started_at` is set).
    pub fn set_tool_status(&mut self, status: ToolStatus) {
        self.tool_status = status;
        match status {
            ToolStatus::Running => {
                if self.started_at.is_none() {
                    self.started_at = Some(SystemTime::now());
                }
            }
            ToolStatus::Completed | ToolStatus::Error => {
                if self.started_at.is_some() && self.finished_at.is_none() {
                    self.finished_at = Some(SystemTime::now());
                }
            }
            ToolStatus::Pending | ToolStatus::Confirmation => {}
        }
    }

    /// `Message.AppendToolOutput`: live tool output accumulates in
    /// `content`; past [`MAX_LIVE_TOOL_OUTPUT_SIZE`] bytes the head is
    /// replaced by the truncation label, keeping the tail.
    ///
    /// Go slices raw bytes and may split a rune; Rust rounds the tail start
    /// forward to the next `char` boundary, so the result is always valid
    /// UTF-8 within the same size bound.
    pub fn append_tool_output(&mut self, output: &str) {
        if output.is_empty() {
            return;
        }
        let mut combined = self.content.clone();
        combined.push_str(&expand_tabs(output));
        if combined.len() <= MAX_LIVE_TOOL_OUTPUT_SIZE {
            self.content = combined;
            return;
        }

        let tail_size = MAX_LIVE_TOOL_OUTPUT_SIZE - LIVE_TOOL_OUTPUT_TRUNCATED_LABEL.len();
        let mut start = combined.len() - tail_size;
        while !combined.is_char_boundary(start) {
            start += 1;
        }
        self.content = format!("{}{}", LIVE_TOOL_OUTPUT_TRUNCATED_LABEL, &combined[start..]);
    }
}

#[cfg(test)]
mod tests;
