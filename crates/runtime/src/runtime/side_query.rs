//! Port of docker-agent `pkg/runtime/side_query.go`: `/btw` side questions
//! answered from an immutable snapshot of the conversation, outside the
//! agent loop.
//!
//! Deviations:
//! - Agents hold `core::Provider`s, which cannot be cloned with option
//!   overrides, so the request goes to the agent's model as configured: Go's
//!   `WithNoThinking` / `WithMaxTokens(2048)` / `WithTextOnly` overrides are
//!   not applied (no tools are sent, and reasoning deltas are ignored).
//! - Usage accounting (`AuxiliaryUsage` on the session + store) is not
//!   ported: the session has no auxiliary-usage records yet, so `/btw` usage
//!   is not persisted. Go refuses to run when the store lacks that support.
//! - Go's server-fallback guard is absent: Rust deltas carry no
//!   `ServerFallback` marker.

use std::sync::Arc;
use std::time::Duration;

use futures::StreamExt;
use ruagent_core::chat::{FinishReason, Message as ChatMessage, MessageRole};
use ruagent_core::provider::Provider;
use ruagent_core::{Context, Error, Result};

use super::local::LocalRuntime;
use crate::compaction;
use crate::session::{conversation_items, Session, SharedSession};

const SIDE_QUERY_INSTRUCTION: &str = "Answer only the user's side question, concisely, using the conversation as background. Do not continue the main task. You have no tools and cannot inspect files or take actions. If the context does not contain the answer, say so. The conversation snapshot may omit work still in progress.";

const SIDE_QUERY_TIMEOUT: Duration = Duration::from_secs(120);
const DEFAULT_SIDE_QUERY_LIMIT: i64 = 32768;
const SIDE_QUERY_RESERVE: i64 = 4096;

fn err(msg: impl Into<String>) -> Error {
    Error::Other(anyhow::anyhow!(msg.into()))
}

/// Go `SideQuery`: an immutable context snapshot; [`SideQuery::run`] may be
/// retried without recapturing history.
pub struct SideQuery {
    pub model: String,
    rt: LocalRuntime,
    provider: Arc<dyn Provider>,
    messages: Vec<ChatMessage>,
}

impl std::fmt::Debug for SideQuery {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SideQuery")
            .field("model", &self.model)
            .field("messages", &self.messages.len())
            .finish()
    }
}

impl SideQuery {
    /// Go `SideQuery.Run`: answers `question` against the snapshot,
    /// streaming content through `emit`. Each call is an independent request.
    pub async fn run(
        &self,
        ctx: &Context,
        question: &str,
        emit: &(dyn Fn(&str) + Send + Sync),
    ) -> Result<()> {
        if question.trim().is_empty() {
            return Err(err("a side question is required"));
        }
        // A separate conversation identity also isolates provider-side caches.
        let ctx = ruagent_platform::httpclient::context_with_session_id(
            &ctx.child(),
            uuid::Uuid::new_v4().to_string(),
        );
        let outcome = tokio::time::timeout(SIDE_QUERY_TIMEOUT, self.stream(&ctx, question, emit))
            .await
            .unwrap_or_else(|_| Err(err("context deadline exceeded")));
        ctx.cancel.cancel();
        outcome
    }

    async fn stream(
        &self,
        ctx: &Context,
        question: &str,
        emit: &(dyn Fn(&str) + Send + Sync),
    ) -> Result<()> {
        let limit = self.rt.context_limit(ctx, &self.provider.id()).await;
        let (prompt, reduced) = fit_side_query(&self.messages, question, limit)?;
        if reduced {
            emit("*Using reduced conversation context.*\n\n");
        }
        let mut stream = self
            .provider
            .create_chat_completion_stream(ctx, &prompt, &[])
            .await?;
        let mut content = String::new();
        while let Some(response) = stream.next().await {
            if ctx.is_cancelled() {
                return Err(err("context canceled"));
            }
            let response = response?;
            let Some(choice) = response.choices.first() else {
                continue;
            };
            if !choice.delta.tool_calls.is_empty() || choice.delta.function_call.is_some() {
                return Err(err("side questions cannot call tools"));
            }
            if !choice.delta.content.is_empty() {
                content.push_str(&choice.delta.content);
                emit(&choice.delta.content);
            }
            if choice.finish_reason == Some(FinishReason::Length) {
                return Err(err("answer reached the output limit"));
            }
        }
        if content.trim().is_empty() {
            return Err(err("model returned an empty answer"));
        }
        Ok(())
    }
}

impl LocalRuntime {
    /// Go `PrepareSideQuery`: snapshots the conversation for `/btw`; never
    /// enters the agent loop or touches the foreground operation.
    pub async fn prepare_side_query_snapshot(
        &self,
        _ctx: &Context,
        sess: &SharedSession,
    ) -> Result<SideQuery> {
        let a = self.current_agent();
        if a.has_harness() {
            return Err(err("/btw requires a local model-backed session"));
        }
        let provider = a
            .model()
            .ok_or_else(|| err("no model available for /btw"))?;
        let (items, state) = {
            let s = sess.read().map_err(|_| err("session lock poisoned"))?;
            (
                conversation_items(&s.messages).to_vec(),
                s.instruction_context_snapshot(),
            )
        };
        let mut snapshot = Session::new();
        snapshot.messages = items;
        // An unfinished reply still has a conversation position referenced
        // by summaries: drop its message, keep the item.
        for item in &mut snapshot.messages {
            let unfinished = item.message.as_ref().is_some_and(|m| {
                m.message.role == MessageRole::Assistant
                    && m.message.finish_reason.is_none()
                    && m.message.usage.is_none()
            });
            if unfinished {
                item.message = None;
            }
        }
        let (history, _) = snapshot.get_messages_with_instruction_context(&a, state.as_ref());
        Ok(SideQuery {
            model: provider.id().to_string(),
            rt: self.clone(),
            provider,
            messages: side_query_messages(&history),
        })
    }
}

/// Go `sideQueryMessages`: flattens historical tool traffic into reference
/// text, never provider continuation state.
fn side_query_messages(history: &[ChatMessage]) -> Vec<ChatMessage> {
    let mut messages = vec![text_message(MessageRole::System, SIDE_QUERY_INSTRUCTION)];
    for msg in history {
        let mut content = msg.content.clone();
        for part in &msg.multi_content {
            if !part.text.is_empty() {
                content.push('\n');
                content.push_str(&part.text);
            }
        }
        if content.trim().is_empty() {
            continue;
        }
        let (role, content) = match msg.role {
            MessageRole::System => (
                MessageRole::User,
                format!("Agent instructions (background):\n{content}"),
            ),
            MessageRole::Tool => (
                MessageRole::User,
                format!("Completed tool result (background):\n{content}"),
            ),
            role => (role, content),
        };
        messages.push(text_message(role, &content));
    }
    messages
}

fn text_message(role: MessageRole, content: &str) -> ChatMessage {
    ChatMessage {
        role,
        content: content.to_string(),
        ..Default::default()
    }
}

/// Go `fitSideQuery`: drops the oldest history (after the instruction) until
/// the prompt fits the window minus a reply reserve.
fn fit_side_query(
    history: &[ChatMessage],
    question: &str,
    limit: i64,
) -> Result<(Vec<ChatMessage>, bool)> {
    let mut prompt = history.to_vec();
    prompt.push(text_message(
        MessageRole::User,
        &format!("Side question (answer only this):\n{question}"),
    ));
    let limit = if limit <= 0 {
        DEFAULT_SIDE_QUERY_LIMIT
    } else {
        limit
    };
    let budget = limit - SIDE_QUERY_RESERVE;
    let mut total: i64 = prompt.iter().map(compaction::estimate_message_tokens).sum();
    let mut reduced = false;
    while total > budget && prompt.len() > 2 {
        total -= compaction::estimate_message_tokens(&prompt[1]);
        prompt.remove(1);
        reduced = true;
    }
    if total > budget {
        return Err(err("side question exceeds the model's context window"));
    }
    Ok((prompt, reduced))
}
