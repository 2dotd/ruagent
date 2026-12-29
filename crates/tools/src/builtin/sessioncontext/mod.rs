//! Port of `pkg/tools/builtin/sessioncontext`. Tool-name constants are frozen API.
//!
//! Read-only tools that let an agent discover previous sessions and pull one
//! in as context. The toolset is a metadata stub: the runtime owns the
//! handlers (Go `pkg/runtime/sessioncontext_handlers.go`) so they can reach
//! the live session store and exclude the running session.

use std::any::{Any, TypeId};
use std::fmt::Write as _;
use std::sync::Arc;

use async_trait::async_trait;
use chrono::{DateTime, FixedOffset, SecondsFormat};
use ruagent_core::chat::{Message, MessageRole};
use ruagent_core::context::Context;
use ruagent_core::tools::{Tool, ToolAnnotations, ToolSet};
use ruagent_core::Result;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use crate::capabilities::Instructable;

/// Go `ToolNameListSessions`.
pub const TOOL_NAME_LIST_SESSIONS: &str = "list_sessions";
/// Go `ToolNameReadSession`.
pub const TOOL_NAME_READ_SESSION: &str = "read_session";

/// Go `DefaultListLimit`: sessions `list_sessions` returns without a limit.
pub const DEFAULT_LIST_LIMIT: i64 = 20;
/// Go `MaxListLimit`: caps one `list_sessions` call so a large history cannot
/// flood the context window.
pub const MAX_LIST_LIMIT: i64 = 100;
/// Go `DefaultMaxChars`: bounds a rendered transcript; larger ones drop their
/// oldest messages.
pub const DEFAULT_MAX_CHARS: usize = 24000;

/// Go `ListSessionsArgs`.
#[derive(Debug, Default, Deserialize)]
pub struct ListSessionsArgs {
    #[serde(default)]
    pub limit: i64,
}

/// Go `ReadSessionArgs`.
#[derive(Debug, Default, Deserialize)]
pub struct ReadSessionArgs {
    #[serde(default)]
    pub session_id: String,
}

/// Go `MustSchemaFor[ListSessionsArgs]()`.
pub fn list_sessions_schema() -> Value {
    json!({
        "type": "object",
        "properties": {
            "limit": {
                "type": "integer",
                "description": "Maximum number of sessions to return, most recent first. Defaults to 20 and is capped at 100."
            }
        },
        "additionalProperties": false
    })
}

/// Go `MustSchemaFor[ReadSessionArgs]()`.
pub fn read_session_schema() -> Value {
    json!({
        "type": "object",
        "properties": {
            "session_id": {
                "type": "string",
                "description": "The session to read. Use an id from list_sessions, or a relative reference like '-1' (most recent), '-2' (second most recent)."
            }
        },
        "required": ["session_id"],
        "additionalProperties": false
    })
}

/// Go `SessionInfo`: the per-session payload returned by `list_sessions`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SessionInfo {
    pub id: String,
    pub title: String,
    pub created_at: String,
    pub num_messages: i64,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub starred: bool,
}

/// Go `ToolSet`.
#[derive(Debug, Default)]
pub struct SessionContextToolSet;

impl SessionContextToolSet {
    /// Go `New`.
    pub fn new() -> Arc<Self> {
        Arc::new(Self)
    }

    /// Go `CreateToolSet` (used by the toolsets registry).
    pub fn create() -> Result<Arc<Self>> {
        Ok(Self::new())
    }
}

impl Instructable for SessionContextToolSet {
    fn instructions(&self) -> String {
        "## Session Context Tools

Use this toolset to reuse work from a previous session as context, instead of asking the user to repeat it.

- `list_sessions(limit?)` returns recent sessions (most recent first) with their id, title, creation time and message count. The session you are running in is never listed.
- `read_session(session_id)` returns the conversation transcript of a previous session so you can use it as context. `session_id` accepts a concrete id from `list_sessions`, or a relative reference like `-1` (most recent), `-2` (second most recent), and so on. Long transcripts are truncated from the start, keeping the most recent messages.

Call `list_sessions` first to find the right session, then `read_session` to pull it in. Only read a session when its content is actually relevant to the current task."
            .into()
    }
}

#[async_trait]
impl ToolSet for SessionContextToolSet {
    /// Go `Tools`: metadata only, for handlers implemented by the runtime.
    async fn tools(&self, _: &Context) -> Result<Vec<Tool>> {
        Ok(vec![
            Tool {
                name: TOOL_NAME_LIST_SESSIONS.into(),
                runtime_handler: TOOL_NAME_LIST_SESSIONS.into(),
                category: "session_context".into(),
                description: "List previous sessions (most recent first) with their id, title, creation time and message count. The current session is never included.".into(),
                parameters: list_sessions_schema(),
                annotations: ToolAnnotations {
                    title: "List Sessions".into(),
                    read_only_hint: Some(true),
                    ..Default::default()
                },
                ..Default::default()
            },
            Tool {
                name: TOOL_NAME_READ_SESSION.into(),
                runtime_handler: TOOL_NAME_READ_SESSION.into(),
                category: "session_context".into(),
                description: "Read the conversation transcript of a previous session to use it as context. Accepts a concrete session id or a relative reference like '-1'. Long transcripts are truncated, keeping the most recent messages.".into(),
                parameters: read_session_schema(),
                annotations: ToolAnnotations {
                    title: "Read Session".into(),
                    read_only_hint: Some(true),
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

/// Go `ClampLimit`: non-positive falls back to the default, anything above the
/// cap is reduced to it.
pub fn clamp_limit(limit: i64) -> i64 {
    if limit <= 0 {
        return DEFAULT_LIST_LIMIT;
    }
    limit.min(MAX_LIST_LIMIT)
}

/// Go `Header`: session metadata rendered above a transcript. Go's zero
/// `time.Time` is `None`.
#[derive(Debug, Clone, Default)]
pub struct Header {
    pub id: String,
    pub title: String,
    pub created_at: Option<DateTime<FixedOffset>>,
    pub num_messages: i64,
}

/// Go `RenderTranscript`: renders a previous session as a readable
/// transcript. Past `max_chars` (bytes, as Go's `len`), the oldest messages
/// are dropped and a note records how many; `0` selects `DEFAULT_MAX_CHARS`.
pub fn render_transcript(h: &Header, msgs: &[Message], max_chars: usize) -> String {
    let max_chars = if max_chars == 0 {
        DEFAULT_MAX_CHARS
    } else {
        max_chars
    };

    let mut head = String::new();
    let title = match h.title.trim() {
        "" => "(untitled)",
        title => title,
    };
    let _ = writeln!(head, "# Session {} — {}", h.id, title);
    if let Some(created) = &h.created_at {
        let _ = writeln!(
            head,
            "Created: {}",
            created.to_rfc3339_opts(SecondsFormat::Secs, true)
        );
    }
    let _ = writeln!(head, "Messages: {}", h.num_messages);

    let blocks: Vec<String> = msgs.iter().filter_map(render_message).collect();

    // The header always stays; the newest block is kept even when it alone
    // exceeds the budget, so read_session never returns no conversation.
    let budget = max_chars as i64 - head.len() as i64;
    let mut kept = 0;
    let mut used = 0i64;
    for block in blocks.iter().rev() {
        let cost = block.len() as i64 + 1; // +1 for the joining newline
        if used + cost > budget && kept > 0 {
            break;
        }
        used += cost;
        kept += 1;
    }
    let omitted = blocks.len() - kept;

    let mut out = head;
    if omitted > 0 {
        let _ = writeln!(
            out,
            "\n[{omitted} earlier message(s) omitted to fit the context budget; showing the most recent {kept}]"
        );
    }
    for block in &blocks[blocks.len() - kept..] {
        out.push('\n');
        out.push_str(block);
        out.push('\n');
    }
    out
}

/// Go `renderMessage`: one transcript block, or `None` for a message that
/// carries nothing worth showing.
fn render_message(m: &Message) -> Option<String> {
    let text = message_text(m);
    let content = text.trim();

    let mut b = String::new();
    match m.role {
        MessageRole::Tool => b.push_str("## tool result\n"),
        role => {
            let _ = writeln!(b, "## {}", role_name(role));
        }
    }
    if !content.is_empty() {
        b.push_str(content);
        b.push('\n');
    }
    for tc in &m.tool_calls {
        let name = if tc.function.name.is_empty() {
            "(unknown)"
        } else {
            &tc.function.name
        };
        let args = tc.function.arguments.trim();
        if args.is_empty() {
            let _ = writeln!(b, "→ called tool `{name}`");
        } else {
            let _ = writeln!(b, "→ called tool `{name}` with {args}");
        }
    }

    let rendered = b.trim_end_matches('\n');
    // A header-only block (no content, no tool calls) carries no information.
    rendered.contains('\n').then(|| rendered.to_string())
}

/// Go `string(m.Role)`.
fn role_name(role: MessageRole) -> &'static str {
    match role {
        MessageRole::System => "system",
        MessageRole::User => "user",
        MessageRole::Assistant => "assistant",
        MessageRole::Tool => "tool",
    }
}

/// Go `messageText`: the textual content, falling back to the text parts of a
/// multi-content payload when `content` is blank.
fn message_text(m: &Message) -> String {
    if !m.content.trim().is_empty() {
        return m.content.clone();
    }
    m.multi_content
        .iter()
        .map(|p| p.text.trim())
        .filter(|t| !t.is_empty())
        .collect::<Vec<_>>()
        .join("\n")
}

#[cfg(test)]
#[path = "sessioncontext_tests.rs"]
mod tests;
