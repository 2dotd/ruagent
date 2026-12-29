//! Port of docker-agent `pkg/runtime/session_compaction.go`,
//! `compaction_controller.go` (threshold checks) and the LLM strategy of
//! `pkg/runtime/compactor` (`RunLLM`, `extractMessages`,
//! `firstKeptSessionIndex`, token budgets).
//!
//! Deviations: the summary runs as one direct model call on the agent's
//! model instead of a compaction sub-runtime (provider `Clone` with
//! MaxTokens/compacting options is not in core); no native compaction,
//! background compaction, summary-overflow retries, before/after
//! compaction summaries from hooks, or `BoundToolMessages`.

use ruagent_core::chat::{Message as ChatMessage, MessageRole, Usage as ChatUsage};
use ruagent_core::{Context, Error, Result};

use super::event::{Event, EventSink};
use super::hooks;
use super::local::{LocalRuntime, compute_message_cost};
use super::streaming::handle_stream;
use crate::agent::Agent;
use crate::compaction;
use crate::session::{Item, Session, SharedSession};

pub const COMPACTION_REASON_THRESHOLD: &str = "threshold";
pub const COMPACTION_REASON_OVERFLOW: &str = "overflow";
pub const COMPACTION_REASON_MANUAL: &str = "manual";

pub const COMPACTION_OUTCOME_APPLIED: &str = "applied";
pub const COMPACTION_OUTCOME_SKIPPED: &str = "skipped";
pub const COMPACTION_OUTCOME_FAILED: &str = "failed";

/// Go `ErrCompactionInProgress`.
pub const ERR_COMPACTION_IN_PROGRESS: &str = "compaction already in progress";

/// Go `compactor.MaxSummaryTokens`.
pub const MAX_SUMMARY_TOKENS: i64 = 16_000;
const MAX_KEEP_TOKENS: i64 = 20_000;

/// Go `summaryTokenBudget`.
pub fn summary_token_budget(context_limit: i64) -> i64 {
    MAX_SUMMARY_TOKENS.min(context_limit / 4)
}

/// Go `keepTokenBudget`.
pub fn keep_token_budget(context_limit: i64) -> i64 {
    if context_limit <= 0 {
        return MAX_KEEP_TOKENS;
    }
    MAX_KEEP_TOKENS.min(context_limit / 5)
}

/// Go `firstKeptSessionIndex`.
pub fn first_kept_session_index(indices: &[usize], item_count: usize, split: usize) -> usize {
    indices.get(split).copied().unwrap_or(item_count)
}

/// Go `preCompactSourceFor`.
pub fn pre_compact_source_for(reason: &str) -> &str {
    match reason {
        COMPACTION_REASON_THRESHOLD => "auto",
        COMPACTION_REASON_OVERFLOW => "overflow",
        COMPACTION_REASON_MANUAL => "manual",
        other => other,
    }
}

/// Go `joinPrompts`.
pub fn join_prompts(a: &str, b: &str) -> String {
    match (a.is_empty(), b.is_empty()) {
        (true, _) => b.into(),
        (_, true) => a.into(),
        _ => format!("{a}\n\n{b}"),
    }
}

/// Go `compactor.extractMessages` (without the overflow-retry budget):
/// the summary request, the first kept entry and the conversation tokens.
pub fn extract_messages(
    sess: &Session,
    context_limit: i64,
    additional_prompt: &str,
    now: &str,
) -> (Vec<ChatMessage>, usize, i64) {
    let (messages, indices, item_count) = sess.compaction_input();
    let split = compaction::split_index_for_keep(&messages, keep_token_budget(context_limit));
    let first_kept = first_kept_session_index(&indices, item_count, split);
    let mut messages = messages[..split.min(messages.len())].to_vec();

    let system = ChatMessage {
        role: MessageRole::System,
        content: compaction::SYSTEM_PROMPT.into(),
        created_at: now.into(),
        ..Default::default()
    };
    let mut user_prompt = compaction::USER_PROMPT.to_string();
    if !additional_prompt.is_empty() {
        user_prompt.push_str("\n\n");
        user_prompt.push_str(additional_prompt);
    }
    let user = ChatMessage {
        role: MessageRole::User,
        content: user_prompt,
        created_at: now.into(),
        ..Default::default()
    };
    let available = (context_limit
        - summary_token_budget(context_limit)
        - compaction::estimate_message_tokens(&system)
        - compaction::estimate_message_tokens(&user))
    .max(0);
    let estimator = compaction::new_slice_estimator(&messages);
    let first = compaction::first_index_in_budget(&messages, available);
    messages = if first < messages.len() {
        messages[first..].to_vec()
    } else {
        Vec::new()
    };
    let tokens = messages
        .iter()
        .map(|m| estimator.estimate_message_tokens(m))
        .sum();
    let mut out = Vec::with_capacity(messages.len() + 2);
    out.push(system);
    out.extend(messages);
    out.push(user);
    (out, first_kept, tokens)
}

/// Go `compactor.Result`.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct CompactionResult {
    pub summary: String,
    pub first_kept_entry: usize,
    pub cost: f64,
    pub model: String,
    pub usage: ChatUsage,
    pub input_tokens: i64,
}

impl LocalRuntime {
    /// Go `sessionCompactionEnabled`.
    pub fn session_compaction_enabled(&self, a: &Agent) -> bool {
        self.inner.session_compaction && a.session_compaction()
    }

    fn acquire_compaction(&self, id: &str) -> bool {
        self.inner
            .active_compactions
            .lock()
            .unwrap()
            .insert(id.into())
    }

    fn release_compaction(&self, id: &str) {
        self.inner.active_compactions.lock().unwrap().remove(id);
    }

    /// Go `compactionController.check` (blocking threshold path).
    pub(crate) async fn check_compaction(
        &self,
        ctx: &Context,
        sess: &SharedSession,
        a: &Agent,
        limit: i64,
        added: i64,
        events: &EventSink,
    ) {
        if !self.session_compaction_enabled(a) || limit <= 0 || ctx.is_cancelled() {
            return;
        }
        let (i, o) = sess.read().unwrap().usage();
        if a.compaction_trigger().should_compact(i, o, added, limit) {
            if let Err(e) = self
                .compact_with_reason(ctx, sess, "", COMPACTION_REASON_THRESHOLD, events)
                .await
            {
                events.emit(Event::warning(&e.to_string(), a.name()));
            }
        }
    }

    /// Go `compactWithReason`.
    pub async fn compact_with_reason(
        &self,
        ctx: &Context,
        sess: &SharedSession,
        additional_prompt: &str,
        reason: &str,
        events: &EventSink,
    ) -> Result<()> {
        let sid = sess.read().unwrap().id.clone();
        if !self.acquire_compaction(&sid) {
            return Err(Error::Other(anyhow::anyhow!(ERR_COMPACTION_IN_PROGRESS)));
        }
        let a = self.resolve_session_agent(sess);
        let pre = self
            .dispatch_hook(
                ctx,
                &a,
                hooks::EVENT_PRE_COMPACT,
                hooks::Input {
                    session_id: sid.clone(),
                    source: pre_compact_source_for(reason).into(),
                    ..Default::default()
                },
            )
            .await;
        let mut prompt = additional_prompt.to_string();
        if let Some(p) = pre {
            if !p.allowed {
                self.release_compaction(&sid);
                if !p.message.is_empty() {
                    events.emit(Event::warning(&p.message, a.name()));
                }
                return Ok(());
            }
            prompt = join_prompts(&prompt, &p.additional_context);
        }
        self.do_compact(ctx, sess, &a, &prompt, reason, events)
            .await;
        self.release_compaction(&sid);

        let limit = match self.effective_model_id(&a) {
            Some(id) => self.context_limit(ctx, &id).await,
            None => 0,
        };
        self.store_usage(sess).await;
        let usage = {
            let s = sess.read().unwrap();
            Self::session_usage(&s, limit, a.compaction_trigger().effective_fraction(limit))
        };
        events.emit(Event::token_usage(&sid, a.name(), usage));
        Ok(())
    }

    /// Go `doCompact` = `generateCompaction` + `applyCompactionResult`.
    async fn do_compact(
        &self,
        ctx: &Context,
        sess: &SharedSession,
        a: &Agent,
        additional_prompt: &str,
        reason: &str,
        events: &EventSink,
    ) {
        let sid = sess.read().unwrap().id.clone();
        let before = self
            .dispatch_hook(
                ctx,
                a,
                hooks::EVENT_BEFORE_COMPACTION,
                hooks::Input {
                    session_id: sid.clone(),
                    reason: reason.into(),
                    ..Default::default()
                },
            )
            .await;
        if before.as_ref().is_some_and(|r| !r.allowed) {
            tracing::info!(session_id = %sid, reason, "Session compaction skipped by before_compaction hook");
            return;
        }
        events.emit(Event::session_compaction(&sid, "started", "", a.name()));
        let outcome = match self
            .generate_compaction(ctx, sess, a, additional_prompt, before, events)
            .await
        {
            Ok(Some(r)) => {
                self.apply_compaction_result(ctx, sess, a, r, reason, events)
                    .await
            }
            Ok(None) => COMPACTION_OUTCOME_SKIPPED,
            Err(e) => {
                tracing::error!(error = %e, "Failed to generate session summary");
                self.emit_error(sess, "", &e.to_string(), events).await;
                COMPACTION_OUTCOME_FAILED
            }
        };
        events.emit(Event::session_compaction(
            &sid,
            "completed",
            outcome,
            a.name(),
        ));
    }

    async fn generate_compaction(
        &self,
        ctx: &Context,
        sess: &SharedSession,
        a: &Agent,
        additional_prompt: &str,
        before: Option<hooks::HookResult>,
        events: &EventSink,
    ) -> Result<Option<CompactionResult>> {
        let model = a
            .model()
            .ok_or_else(|| Error::Other(anyhow::anyhow!("compactor: agent has no model")))?;
        let limit = self.context_limit(ctx, &model.id()).await;

        // A before_compaction hook may supply the summary itself.
        if let Some(r) = before.filter(|r| !r.summary.is_empty()) {
            let s = sess.read().unwrap();
            let (messages, indices, count) = s.compaction_input();
            let split = compaction::split_index_for_keep(&messages, keep_token_budget(limit));
            let tokens = compaction::estimate_message_tokens(&ChatMessage::user(&r.summary));
            return Ok(Some(CompactionResult {
                summary: r.summary,
                first_kept_entry: first_kept_session_index(&indices, count, split),
                input_tokens: tokens,
                ..Default::default()
            }));
        }
        if limit <= 0 {
            events.emit(Event::warning(
                &format!(
                    "Session compaction skipped: the context window of model {} is unknown.",
                    model.id()
                ),
                a.name(),
            ));
            return Ok(None);
        }
        let (messages, first_kept, _) = {
            let s = sess.read().unwrap();
            extract_messages(&s, limit, additional_prompt, &self.now_rfc3339())
        };
        if messages.len() <= 2 {
            tracing::warn!(
                "Compaction skipped: no conversation messages fit the summarization budget"
            );
            return Ok(None);
        }

        // The summary call streams into a throwaway session and sink so
        // its deltas never reach the conversation's consumers.
        let scratch = Session::new().with_title("Generating summary").shared();
        let (sink, _rx) = EventSink::channel();
        let stream = model
            .create_chat_completion_stream(ctx, &messages, &[])
            .await?;
        let (res, err) = handle_stream(
            ctx,
            stream,
            a.name(),
            &[],
            &scratch,
            &sink,
            self.inner.fallback.stream_idle_timeout,
        )
        .await;
        err.map_err(|e| crate::modelerrors::wrap("run compaction agent", e))?;
        let summary = res.content.trim().to_string();
        if summary.is_empty() {
            tracing::warn!(model = %model.id(), "Compaction skipped: summarization model produced no summary");
            return Ok(None);
        }
        let usage = res.usage.clone().unwrap_or_default();
        let def = self.model_definition(ctx, &model.id()).await;
        Ok(Some(CompactionResult {
            summary,
            first_kept_entry: first_kept,
            cost: compute_message_cost(res.usage.as_ref(), def.as_ref()).unwrap_or(0.0),
            model: model.id().to_string(),
            input_tokens: usage.output_tokens,
            usage,
        }))
    }

    async fn apply_compaction_result(
        &self,
        ctx: &Context,
        sess: &SharedSession,
        a: &Agent,
        r: CompactionResult,
        reason: &str,
        events: &EventSink,
    ) -> &'static str {
        let usage = (r.usage != ChatUsage::default()).then(|| r.usage.clone());
        let item = Item {
            summary: r.summary.clone(),
            first_kept_entry: r.first_kept_entry,
            cost: r.cost,
            model: r.model.clone(),
            usage: usage.clone(),
            ..Default::default()
        };
        let snap = sess.read().unwrap().clone();
        if Self::is_persisted(sess) {
            if let Err(e) = self
                .inner
                .session_store
                .persist_compaction(&snap, r.input_tokens, 0, &item)
                .await
            {
                self.emit_error(
                    sess,
                    "",
                    &format!("Failed to persist session compaction: {e}"),
                    events,
                )
                .await;
                return COMPACTION_OUTCOME_FAILED;
            }
        }
        sess.write()
            .unwrap()
            .apply_compaction(r.input_tokens, 0, item);
        let mut e = Event::session_summary(&snap.id, &r.summary, a.name(), r.first_kept_entry);
        if let Event::SessionSummary {
            cost,
            model,
            usage: u,
            ..
        } = &mut e
        {
            *cost = r.cost;
            *model = r.model.clone();
            *u = usage;
        }
        events.emit(e);
        self.dispatch_hook(
            ctx,
            a,
            hooks::EVENT_AFTER_COMPACTION,
            hooks::Input {
                session_id: snap.id.clone(),
                reason: reason.into(),
                ..Default::default()
            },
        )
        .await;
        COMPACTION_OUTCOME_APPLIED
    }
}

/// Go `addedContextTokens`: estimated size of messages added since
/// `before` (own messages only).
pub fn added_context_tokens(sess: &Session, before: usize) -> i64 {
    let own: Vec<ChatMessage> = sess.own_messages().into_iter().map(|m| m.message).collect();
    let est = compaction::new_slice_estimator(&own);
    own.iter()
        .skip(before)
        .map(|m| est.estimate_message_tokens(m))
        .sum()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn budgets_scale_with_window() {
        assert_eq!(summary_token_budget(8_000), 2_000);
        assert_eq!(summary_token_budget(1_000_000), MAX_SUMMARY_TOKENS);
        assert_eq!(keep_token_budget(0), MAX_KEEP_TOKENS);
        assert_eq!(keep_token_budget(10_000), 2_000);
        assert_eq!(first_kept_session_index(&[1, 3], 5, 1), 3);
        assert_eq!(first_kept_session_index(&[1, 3], 5, 2), 5);
        assert_eq!(pre_compact_source_for("threshold"), "auto");
        assert_eq!(pre_compact_source_for("tool_overflow"), "tool_overflow");
        assert_eq!(join_prompts("", "b"), "b");
        assert_eq!(join_prompts("a", "b"), "a\n\nb");
    }

    #[test]
    fn extract_wraps_conversation_in_prompts() {
        let s = Session::new()
            .with_user_message("hello")
            .with_messages(vec![]);
        let (m, _, _) = extract_messages(&s, 100_000, "", "now");
        assert_eq!(m.len(), 2, "empty conversation yields only the prompts");

        let mut s = Session::new();
        for i in 0..4 {
            s.add_message(crate::session::Message::user(format!("q{i}")));
            s.add_message(crate::session::Message::agent(
                "root",
                ChatMessage::assistant(format!("a{i}")),
            ));
        }
        let (m, first_kept, _) = extract_messages(&s, 100_000, "focus", "now");
        assert_eq!(m.first().unwrap().role, MessageRole::System);
        assert!(m.last().unwrap().content.ends_with("\n\nfocus"));
        assert!(first_kept <= 8);
    }
}
