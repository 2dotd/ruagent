//! Port of the `FilesystemToolset` layer of docker-agent
//! `pkg/acp/filesystem.go` (lines 20-104, 216-491): the builtin filesystem
//! toolset with `read_file`, `read_multiple_files`, `write_file` and
//! `edit_file` routed through the ACP client (`fs/read_text_file`,
//! `fs/write_text_file`), contained to the session's workspace roots.
//! Tools the client cannot serve are hidden; every other tool keeps the
//! local implementation.
//!
//! Deviations:
//! - Go's `withSessionID` context key is the [`AcpSessionId`] context
//!   value, set on the run context by `runAgent`.
//! - Go holds `*Agent`; this holds a `Weak<Agent>` (the agent's team owns
//!   the toolset, registry.rs has the same cycle note).
//! - `edit_file`'s presentation-only `fileChange` is recorded under the
//!   tool call ID instead of in the result `meta` (which is serialized and
//!   would persist the file contents); the completion builder takes it.

use std::any::{Any, TypeId};
use std::collections::HashMap;
use std::path::Path;
use std::sync::{Arc, Mutex, OnceLock, Weak};

use async_trait::async_trait;
use ruagent_core::tools::{Tool, ToolCall, ToolCallResult, ToolHandler, ToolRuntime, ToolSet};
use ruagent_core::{Context, Error, Result};
use ruagent_tools::builtin::filesystem::types::{
    count_matches_up_to, parse_edit_file_args, validate_read_file_range, ReadFileArgs,
    ReadFileMeta, ReadMultipleFilesArgs, ReadMultipleFilesMeta, WriteFileArgs,
};
use ruagent_tools::builtin::filesystem::{
    FilesystemToolSet, TOOL_NAME_EDIT_FILE, TOOL_NAME_READ_FILE, TOOL_NAME_READ_MULTIPLE_FILES,
    TOOL_NAME_WRITE_FILE,
};

use crate::agent::{path_roots, Agent};
use crate::filesystem::resolve_path_in_roots;
use crate::sdk::agent::AgentSideConnection;
use crate::sdk::types_gen::{ReadTextFileRequest, WriteTextFileRequest};

/// Go `sessionIDKey` (filesystem.go:22): the ACP session a tool call runs
/// for.
#[derive(Debug, Clone)]
pub struct AcpSessionId(pub String);

/// Go `getSessionID` (filesystem.go:30).
pub fn get_session_id(ctx: &Context) -> Option<&str> {
    ctx.value::<AcpSessionId>().map(|id| id.0.as_str())
}

const READ_FILE_DESCRIPTION: &str = "Read a text file through the ACP client, including unsaved editor content. By default the complete file is returned; optional line (1-based start line) and limit (maximum number of lines) select a line range.";
const READ_MULTIPLE_FILES_DESCRIPTION: &str = "Read multiple text files through the ACP client, including unsaved editor content. Results are returned in input order, with per-file errors.";

/// Go `FilesystemToolset` (filesystem.go:36-41).
pub struct FilesystemToolset {
    base: Arc<FilesystemToolSet>,
    agent: Weak<Agent>,
    working_dir: String,
    /// Handlers hold an owned handle to the toolset.
    me: Weak<FilesystemToolset>,
}

impl FilesystemToolset {
    pub fn new(base: Arc<FilesystemToolSet>, agent: Weak<Agent>, working_dir: String) -> Arc<Self> {
        Arc::new_cyclic(|me| Self {
            base,
            agent,
            working_dir,
            me: me.clone(),
        })
    }
}

#[derive(Clone, Copy)]
enum Op {
    Read,
    ReadMultiple,
    Write,
    Edit,
}

struct Handler {
    toolset: Arc<FilesystemToolset>,
    op: Op,
}

#[async_trait]
impl ToolHandler for Handler {
    async fn call(
        &self,
        ctx: &Context,
        call: &ToolCall,
        _: &dyn ToolRuntime,
    ) -> Result<ToolCallResult> {
        let t = &self.toolset;
        match self.op {
            Op::Read => t.handle_read_file(ctx, call).await,
            Op::ReadMultiple => t.handle_read_multiple_files(ctx, call).await,
            Op::Write => t.handle_write_file(ctx, call).await,
            Op::Edit => t.handle_edit_file(ctx, call).await,
        }
    }
}

#[async_trait]
impl ToolSet for FilesystemToolset {
    /// Go `(*FilesystemToolset).Tools` (filesystem.go:55-92).
    async fn tools(&self, ctx: &Context) -> Result<Vec<Tool>> {
        let base_tools = self.base.tools(ctx).await?;
        let agent = self.agent.upgrade();
        let can_read = agent.as_ref().is_some_and(|a| a.supports_client_read());
        let can_write = agent.as_ref().is_some_and(|a| a.supports_client_write());
        let me = self.me.upgrade();
        let mut available = Vec::with_capacity(base_tools.len());
        for mut tool in base_tools {
            let op = match tool.name.as_str() {
                TOOL_NAME_READ_FILE if can_read => {
                    tool.description = READ_FILE_DESCRIPTION.into();
                    Some(Op::Read)
                }
                TOOL_NAME_READ_MULTIPLE_FILES if can_read => {
                    tool.description = READ_MULTIPLE_FILES_DESCRIPTION.into();
                    Some(Op::ReadMultiple)
                }
                TOOL_NAME_WRITE_FILE if can_write => Some(Op::Write),
                TOOL_NAME_EDIT_FILE if can_read && can_write => Some(Op::Edit),
                TOOL_NAME_READ_FILE
                | TOOL_NAME_READ_MULTIPLE_FILES
                | TOOL_NAME_WRITE_FILE
                | TOOL_NAME_EDIT_FILE => continue,
                _ => None,
            };
            if let (Some(op), Some(toolset)) = (op, me.clone()) {
                tool.handler = Some(Arc::new(Handler { toolset, op }));
            }
            available.push(tool);
        }
        Ok(available)
    }

    fn provide(self: Arc<Self>, cap: TypeId) -> Option<Box<dyn Any + Send + Sync>> {
        Arc::clone(&self.base).provide(cap)
    }

    fn unwrap_toolset(&self) -> Option<Arc<dyn ToolSet>> {
        Some(Arc::clone(&self.base) as Arc<dyn ToolSet>)
    }
}

fn parse_error(err: impl std::fmt::Display) -> Error {
    Error::Other(anyhow::anyhow!("failed to parse arguments: {err}"))
}

impl FilesystemToolset {
    fn agent(&self) -> std::result::Result<Arc<Agent>, String> {
        self.agent
            .upgrade()
            .ok_or_else(|| "ACP agent not configured".to_string())
    }

    fn conn(agent: &Agent) -> std::result::Result<Arc<AgentSideConnection>, String> {
        agent
            .connection_opt()
            .ok_or_else(|| "ACP connection not set".to_string())
    }

    /// Go `(*FilesystemToolset).resolvePathForSession` (filesystem.go:103-123):
    /// the base toolset's ignore/allow/deny checks, then containment in
    /// the session's workspace roots.
    fn resolve_path_for_session(
        &self,
        ctx: &Context,
        user_path: &str,
    ) -> std::result::Result<String, String> {
        let session_id = get_session_id(ctx).ok_or("session ID not found in context")?;
        let agent = self.agent()?;
        let acp_sess = agent
            .get_session(session_id)
            .ok_or_else(|| format!("session {session_id} not found"))?;
        let checked = self.base.resolve_and_check_path(user_path)?;
        let checked = checked.to_string_lossy();
        let dirs = acp_sess.additional_dirs.lock().unwrap().clone();
        let (working_dir, roots) = {
            let sess = acp_sess.shared_session.read().unwrap();
            path_roots(&acp_sess.working_dir, Some(&sess), &dirs, &self.working_dir)
        };
        let roots: Vec<&str> = roots.iter().map(String::as_str).collect();
        resolve_path_in_roots(&checked, &working_dir, &roots).map_err(|e| e.to_string())
    }

    async fn read(
        &self,
        ctx: &Context,
        agent: &Agent,
        session_id: &str,
        path: &str,
        line: Option<i64>,
        limit: Option<i64>,
    ) -> std::result::Result<String, String> {
        let conn = Self::conn(agent)?;
        conn.read_text_file(
            ctx,
            ReadTextFileRequest {
                meta: crate::trace_context::trace_meta(ctx, None),
                limit,
                line,
                path: path.to_string(),
                session_id: session_id.to_string(),
            },
        )
        .await
        .map(|resp| resp.content)
        .map_err(|e| e.to_string())
    }

    async fn write(
        &self,
        ctx: &Context,
        agent: &Agent,
        session_id: &str,
        path: &str,
        content: String,
    ) -> std::result::Result<(), String> {
        let conn = Self::conn(agent)?;
        conn.write_text_file(
            ctx,
            WriteTextFileRequest {
                meta: crate::trace_context::trace_meta(ctx, None),
                content,
                path: path.to_string(),
                session_id: session_id.to_string(),
            },
        )
        .await
        .map(|_| ())
        .map_err(|e| e.to_string())
    }

    /// Go `handleReadFile` (filesystem.go:216-247).
    async fn handle_read_file(&self, ctx: &Context, call: &ToolCall) -> Result<ToolCallResult> {
        let args: ReadFileArgs = call.parse_arguments().map_err(parse_error)?;
        if let Err(err) = validate_read_file_range(args.line, args.limit) {
            return Ok(ToolCallResult::error(format!("Error: {err}")));
        }
        let Some(session_id) = get_session_id(ctx) else {
            return Ok(ToolCallResult::error(
                "Error: session ID not found in context",
            ));
        };
        let agent = match self.agent() {
            Ok(agent) if agent.supports_client_read() => agent,
            _ => {
                return Ok(ToolCallResult::error(
                    "Error: ACP client does not support reading files",
                ))
            }
        };
        let resolved = match self.resolve_path_for_session(ctx, &args.path) {
            Ok(path) => path,
            Err(err) => return Ok(ToolCallResult::error(format!("Error: {err}"))),
        };
        Ok(
            match self
                .read(ctx, &agent, session_id, &resolved, args.line, args.limit)
                .await
            {
                Ok(content) => ToolCallResult::success(content),
                Err(err) => ToolCallResult::error(format!("Error reading file: {err}")),
            },
        )
    }

    /// Go `handleReadMultipleFiles` (filesystem.go:249-312).
    async fn handle_read_multiple_files(
        &self,
        ctx: &Context,
        call: &ToolCall,
    ) -> Result<ToolCallResult> {
        let args: ReadMultipleFilesArgs = call.parse_arguments().map_err(parse_error)?;
        let canceled = || Error::Other(anyhow::anyhow!("context canceled"));
        if ctx.is_cancelled() {
            return Err(canceled());
        }
        let Some(session_id) = get_session_id(ctx) else {
            return Ok(ToolCallResult::error(
                "Error: session ID not found in context",
            ));
        };
        let agent = match self.agent() {
            Ok(agent) if agent.supports_client_read() => agent,
            _ => {
                return Ok(ToolCallResult::error(
                    "Error: ACP client does not support reading files",
                ))
            }
        };
        #[derive(serde::Serialize)]
        struct PathContent {
            path: String,
            content: String,
        }
        let mut contents = Vec::with_capacity(args.paths.len());
        let mut meta = ReadMultipleFilesMeta::default();
        for path in &args.paths {
            if ctx.is_cancelled() {
                return Err(canceled());
            }
            let result = match self.resolve_path_for_session(ctx, path) {
                Ok(resolved) => {
                    // The SDK can send a request even when ctx is canceled.
                    if ctx.is_cancelled() {
                        return Err(canceled());
                    }
                    self.read(ctx, &agent, session_id, &resolved, None, None)
                        .await
                }
                Err(err) => Err(err),
            };
            if ctx.is_cancelled() {
                return Err(canceled());
            }
            let mut entry = ReadFileMeta {
                path: path.clone(),
                ..Default::default()
            };
            let content = match result {
                Ok(content) => {
                    entry.line_count = content.matches('\n').count() + 1;
                    content
                }
                Err(err) => {
                    entry.error = err.clone();
                    err
                }
            };
            contents.push(PathContent {
                path: path.clone(),
                content,
            });
            meta.files.push(entry);
        }
        let output = if args.json {
            match serde_json::to_string(&contents) {
                Ok(encoded) => encoded,
                Err(err) => {
                    return Ok(ToolCallResult::error(format!(
                        "Error formatting JSON: {err}"
                    )))
                }
            }
        } else {
            contents
                .iter()
                .map(|c| format!("=== {} ===\n{}\n\n", c.path, c.content))
                .collect()
        };
        let mut result = ToolCallResult::success(output);
        result.meta = serde_json::to_value(&meta).ok();
        Ok(result)
    }

    /// Go `handleWriteFile` (filesystem.go:368-401).
    async fn handle_write_file(&self, ctx: &Context, call: &ToolCall) -> Result<ToolCallResult> {
        let args: WriteFileArgs = call.parse_arguments().map_err(parse_error)?;
        let Some(session_id) = get_session_id(ctx) else {
            return Ok(ToolCallResult::error(
                "Error: session ID not found in context",
            ));
        };
        let agent = match self.agent() {
            Ok(agent) if agent.supports_client_write() => agent,
            _ => {
                return Ok(ToolCallResult::error(
                    "Error: ACP client does not support writing files",
                ))
            }
        };
        let resolved = match self.resolve_path_for_session(ctx, &args.path) {
            Ok(path) => path,
            Err(err) => return Ok(ToolCallResult::error(format!("Error: {err}"))),
        };
        if let Err(err) = self
            .write(ctx, &agent, session_id, &resolved, args.content)
            .await
        {
            return Ok(ToolCallResult::error(format!("Error writing file: {err}")));
        }
        if let Err(err) = self
            .base
            .execute_post_edit_commands(ctx, Path::new(&resolved))
            .await
        {
            return Ok(ToolCallResult::error(format!(
                "File written successfully but post-edit command failed: {err}"
            )));
        }
        Ok(ToolCallResult::success("File written successfully"))
    }

    /// Go `handleEditFile` (filesystem.go:403-491).
    async fn handle_edit_file(&self, ctx: &Context, call: &ToolCall) -> Result<ToolCallResult> {
        let data = if call.function.arguments.is_empty() {
            "{}"
        } else {
            call.function.arguments.as_str()
        };
        let args = parse_edit_file_args(data.as_bytes()).map_err(parse_error)?;
        let Some(session_id) = get_session_id(ctx) else {
            return Ok(ToolCallResult::error(
                "Error: session ID not found in context",
            ));
        };
        let agent = match self.agent() {
            Ok(agent) if agent.supports_client_read() && agent.supports_client_write() => agent,
            _ => {
                return Ok(ToolCallResult::error(
                    "Error: ACP client does not support editing files",
                ))
            }
        };
        let resolved = match self.resolve_path_for_session(ctx, &args.path) {
            Ok(path) => path,
            Err(err) => return Ok(ToolCallResult::error(format!("Error: {err}"))),
        };
        let original = match self
            .read(ctx, &agent, session_id, &resolved, None, None)
            .await
        {
            Ok(content) => content,
            Err(err) => return Ok(ToolCallResult::error(format!("Error reading file: {err}"))),
        };
        let read_path = resolved.clone();
        let mut modified = original.clone();
        for (i, edit) in args.edits.iter().enumerate() {
            // An empty oldText would match at offset 0 and silently prepend.
            if edit.old_text.is_empty() {
                return Ok(ToolCallResult::error(format!(
                    "Edit {} failed: oldText must not be empty",
                    i + 1
                )));
            }
            match count_matches_up_to(&modified, &edit.old_text, 2) {
                0 => {
                    return Ok(ToolCallResult::error(format!(
                        "Edit {} failed: old text not found",
                        i + 1
                    )))
                }
                1 => {}
                _ => {
                    return Ok(ToolCallResult::error(format!(
                        "Edit {} failed: old text matches more than once; include more surrounding context so it matches exactly once",
                        i + 1
                    )))
                }
            }
            modified = modified.replacen(&edit.old_text, &edit.new_text, 1);
        }
        // Re-check: the workspace may have changed during the read.
        let resolved = match self.resolve_path_for_session(ctx, &resolved) {
            Ok(path) => path,
            Err(err) => return Ok(ToolCallResult::error(format!("Error: {err}"))),
        };
        let change_target = modified.clone();
        if let Err(err) = self
            .write(ctx, &agent, session_id, &resolved, modified)
            .await
        {
            return Ok(ToolCallResult::error(format!("Error writing file: {err}")));
        }
        if let Err(err) = self
            .base
            .execute_post_edit_commands(ctx, Path::new(&resolved))
            .await
        {
            return Ok(ToolCallResult::error(format!(
                "File edited successfully but post-edit command failed: {err}"
            )));
        }
        if !self.base.has_post_edit_commands() && read_path == resolved {
            if let Some(change) = captured_file_change(&resolved, &original, &change_target) {
                record_file_change(&call.id, change);
            }
        }
        Ok(ToolCallResult::success("File edited successfully"))
    }
}

/// Go `fileChange`: presentation-only, so it travels beside the tool result
/// (keyed by tool call ID) instead of in the serialized `meta`, which would
/// persist the file contents.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileChange {
    pub path: String,
    pub old_text: Option<String>,
    pub new_text: String,
}

/// Go `maxFileDiffBytes`.
const MAX_FILE_DIFF_BYTES: usize = 1 << 20;

/// Bound of the pending-change table: completions normally take their entry
/// at once; this only caps entries whose completion never arrives.
const MAX_PENDING_FILE_CHANGES: usize = 1024;

fn pending_file_changes() -> &'static Mutex<HashMap<String, FileChange>> {
    static PENDING: OnceLock<Mutex<HashMap<String, FileChange>>> = OnceLock::new();
    PENDING.get_or_init(Default::default)
}

fn record_file_change(tool_call_id: &str, change: FileChange) {
    if tool_call_id.is_empty() {
        return;
    }
    let mut pending = pending_file_changes()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    if pending.len() < MAX_PENDING_FILE_CHANGES || pending.contains_key(tool_call_id) {
        pending.insert(tool_call_id.to_string(), change);
    }
}

/// The edit diff recorded for a tool call, removed on read.
pub(crate) fn take_file_change(tool_call_id: &str) -> Option<FileChange> {
    pending_file_changes()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .remove(tool_call_id)
}

/// Go `capturedFileChange`: the edit's diff, unless its JSON encoding would
/// exceed [`MAX_FILE_DIFF_BYTES`].
pub(crate) fn captured_file_change(path: &str, before: &str, after: &str) -> Option<FileChange> {
    // Include JSON escaping in the cap before allocating the encoded snapshot.
    let mut remaining =
        MAX_FILE_DIFF_BYTES - r#"{"type":"diff","path":"","oldText":"","newText":""}"#.len();
    for part in [path, before, after] {
        remaining = consume_json_string_budget(part, remaining)?;
    }
    Some(FileChange {
        path: path.to_string(),
        old_text: Some(before.to_string()),
        new_text: after.to_string(),
    })
}

/// Go `consumeJSONStringBudget`: the budget left after `text`'s JSON string
/// encoding (Go's `encoding/json` escaping: `<`, `>`, `&`, U+2028 and
/// U+2029 as `\uXXXX`), or `None` when it does not fit. Rust strings are
/// valid UTF-8, so Go's invalid-rune rejection cannot arise.
pub(crate) fn consume_json_string_budget(text: &str, remaining: usize) -> Option<usize> {
    if text.len() > remaining {
        return None;
    }
    let mut remaining = remaining;
    for c in text.chars() {
        let cost = match c {
            '"' | '\\' | '\n' | '\r' | '\t' | '\u{8}' | '\u{c}' => 2,
            c if (c as u32) < 0x20 || c == '<' || c == '>' || c == '&' => 6,
            '\u{2028}' | '\u{2029}' => 6,
            c => c.len_utf8(),
        };
        remaining = remaining.checked_sub(cost)?;
    }
    Some(remaining)
}
