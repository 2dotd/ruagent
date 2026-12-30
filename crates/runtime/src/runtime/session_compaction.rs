//! Port of docker-agent `pkg/runtime/session_compaction.go` and
//! `compaction_controller.go` (threshold checks). Message extraction, the
//! kept-tail boundary and token budgets come from [`super::compactor`].
//!
//! Deviations: the summary runs as one direct model call on the agent's
//! model instead of a compaction sub-runtime (provider `Clone` with
//! MaxTokens/compacting options is not in core); no native compaction,
//! background compaction or summary-overflow retries here yet; wiring
//! [`super::compactor::run_llm`] needs a summary sub-runtime (`RunAgent`)
//! and provider cloning (see docs/port/runtime.md).

use std::sync::Arc;

use ruagent_core::chat::{Message as ChatMessage, MessageRole, Usage as ChatUsage};
use ruagent_core::{Context, Error, Result};

use super::compactor;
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

pub use super::compactor::{
    CompactionResult, MAX_SUMMARY_TOKENS, first_kept_session_index, keep_token_budget,
    summary_token_budget,
};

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

/// Go `summaryUsage`: the zero value (hook summaries, no LLM call) maps to
/// `None` so nothing pretends tokens were consumed.
pub(crate) fn summary_usage(r: &CompactionResult) -> Option<ChatUsage> {
    (r.usage != ChatUsage::default()).then(|| r.usage.clone())
}

/// Go `summaryFromHook`: a before_compaction hook's summary as a result the
/// LLM path's apply step can use; no LLM ran, so cost stays zero.
pub(crate) fn summary_from_hook(
    sess: &Session,
    a: &Agent,
    pre: Option<&hooks::HookResult>,
    context_limit: i64,
) -> Option<CompactionResult> {
    let pre = pre.filter(|r| !r.summary.is_empty())?;
    tracing::debug!(session_id = %sess.id, agent = a.name(), summary_length = pre.summary.len(), "Using compaction summary from before_compaction hook");
    Some(CompactionResult {
        summary: pre.summary.clone(),
        first_kept_entry: compactor::compute_first_kept_entry(sess, context_limit),
        input_tokens: compaction::estimate_message_tokens(&ChatMessage {
            role: ruagent_core::chat::MessageRole::Assistant,
            content: pre.summary.clone(),
            ..Default::default()
        }),
        ..Default::default()
    })
}

/// Go `compactionSummaryModel`: the dedicated compaction model, else the
/// agent's own.
pub(crate) fn compaction_summary_model(
    a: &Agent,
) -> Option<Arc<dyn ruagent_core::provider::Provider>> {
    a.compaction_model().or_else(|| a.model())
}

/// Go `unknownContextWindowMessage`.
pub(crate) fn unknown_context_window_message(a: &Agent) -> String {
    const FIX: &str = "Define that model in the models section with context_window set to its context window (inline provider/model references cannot set context_window), or point compaction_model at a model with a known context window.";
    match compaction_summary_model(a) {
        None => format!(
            "Session compaction failed: the summary model's context window is unknown. {FIX}"
        ),
        Some(m) if a.compaction_model().is_some() => format!(
            "Session compaction failed: the compaction model {:?} has no known context window. {FIX}",
            m.id().to_string()
        ),
        Some(m) => format!(
            "Session compaction failed: model {:?} has no known context window, and it also runs the summary because no compaction_model is set. {FIX}",
            m.id().to_string()
        ),
    }
}

/// Go `compactionCaps`: the compaction model's window caps the primary's.
pub fn compaction_caps(primary_limit: i64, compaction_limit: i64) -> bool {
    compaction_limit > 0 && compaction_limit < primary_limit
}

impl LocalRuntime {
    /// Go `compactionContextLimit`: 0 when unresolvable (a hook may still
    /// supply the summary).
    pub(crate) async fn compaction_context_limit(&self, ctx: &Context, a: &Agent) -> i64 {
        match self.compaction_context_limit_checked(ctx, a).await {
            Ok(n) => n,
            Err(e) => {
                tracing::debug!(error = %e, "Compaction context window unresolvable");
                0
            }
        }
    }

    /// Go `compactionContextLimitChecked`. Deviation: providers expose no
    /// clone-with-options, so the summary model's own ID is resolved.
    pub(crate) async fn compaction_context_limit_checked(
        &self,
        ctx: &Context,
        a: &Agent,
    ) -> Result<i64> {
        let Some(model) = compaction_summary_model(a) else {
            return Ok(0);
        };
        Ok(self.context_limit(ctx, &model.id()).await)
    }

    /// Go `effectiveContextLimit`: the primary's window capped by a smaller
    /// dedicated compaction model's; an unresolvable side falls back to the
    /// other.
    pub async fn effective_context_limit(
        &self,
        ctx: &Context,
        a: &Agent,
        primary_limit: i64,
    ) -> i64 {
        if a.compaction_model().is_none() {
            return primary_limit;
        }
        let compaction_limit = self.compaction_context_limit(ctx, a).await;
        if compaction_limit <= 0 {
            return primary_limit;
        }
        if primary_limit <= 0 {
            return compaction_limit;
        }
        primary_limit.min(compaction_limit)
    }

    /// Go `compactionCapAttribution`: `(compaction model, primary limit,
    /// compaction limit)`, empty without a dedicated compaction model.
    pub async fn compaction_cap_attribution(
        &self,
        ctx: &Context,
        a: &Agent,
        model_id: &ruagent_core::provider::ModelId,
    ) -> (String, i64, i64) {
        let Some(cm) = a.compaction_model() else {
            return (String::new(), 0, 0);
        };
        (
            cm.id().to_string(),
            self.context_limit(ctx, model_id).await,
            self.compaction_context_limit(ctx, a).await,
        )
    }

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

    /// Go `compactionController.BeforeTurn`: the threshold check before a
    /// model call, with nothing added since the last measured usage.
    pub(crate) async fn before_turn(
        &self,
        ctx: &Context,
        sess: &SharedSession,
        a: &Agent,
        limit: i64,
        events: &EventSink,
    ) {
        self.check_compaction(ctx, sess, a, limit, 0, events).await;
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
        let (skip, message, additional) = self
            .execute_pre_compact_hooks(ctx, &sid, &a, pre_compact_source_for(reason))
            .await;
        if skip {
            self.release_compaction(&sid);
            if !message.is_empty() {
                events.emit(Event::warning(&message, a.name()));
            }
            return Ok(());
        }
        let prompt = join_prompts(additional_prompt, &additional);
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
        let context_limit = match a.model() {
            Some(m) => self.context_limit(ctx, &m.id()).await,
            None => 0,
        };
        let before = self
            .execute_before_compaction_hooks(ctx, sess, a, reason, context_limit)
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
                self.apply_compaction_result(ctx, sess, a, r, reason, context_limit, events)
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
        let model = compaction_summary_model(a)
            .ok_or_else(|| Error::Other(anyhow::anyhow!("compactor: agent has no model")))?;
        let limit = self.compaction_context_limit(ctx, a).await;

        // A before_compaction hook may supply the summary itself.
        if let Some(r) = summary_from_hook(&sess.read().unwrap(), a, before.as_ref(), limit) {
            return Ok(Some(r));
        }
        if limit <= 0 {
            let sid = sess.read().unwrap().id.clone();
            events.emit(Event::warning_for_session(
                &sid,
                &unknown_context_window_message(a),
                a.name(),
            ));
            return Ok(None);
        }
        let (messages, first_kept, _) = {
            let s = sess.read().unwrap();
            compactor::extract_messages(&s, limit, additional_prompt, 0, &self.now_rfc3339())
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

    #[allow(clippy::too_many_arguments)]
    async fn apply_compaction_result(
        &self,
        ctx: &Context,
        sess: &SharedSession,
        a: &Agent,
        r: CompactionResult,
        reason: &str,
        context_limit: i64,
        events: &EventSink,
    ) -> &'static str {
        let usage = summary_usage(&r);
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
        self.execute_after_compaction_hooks(
            ctx,
            &snap.id,
            a,
            reason,
            context_limit,
            snap.input_tokens,
            snap.output_tokens,
            &r.summary,
        )
        .await;
        COMPACTION_OUTCOME_APPLIED
    }
}

/// Go `hasPendingCompactionTools`: whether the newest assistant turn since
/// the last summary still waits for a tool result. Compacting then would
/// cut a call from its answer.
pub fn has_pending_compaction_tools(sess: &Session) -> bool {
    let mut results = std::collections::HashSet::new();
    for item in sess.messages.iter().rev() {
        if !item.summary.is_empty() {
            break;
        }
        let Some(m) = &item.message else { continue };
        let message = &m.message;
        if message.role == MessageRole::Tool {
            results.insert(message.tool_call_id.as_str());
        }
        if message.role != MessageRole::Assistant {
            continue;
        }
        return message
            .tool_calls
            .iter()
            .any(|call| !results.contains(call.id.as_str()));
    }
    false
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
    use ruagent_core::chat::MessageRole;

    #[test]
    fn budgets_scale_with_window() {
        assert_eq!(summary_token_budget(8_000), 2_000);
        assert_eq!(summary_token_budget(1_000_000), MAX_SUMMARY_TOKENS);
        assert_eq!(keep_token_budget(0), 20_000);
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
        let (m, _, _) = compactor::extract_messages(&s, 100_000, "", 0, "now");
        assert_eq!(m.len(), 2, "empty conversation yields only the prompts");

        let mut s = Session::new();
        for i in 0..4 {
            s.add_message(crate::session::Message::user(format!("q{i}")));
            s.add_message(crate::session::Message::agent(
                "root",
                ChatMessage::assistant(format!("a{i}")),
            ));
        }
        let (m, first_kept, _) = compactor::extract_messages(&s, 100_000, "focus", 0, "now");
        assert_eq!(m.first().unwrap().role, MessageRole::System);
        assert!(m.last().unwrap().content.ends_with("\n\nfocus"));
        assert!(first_kept <= 8);
    }
}
