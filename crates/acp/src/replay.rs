//! Port of docker-agent `pkg/acp/replay.go` — the LoadSession replay layer:
//! the stored transcript is re-emitted as `session/update` notifications
//! without executing anything (no runtime run, no tool calls).
//!
//! - `replayLoadedSession` (replay.go:37-63) — the load entry: re-read the
//!   stored session, replay its history, emit the available commands.
//! - `historicalCalls` (replay.go:83-118) — pair stored assistant tool calls
//!   with their tool results by occurrence within each stored session.
//! - `replayHistory` (replay.go:120-190) — the recursive item walk.
//! - `replayMessageContent` / `replayText` / `sendReplayUpdate` /
//!   `sendReplayPlan` (replay.go:192-337) — the wire emitters with the
//!   size/frame bounds.
//!
//! Deviations:
//! - Go keys `historicalCalls` by `*session.Message` pointer identity; the
//!   Rust port owns the cloned history slice, so the maps key by item index
//!   over a pool of owned call states (same matching semantics: within each
//!   stored session, by occurrence, never by mutable agent identity).
//! - Go's `stored.Clone()` guards a shared `*session.Session`; the Rust
//!   store's `get_session` already hands back an owned snapshot.
//! - The text chunking walks `is_char_boundary` instead of Go's
//!   `utf8.RuneStart` probes — the same byte offsets, Rust-idiomatic.

use std::collections::HashMap;
use std::sync::{Arc, Weak};

use base64::engine::general_purpose::STANDARD as BASE64;
use base64::Engine;
use ruagent_core::chat::{is_image_mime_type, sanitize_display_name, MessagePartType, MessageRole};
use ruagent_core::tools::Tool;
use ruagent_core::Context;
use ruagent_runtime::session::{Item, Message as SessionMessage, Session as RuntimeSession};
use serde_json::json;
use uuid::Uuid;

use crate::agent::{internal_error, Agent, Session};
use crate::message_ids::{identified_text, message_display_id, with_message_id};
use crate::sdk::errors::RequestError;
use crate::sdk::helpers::{
    audio_block, image_block, resource_block, start_tool_call, text_block, tool_content,
    update_agent_message, update_agent_message_text, update_agent_thought_text, update_tool_call,
    update_user_message, update_user_message_text, with_start_content, with_start_kind,
    with_start_status, with_update_content, with_update_status, ToolCallStartOpt,
};
use crate::sdk::types_gen::{
    BlobResourceContents, ContentBlock, EmbeddedResourceResource, SessionNotification,
    SessionToolCallUpdate, SessionUpdate, SessionUpdateToolCall, ToolCallContent, ToolCallStatus,
    ToolKind,
};
use crate::tool_name::tool_name_meta;
use crate::toolcall::{build_plan_update_from_todos, determine_tool_kind, is_todo_tool};

/// Go `replayTextChunkBytes` (replay.go:24).
pub const REPLAY_TEXT_CHUNK_BYTES: usize = 64 << 10;
/// Go `maxReplayUpdateBytes` (replay.go:25).
pub const MAX_REPLAY_UPDATE_BYTES: usize = 1 << 20;
/// Go `replayPlanEntryBytes` (replay.go:26).
pub const REPLAY_PLAN_ENTRY_BYTES: usize = 4 << 10;

/// Go `errReplayUpdateTooLarge` (replay.go:28): the sentinel a too-large
/// encoded update fails with. Only [`Agent::send_replay_plan`] consumes it
/// (truncate-then-skip); every other caller surfaces it as the internal
/// error below.
pub const ERR_REPLAY_UPDATE_TOO_LARGE: &str = "historical update exceeds replay size limit";

/// Whether `result` is the [`ERR_REPLAY_UPDATE_TOO_LARGE`] sentinel in the
/// [`internal_error`] shape (-32603, `{"error": sentinel}` data).
fn is_replay_update_too_large(result: &Result<(), RequestError>) -> bool {
    matches!(
        result,
        Err(err) if err.code == -32603
            && err.data == Some(json!({"error": ERR_REPLAY_UPDATE_TOO_LARGE}))
    )
}

impl Agent {
    /// Go `(*Agent).replayLoadedSession` (replay.go:37-63): replay the
    /// stored transcript of a registered session, then emit the available
    /// commands. `s` is the registered [`Arc<Session>`] — the error path's
    /// close guards on pointer equality, like Go's `a.sessions[s.id] == s`.
    pub(crate) async fn replay_loaded_session(
        &self,
        ctx: &Context,
        s: &Arc<Session>,
    ) -> Result<(), RequestError> {
        let result = self.replay_loaded_session_inner(ctx, s).await;
        if let Err(err) = &result {
            // Go's defer (replay.go:40-49): `closeSessionLocked` when this
            // session is still the registered one. The cleanup runs
            // detached: it waits for the turn token this replay holds, so
            // joining here would deadlock (Go's comment).
            let registered = {
                let mut sessions = self.sessions.lock().unwrap();
                let registered = sessions
                    .get(&s.id)
                    .is_some_and(|existing| Arc::ptr_eq(existing, s));
                if registered {
                    sessions.remove(&s.id);
                }
                registered
            };
            if registered {
                s.mark_closed();
                let s = Arc::clone(s);
                let ctx = ctx.without_cancel();
                tokio::spawn(async move {
                    if let Err(err) = s.cleanup(&ctx).await {
                        tracing::warn!(%err, session_id = %s.id, "ACP session cleanup failed");
                    }
                });
            }
            tracing::debug!(%err, session_id = %s.id, "replay failed; session closed");
        }
        result
    }

    /// The body of [`Agent::replay_loaded_session`].
    async fn replay_loaded_session_inner(
        &self,
        ctx: &Context,
        s: &Session,
    ) -> Result<(), RequestError> {
        if ctx.is_cancelled() {
            return Err(RequestError::request_cancelled(None));
        }
        let conn: Option<Arc<crate::sdk::agent::AgentSideConnection>> = {
            let conn = self.conn.lock().unwrap();
            conn.as_ref().and_then(Weak::upgrade)
        };
        if conn.is_none() {
            return Err(internal_error("ACP connection not configured"));
        }
        // Go: `stored, err := a.sessionStore.GetSession(ctx, s.id)` — the
        // Rust store returns the owned snapshot directly (no Clone needed).
        let stored = self
            .session_store
            .get_session(&s.id)
            .await
            .map_err(|e| internal_error(&format!("reading replay history: {e}")))?;
        self.replay_history(ctx, s, &stored).await?;
        self.emit_available_commands(ctx, s).await?;
        if ctx.is_cancelled() {
            return Err(RequestError::request_cancelled(None));
        }
        Ok(())
    }

    /// Go `(*Agent).replayHistory` (replay.go:120-190): walk the stored
    /// items (sub-sessions first, recursively), re-emitting each as
    /// session updates. Stored messages are display-only: implicit
    /// messages, system messages, and tool-call arguments never reach the
    /// wire. Boxed: the recursive sub-session walk makes the async fn
    /// infinitely sized.
    fn replay_history<'s>(
        &'s self,
        ctx: &'s Context,
        s: &'s Session,
        history: &'s RuntimeSession,
    ) -> std::pin::Pin<Box<dyn std::future::Future<Output = Result<(), RequestError>> + Send + 's>>
    {
        Box::pin(async move {
            let calls = historical_calls(&history.messages);
            for (position, item) in history.messages.iter().enumerate() {
                if ctx.is_cancelled() {
                    return Err(RequestError::request_cancelled(None));
                }
                if let Some(sub) = &item.sub_session {
                    self.replay_history(ctx, s, sub).await?;
                }
                if let Some(err) = &item.error {
                    let id = message_display_id(
                        &history.id,
                        &format!("legacy-error:{position}"),
                        "content",
                    );
                    self.replay_text(
                        ctx,
                        &s.id,
                        &format!("Error: {}", err.message),
                        &identified_text(&id, update_agent_message_text),
                    )
                    .await?;
                }
                let Some(msg) = item.message.as_ref() else {
                    continue;
                };
                if msg.implicit {
                    continue;
                }
                match msg.message.role {
                    MessageRole::User | MessageRole::Assistant => {
                        let logical = if msg.message.message_id.is_empty() {
                            format!("legacy-item:{position}")
                        } else {
                            msg.message.message_id.clone()
                        };
                        let content_id = message_display_id(&history.id, &logical, "content");
                        let thought_id = message_display_id(&history.id, &logical, "thought");
                        if msg.message.role == MessageRole::Assistant {
                            self.replay_text(
                                ctx,
                                &s.id,
                                &msg.message.reasoning_content,
                                &identified_text(&thought_id, update_agent_thought_text),
                            )
                            .await?;
                        }
                        self.replay_message_content(ctx, &s.id, &msg.message, Some(&content_id))
                            .await?;
                        if let Some(starts) = calls.starts.get(&position) {
                            for &idx in starts {
                                let state = &calls.pool[idx];
                                // Go: stored arguments precede input transforms;
                                // replaying them can leak redacted input — only
                                // the definition title and the function name
                                // reach the wire.
                                let title = [
                                    sanitize_display_name(&state.definition.annotations.title),
                                    sanitize_display_name(&state.call.function.name),
                                    "Tool call".to_string(),
                                ]
                                .into_iter()
                                .find(|t| !t.is_empty())
                                .unwrap_or_else(|| "Tool call".to_string());
                                let status = historical_status(state.result);
                                let update = historical_start_update(
                                    state,
                                    title,
                                    tool_name_meta(&state.call.function.name),
                                    determine_tool_kind(
                                        &state.call.function.name,
                                        &state.definition,
                                    ),
                                    status,
                                );
                                self.send_replay_update(ctx, &s.id, update).await?;
                            }
                        }
                    }
                    MessageRole::Tool => {
                        // Go: stored tool attachments have not passed the
                        // text-output transform contract — replay the stored
                        // text through the replay truncation only.
                        let content = vec![tool_content(text_block(replay_tool_text(
                            &msg.message.content,
                        )))];
                        let update =
                            historical_result_update(msg, calls.result_at(position), content);
                        self.send_replay_update(ctx, &s.id, update).await?;
                        if let Some(state) = calls.result_at(position) {
                            if is_todo_tool(&state.definition.name) {
                                if let Some(meta) = &msg.message.tool_result_meta {
                                    if let Some(plan) = build_plan_update_from_todos(meta) {
                                        self.send_replay_plan(ctx, &s.id, plan).await?;
                                    }
                                }
                            }
                        }
                    }
                    // Go's switch has no arm for System (nor for the other
                    // roles): stored system messages never reach the wire.
                    MessageRole::System => {}
                }
            }
            Ok(())
        })
    }

    /// Go `(*Agent).replayMessageContent` (replay.go:230-303): one stored
    /// message's content as user/agent message chunks. Multi-content parts
    /// replay as attachment blocks; anything the replay cannot carry
    /// (artifact paths, oversized inline data, non-image URLs, files)
    /// degrades to the `[Attachment: ... (content unavailable during
    /// replay)]` placeholder.
    async fn replay_message_content(
        &self,
        ctx: &Context,
        sid: &str,
        msg: &ruagent_core::chat::Message,
        message_id: Option<&str>,
    ) -> Result<(), RequestError> {
        let id = match message_id {
            Some(id) => id.to_string(),
            None => Uuid::new_v4().to_string(),
        };
        let assistant = msg.role == MessageRole::Assistant;
        let update_text = identified_text(&id, |text| {
            if assistant {
                update_agent_message_text(text)
            } else {
                update_user_message_text(text)
            }
        });
        if msg.multi_content.is_empty() {
            return self.replay_text(ctx, sid, &msg.content, &update_text).await;
        }
        for part in &msg.multi_content {
            if part.kind == Some(MessagePartType::Text) {
                self.replay_text(ctx, sid, &part.text, &update_text).await?;
                continue;
            }
            let mut name = "attachment".to_string();
            let mut block: Option<ContentBlock> = None;
            match part.kind {
                Some(MessagePartType::Document) => {
                    if let Some(doc) = &part.document {
                        let safe = sanitize_display_name(&doc.name);
                        if !safe.is_empty() {
                            name = safe;
                        }
                        if doc.source.artifact_path.is_empty() {
                            let uri = format!("urn:docker-agent:attachment:{}", Uuid::new_v4());
                            let mime_type = replay_mime(&doc.mime_type);
                            let audio = doc
                                .mime_type
                                .trim()
                                .to_ascii_lowercase()
                                .starts_with("audio/");
                            if !doc.source.inline_data.is_empty()
                                && doc.source.inline_data.len() <= MAX_REPLAY_UPDATE_BYTES / 2
                            {
                                let data = BASE64.encode(&doc.source.inline_data);
                                if audio {
                                    let (audio_mime, ok) =
                                        ruagent_platform::promptattach::audio_mime(&doc.mime_type);
                                    if ok && msg.role == MessageRole::User {
                                        block = Some(audio_block(data, audio_mime));
                                    }
                                } else if is_image_mime_type(&mime_type) {
                                    block = Some(image_block(data, mime_type));
                                } else {
                                    block = Some(resource_block(
                                        EmbeddedResourceResource::BlobResourceContents(
                                            BlobResourceContents {
                                                meta: None,
                                                blob: data,
                                                mime_type: Some(mime_type),
                                                uri,
                                            },
                                        ),
                                    ));
                                }
                            } else if doc.source.inline_data.is_empty()
                                && (!audio || !doc.source.inline_text.is_empty())
                            {
                                self.replay_text(
                                    ctx,
                                    sid,
                                    &format!("[Attachment: {name}]\n{}", doc.source.inline_text),
                                    &update_text,
                                )
                                .await?;
                                continue;
                            }
                        }
                    }
                }
                Some(MessagePartType::ImageUrl) => {
                    if let Some(image_url) = &part.image_url {
                        if image_url.url.len() <= MAX_REPLAY_UPDATE_BYTES / 2 {
                            if let Some((header, data)) = image_url.url.split_once(',') {
                                if header.starts_with("data:image/") && header.ends_with(";base64")
                                {
                                    let mime_type = header
                                        .trim_start_matches("data:")
                                        .trim_end_matches(";base64");
                                    if BASE64.decode(data).is_ok() && is_image_mime_type(mime_type)
                                    {
                                        block = Some(image_block(data, mime_type));
                                    }
                                }
                            }
                        }
                    }
                }
                // Go's switch covers Document and ImageURL only; File and
                // any other part type fall through to the placeholder.
                _ => {}
            }
            let block = block.unwrap_or_else(|| {
                text_block(format!(
                    "[Attachment: {name} (content unavailable during replay)]"
                ))
            });
            let update = if assistant {
                update_agent_message(block)
            } else {
                update_user_message(block)
            };
            self.send_replay_update(ctx, sid, with_message_id(update, &id))
                .await?;
        }
        Ok(())
    }

    /// Go `(*Agent).replayText` (replay.go:305-323): emit `text` as
    /// `replayTextChunkBytes` chunks through the identified builder. The
    /// builder is `Send + Sync`: the boxed history walk crosses awaits
    /// holding it.
    async fn replay_text(
        &self,
        ctx: &Context,
        sid: &str,
        text: &str,
        update: &(dyn Fn(String) -> SessionUpdate + Send + Sync),
    ) -> Result<(), RequestError> {
        let mut text = text;
        while !text.is_empty() {
            let mut end = text.len().min(REPLAY_TEXT_CHUNK_BYTES);
            if end < text.len() {
                while end > 0 && !text.is_char_boundary(end) {
                    end -= 1;
                }
            }
            if end == 0 {
                end = text.len().min(REPLAY_TEXT_CHUNK_BYTES);
            }
            self.send_replay_update(ctx, sid, update(text[..end].to_string()))
                .await?;
            text = &text[end..];
        }
        if ctx.is_cancelled() {
            return Err(RequestError::request_cancelled(None));
        }
        Ok(())
    }

    /// Go `(*Agent).sendReplayUpdate` (replay.go:325-337): the size-bounded
    /// send — encode first, refuse updates over [`MAX_REPLAY_UPDATE_BYTES`]
    /// with the [`ERR_REPLAY_UPDATE_TOO_LARGE`] sentinel, then notify.
    async fn send_replay_update(
        &self,
        ctx: &Context,
        sid: &str,
        update: SessionUpdate,
    ) -> Result<(), RequestError> {
        if ctx.is_cancelled() {
            return Err(RequestError::request_cancelled(None));
        }
        let encoded = serde_json::to_vec(&SessionNotification {
            meta: None,
            session_id: sid.to_string(),
            update: update.clone(),
        })
        .map_err(|e| internal_error(&format!("encoding replay update: {e}")))?;
        if encoded.len() > MAX_REPLAY_UPDATE_BYTES {
            return Err(internal_error(ERR_REPLAY_UPDATE_TOO_LARGE));
        }
        self.send_update(ctx, sid, update).await
    }

    /// Go `(*Agent).sendReplayPlan` (replay.go:213-228): shorten the
    /// entries of a plan too large to replay, and skip the plan if it still
    /// is — a plan is display only, the transcript is not.
    async fn send_replay_plan(
        &self,
        ctx: &Context,
        sid: &str,
        mut plan: SessionUpdate,
    ) -> Result<(), RequestError> {
        let mut err = self.send_replay_update(ctx, sid, plan.clone()).await;
        if is_replay_update_too_large(&err) {
            if let SessionUpdate::Plan(ref mut p) = plan {
                for entry in &mut p.entries {
                    entry.content = truncate_replay_text(
                        &entry.content,
                        REPLAY_PLAN_ENTRY_BYTES,
                        " [truncated for replay]",
                    );
                }
            }
            err = self.send_replay_update(ctx, sid, plan).await;
        }
        if is_replay_update_too_large(&err) {
            tracing::debug!(session_id = sid, "Skipping a todo plan too large to replay");
            return Ok(());
        }
        err
    }
}

/// Go `historicalToolCall` (replay.go:75-80): one stored tool call paired
/// with its (possibly missing) result.
struct HistoricalToolCall<'a> {
    /// Go `call tools.ToolCall`.
    call: ruagent_core::tools::ToolCall,
    /// Go `definition tools.Tool`.
    definition: Tool,
    /// Go `id acp.ToolCallId` — a fresh uuid per replay.
    id: String,
    /// Go `result *session.Message`: the stored tool result, when one
    /// matched this call.
    result: Option<&'a SessionMessage>,
}

/// The index-keyed shape of Go's pointer-keyed `historicalCalls` maps
/// (replay.go:83): `starts` and `results` hold pool indices.
struct HistoricalCalls<'a> {
    pool: Vec<HistoricalToolCall<'a>>,
    /// Go `starts map[*session.Message][]*historicalToolCall`: item index →
    /// the pool indices of that message's assistant tool calls.
    starts: HashMap<usize, Vec<usize>>,
    /// Go `results map[*session.Message]*historicalToolCall`: tool-result
    /// item index → the pool index of the matched call.
    results: HashMap<usize, usize>,
}

impl<'a> HistoricalCalls<'a> {
    /// Go `results[msg]` by item index.
    fn result_at(&self, item: usize) -> Option<&HistoricalToolCall<'a>> {
        self.results.get(&item).map(|&idx| &self.pool[idx])
    }
}

/// Go `historicalCalls` (replay.go:83-118): match within each stored
/// session and by occurrence, never by mutable agent identity. The
/// per-role `pending` queue clears on user/assistant messages only (Go's
/// switch); system messages leave it intact.
fn historical_calls(items: &[Item]) -> HistoricalCalls<'_> {
    let mut calls = HistoricalCalls {
        pool: Vec::new(),
        starts: HashMap::new(),
        results: HashMap::new(),
    };
    let mut pending: HashMap<String, Vec<usize>> = HashMap::new();
    for (position, item) in items.iter().enumerate() {
        let Some(msg) = item.message.as_ref() else {
            continue;
        };
        if msg.implicit {
            continue;
        }
        match msg.message.role {
            MessageRole::User => {
                pending.clear();
            }
            MessageRole::Assistant => {
                pending.clear();
                for call in &msg.message.tool_calls {
                    // Go: `definition := tools.Tool{Name: call.Function.Name}`
                    // upgraded by the first same-named stored definition.
                    let definition = msg
                        .message
                        .tool_definitions
                        .iter()
                        .find(|tool| tool.name == call.function.name)
                        .cloned()
                        .unwrap_or_else(|| Tool {
                            name: call.function.name.clone(),
                            ..Default::default()
                        });
                    calls.pool.push(HistoricalToolCall {
                        call: call.clone(),
                        definition,
                        id: Uuid::new_v4().to_string(),
                        result: None,
                    });
                    let idx = calls.pool.len() - 1;
                    calls.starts.entry(position).or_default().push(idx);
                    if !call.id.is_empty() {
                        pending.entry(call.id.clone()).or_default().push(idx);
                    }
                }
            }
            MessageRole::Tool => {
                if let Some(queue) = pending.get_mut(&msg.message.tool_call_id) {
                    if let Some(&idx) = queue.first() {
                        calls.pool[idx].result = Some(msg);
                        calls.results.insert(position, idx);
                        queue.remove(0);
                    }
                }
            }
            MessageRole::System => {}
        }
    }
    calls
}

/// Go `historicalStatus` (replay.go:192-197).
fn historical_status(result: Option<&SessionMessage>) -> ToolCallStatus {
    match result {
        None => ToolCallStatus::failed(),
        Some(msg) if msg.message.is_error => ToolCallStatus::failed(),
        Some(_) => ToolCallStatus::completed(),
    }
}

/// The wire update for a stored assistant tool call (Go replay.go:143-176).
/// Synchronous: the opt closures are not `Send`, so they never live as
/// locals across the boxed walk's awaits.
fn historical_start_update(
    state: &HistoricalToolCall,
    title: String,
    meta: Option<HashMap<String, serde_json::Value>>,
    kind: ToolKind,
    status: ToolCallStatus,
) -> SessionUpdate {
    let mut opts: Vec<ToolCallStartOpt> = vec![
        Box::new(move |tc: &mut SessionUpdateToolCall| tc.meta = meta),
        with_start_kind(kind),
        with_start_status(status),
    ];
    if state.result.is_none() {
        opts.push(with_start_content(vec![tool_content(text_block(
            "Historical tool result unavailable; execution outcome is unknown.",
        ))]));
    }
    start_tool_call(state.id.clone(), title, opts)
}

/// The wire update for a stored tool result (Go replay.go:178-188): a
/// matched call's update, or a fresh-uuid start for an unmatched result.
fn historical_result_update(
    msg: &SessionMessage,
    matched: Option<&HistoricalToolCall>,
    content: Vec<ToolCallContent>,
) -> SessionUpdate {
    match matched {
        None => start_tool_call(
            Uuid::new_v4().to_string(),
            "Tool call",
            [
                with_start_status(historical_status(Some(msg))),
                with_start_content(content),
            ],
        ),
        Some(state) => {
            let meta = tool_name_meta(&state.call.function.name);
            update_tool_call(
                state.id.clone(),
                [
                    Box::new(move |tu: &mut SessionToolCallUpdate| tu.meta = meta),
                    with_update_status(historical_status(Some(msg))),
                    with_update_content(content),
                ],
            )
        }
    }
}

/// Go `replayToolText` (replay.go:199-201).
fn replay_tool_text(text: &str) -> String {
    truncate_replay_text(
        text,
        REPLAY_TEXT_CHUNK_BYTES,
        "\n[Historical tool output truncated for replay.]",
    )
}

/// Go `truncateReplayText` (replay.go:203-211): cut at `limit` bytes on a
/// rune boundary, append `marker`.
pub fn truncate_replay_text(text: &str, limit: usize, marker: &str) -> String {
    if text.len() <= limit {
        return text.to_string();
    }
    let mut end = limit;
    while end > 0 && !text.is_char_boundary(end) {
        end -= 1;
    }
    let mut out = String::with_capacity(end + marker.len());
    out.push_str(&text[..end]);
    out.push_str(marker);
    out
}

/// Go `replayMIME` (replay.go:339-346): the parsed media type when the
/// value is short and parseable, else the octet-stream fallback.
pub fn replay_mime(value: &str) -> String {
    if value.len() <= 256 {
        if let Ok((media_type, _)) =
            ruagent_platform::promptattach::mediatype::parse_media_type(value)
        {
            return media_type;
        }
    }
    "application/octet-stream".to_string()
}
