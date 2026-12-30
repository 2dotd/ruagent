//! Port of docker-agent `pkg/runtime/side_query.go`: `/btw` side questions
//! answered from an immutable snapshot of the conversation, outside the
//! agent loop.
//!
//! Deviations:
//! - Agents hold `core::Provider`s, which cannot be cloned with option
//!   overrides, so the request goes to the agent's model as configured: Go's
//!   `WithNoThinking` / `WithMaxTokens(2048)` / `WithTextOnly` overrides are
//!   not applied (no tools are sent, and reasoning deltas are ignored).
//! - Go refuses to prepare when the store lacks `AuxiliaryUsageStore`; here
//!   such stores still answer and the usage record stays on the session
//!   (`Store::supports_auxiliary_usage`). Usage attempts are not split per
//!   serving model: the terminal usage is priced against the agent model.
//! - Go's server-fallback guard is absent: Rust deltas carry no
//!   `ServerFallback` marker.

use std::sync::Arc;
use std::time::Duration;

use futures::StreamExt;
use ruagent_core::chat::{FinishReason, Message as ChatMessage, MessageRole, Usage, UsageAttempt};
use ruagent_core::provider::Provider;
use ruagent_core::{Context, Error, Result};

use super::local::{LocalRuntime, compute_message_cost};
use crate::compaction;
use crate::session::{AuxiliaryUsage, Session, SharedSession, conversation_items};

const SIDE_QUERY_INSTRUCTION: &str = "Answer only the user's side question, concisely, using the conversation as background. Do not continue the main task. You have no tools and cannot inspect files or take actions. If the context does not contain the answer, say so. The conversation snapshot may omit work still in progress.";

const SIDE_QUERY_TIMEOUT: Duration = Duration::from_secs(120);
const SIDE_QUERY_PERSIST_TIMEOUT: Duration = Duration::from_secs(5);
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
    sess: SharedSession,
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
        let mut usage = None;
        let mut attempts = Vec::new();
        let mut stream_err = None;
        while let Some(response) = stream.next().await {
            if ctx.is_cancelled() {
                stream_err = Some(err("context canceled"));
                break;
            }
            let response = match response {
                Ok(r) => r,
                Err(e) => {
                    stream_err = Some(e);
                    break;
                }
            };
            if response.usage.is_some() {
                usage = response.usage.clone();
            }
            if !response.usage_attempts.is_empty() {
                attempts = response.usage_attempts.clone();
            }
            let Some(choice) = response.choices.first() else {
                continue;
            };
            if !choice.delta.tool_calls.is_empty() || choice.delta.function_call.is_some() {
                stream_err = Some(err("side questions cannot call tools"));
                break;
            }
            if !choice.delta.content.is_empty() {
                content.push_str(&choice.delta.content);
                emit(&choice.delta.content);
            }
            if choice.finish_reason == Some(FinishReason::Length) {
                stream_err = Some(err("answer reached the output limit"));
                break;
            }
        }
        if let Some(usage) = usage {
            if let Err(e) = self.record_usage(ctx, usage, &attempts).await {
                return Err(match stream_err {
                    Some(se) => err(format!("{se}\nsaving /btw usage: {e}")),
                    None => err(format!("saving /btw usage: {e}")),
                });
            }
        }
        if let Some(e) = stream_err {
            return Err(e);
        }
        if content.trim().is_empty() {
            return Err(err("model returned an empty answer"));
        }
        Ok(())
    }
}

impl SideQuery {
    /// Go `PrepareSideQuery` run tail: bills the side request as an
    /// [`AuxiliaryUsage`] record on the session and, when the store supports
    /// it, persists the record after the session itself.
    async fn record_usage(
        &self,
        ctx: &Context,
        mut usage: Usage,
        attempts: &[UsageAttempt],
    ) -> Result<()> {
        let id = self.provider.id();
        let def = self.rt.model_definition(ctx, &id).await;
        let mut cost = compute_message_cost(Some(&usage), def.as_ref());
        // A server fallback spread the answer across models: bill each
        // attempt at its own rates, never the repeated last-attempt usage.
        if !attempts.is_empty() {
            cost = self.rt.attempts_cost(ctx, attempts, &id).await;
            usage = Usage::default();
            for attempt in attempts.iter().filter(|a| a.billed) {
                usage.add(Some(&attempt.usage()));
            }
        }
        let record = AuxiliaryUsage {
            id: uuid::Uuid::new_v4().to_string(),
            purpose: "/btw".to_string(),
            model: id.to_string(),
            cost,
            usage: Some(usage),
        };
        let (snapshot, sid) = {
            let mut s = self
                .sess
                .write()
                .map_err(|_| err("session lock poisoned"))?;
            s.add_auxiliary_usage(&record);
            (s.clone(), s.id.clone())
        };
        let store = &self.rt.inner.session_store;
        let persist = async {
            store.update_session(&snapshot).await?;
            if store.supports_auxiliary_usage() {
                store.add_auxiliary_usage(&sid, &record).await?;
            }
            Ok::<_, Error>(())
        };
        tokio::time::timeout(SIDE_QUERY_PERSIST_TIMEOUT, persist)
            .await
            .unwrap_or_else(|_| Err(err("context deadline exceeded")))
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
            sess: sess.clone(),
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
