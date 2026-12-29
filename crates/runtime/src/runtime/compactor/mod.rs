//! Port of docker-agent `pkg/runtime/compactor/compactor.go`: session-aware
//! compaction work — extracting the conversation to summarize, computing
//! the kept-tail boundary, and the default LLM summarization strategy
//! ([`run_llm`]).
//!
//! The runtime decides when compaction runs and owns event emission and
//! session mutation; this module produces the summary text and the
//! structural facts needed to apply it. Nothing here imports the runtime
//! loop, keeping the dependency direction runtime → compactor.
//!
//! Deviations (Rust forces them; see docs/port/runtime.md):
//! - Go calls `provider.Clone` on the summary model. Core `Provider` has no
//!   rebuild capability and the model crate's `ModelProvider` is not
//!   reachable from an agent's `Arc<dyn Provider>`, so [`LlmArgs::clone_model`]
//!   carries the clone function. `None` behaves like a Go provider without a
//!   rebuilder ([`ERR_NO_REBUILDER`]).
//! - The OTel `compaction` span is not ported; outcomes are logged with
//!   `tracing`.
//! - Sessions are shared as `Arc<RwLock<Session>>`; each attempt reads the
//!   parent under a short read lock, as Go reads the live session.

use std::sync::Arc;

use futures::future::BoxFuture;
use ruagent_core::chat::{Message as ChatMessage, MessageRole, Usage as ChatUsage};
use ruagent_core::provider::Provider;
use ruagent_core::{Context, Error, Result};
use ruagent_support::modelerrors::OverflowKind;

use crate::agent::Agent;
use crate::compaction::{self, Estimator};
use crate::modelerrors;
use crate::session::{self, Item, Session, SharedSession};

/// Go `MaxSummaryTokens`: caps the summary's output length for the default
/// LLM strategy; scaled down for small windows by [`summary_token_budget`].
pub const MAX_SUMMARY_TOKENS: i64 = 16_000;

/// Go `maxKeepTokens`: recent conversation preserved verbatim.
pub(crate) const MAX_KEEP_TOKENS: i64 = 20_000;

/// Go `maxSummaryOverflowRetries`.
pub(crate) const MAX_SUMMARY_OVERFLOW_RETRIES: usize = 3;

/// Go `provider.ErrNoRebuilder` text: a summary model that cannot be cloned.
pub const ERR_NO_REBUILDER: &str = "provider cannot be cloned without its rebuild function";

/// Go `summaryTokenBudget`: output-token cap for the summary call, at most a
/// quarter of the window so small windows still leave room for the
/// conversation being summarized.
pub fn summary_token_budget(context_limit: i64) -> i64 {
    MAX_SUMMARY_TOKENS.min(context_limit / 4)
}

/// Go `keepTokenBudget`: verbatim-keep budget, at most a fifth of the
/// window. A non-positive limit (hook summaries without a resolvable model)
/// falls back to the unscaled policy.
pub fn keep_token_budget(context_limit: i64) -> i64 {
    if context_limit <= 0 {
        return MAX_KEEP_TOKENS;
    }
    MAX_KEEP_TOKENS.min(context_limit / 5)
}

/// Go `Result`: the structural outcome of a compaction strategy.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct CompactionResult {
    /// Text that replaces the compacted conversation.
    pub summary: String,
    /// Conversation index of the first message preserved verbatim.
    pub first_kept_entry: usize,
    /// Dollar cost of producing the summary (zero for non-LLM strategies).
    pub cost: f64,
    /// Model that produced the summary, for per-model cost attribution.
    pub model: String,
    /// Token usage of the summarization call(s) behind `cost`.
    pub usage: ChatUsage,
    /// New "input tokens so far" tally for the parent session.
    pub input_tokens: i64,
}

/// Go `RunAgent`: runs an agent against a session until it stops. The
/// runtime supplies it, avoiding a dependency on the runtime loop.
pub type RunAgentFn =
    Arc<dyn Fn(Context, Arc<Agent>, SharedSession) -> BoxFuture<'static, Result<()>> + Send + Sync>;

/// The overrides Go applies through `provider.Clone` for a summary model:
/// structured output disabled, the output cap, and the compacting flag.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SummaryModelOptions {
    pub max_tokens: i64,
    pub structured_output: bool,
    pub compacting: bool,
}

/// Go `provider.Clone` for the summary model (see module deviations).
pub type CloneModelFn = Arc<
    dyn Fn(
            Context,
            Arc<dyn Provider>,
            SummaryModelOptions,
        ) -> BoxFuture<'static, Result<Arc<dyn Provider>>>
        + Send
        + Sync,
>;

/// Go `LLMArgs`: the input to [`run_llm`].
#[derive(Clone, Default)]
pub struct LlmArgs {
    /// Parent session being compacted; read, never mutated.
    pub session: Option<SharedSession>,
    /// Parent agent; its compaction model (or its own model) is cloned.
    pub agent: Option<Arc<Agent>>,
    /// Optional instruction appended to the canonical compaction prompt.
    pub additional_prompt: String,
    /// Summary model context window; must be positive.
    pub context_limit: i64,
    /// Runs the synthesized compaction agent. Required.
    pub run_agent: Option<RunAgentFn>,
    /// Clones the summary model with [`SummaryModelOptions`].
    pub clone_model: Option<CloneModelFn>,
}

fn err(msg: impl Into<String>) -> Error {
    Error::Other(anyhow::anyhow!(msg.into()))
}

/// Go `RunLLM`: the default LLM-based summarization strategy. Returns
/// `Ok(None)` when no conversation fits the budget or the model produced no
/// summary; callers treat that as a no-op compaction.
pub async fn run_llm(ctx: &Context, args: LlmArgs) -> Result<Option<CompactionResult>> {
    let Some(run_agent) = args.run_agent.clone() else {
        return Err(err("compactor: RunAgent is required"));
    };
    let Some(parent_agent) = args.agent.clone() else {
        return Err(err("compactor: Agent is required"));
    };
    if args.context_limit <= 0 {
        return Err(err("compactor: ContextLimit must be > 0"));
    }
    let sess = args
        .session
        .clone()
        .unwrap_or_else(|| Session::new().shared());

    // A dedicated compaction model generates the summary; otherwise the
    // agent's own model does. ContextLimit was resolved against this model.
    let Some(base_model) = parent_agent
        .compaction_model()
        .or_else(|| parent_agent.model())
    else {
        return Err(err("compactor: agent has no model"));
    };

    let opts = SummaryModelOptions {
        max_tokens: summary_token_budget(args.context_limit),
        structured_output: false,
        compacting: true,
    };
    let summary_model = match &args.clone_model {
        Some(clone) => clone(ctx.clone(), base_model.clone(), opts)
            .await
            .map_err(|e| modelerrors::wrap("compactor: cloning summary model", e))?,
        None => {
            return Err(err(format!(
                "compactor: cloning summary model: cloning provider {:?}: {ERR_NO_REBUILDER}",
                base_model.id().to_string()
            )));
        }
    };

    let compaction_agent = Agent::builder(parent_agent.name(), "")
        .with_model(summary_model.clone())
        .with_stream_idle_timeout(parent_agent.stream_idle_timeout())
        .build();

    // conversation_budget caps the conversation handed to the summarizer;
    // zero means "whatever fits ContextLimit".
    let mut conversation_budget = 0i64;
    let mut prior_cost = 0.0;
    let mut prior_usage = ChatUsage::default();
    let mut overflow_err: Option<Error> = None;
    let mut attempt = 0usize;
    loop {
        let (messages, first_kept_entry, conversation_tokens, session_id, working_dir) = {
            let s = sess.read().unwrap();
            let (m, k, t) = extract_messages(
                &s,
                args.context_limit,
                &args.additional_prompt,
                conversation_budget,
                &session::now_rfc3339(),
            );
            (m, k, t, s.id.clone(), s.working_dir.clone())
        };

        // The first and last entries are the synthesized prompts; running the
        // summarizer without a conversation would fabricate a "no history"
        // reply that replaces the real history, so no-op instead.
        if messages.len() <= 2 {
            if let Some(e) = overflow_err {
                return Err(modelerrors::wrap("run compaction agent", e));
            }
            tracing::warn!(
                session_id = %session_id,
                context_limit = args.context_limit,
                conversation_budget,
                "Compaction skipped: no conversation messages fit the summarization budget"
            );
            return Ok(None);
        }

        let compaction_session = Session::new()
            .with_title("Generating summary")
            .with_messages(to_items(messages))
            // Same workspace as the session being compacted; empty stays empty.
            .with_working_dir(working_dir)
            .shared();
        let seed_len = compaction_session.read().unwrap().messages.len();

        if let Err(e) = run_agent(
            ctx.clone(),
            compaction_agent.clone(),
            compaction_session.clone(),
        )
        .await
        {
            // ContextLimit is often a catalogue figure; a smaller serving
            // window makes the summary request overflow too. Retry with half
            // the conversation each time.
            if attempt >= MAX_SUMMARY_OVERFLOW_RETRIES
                || modelerrors::overflow_kind_of(&e) != Some(OverflowKind::Tokens)
                || conversation_tokens < 2
            {
                return Err(modelerrors::wrap("run compaction agent", e));
            }
            let cs = compaction_session.read().unwrap();
            let (_, failed_usage) = run_usage(&cs, seed_len);
            prior_cost += cs.total_cost();
            prior_usage.add(Some(&failed_usage));
            overflow_err = Some(e);
            conversation_budget = conversation_tokens / 2;
            tracing::warn!(
                session_id = %session_id,
                attempt = attempt + 1,
                conversation_tokens,
                conversation_budget,
                "Summary request overflowed the model's context window; retrying with less conversation"
            );
            attempt += 1;
            continue;
        }

        // Only content produced past the seed counts: the seed's own last
        // assistant reply must never become a bogus summary.
        let cs = compaction_session.read().unwrap();
        let summary = last_assistant_content_after(&cs, seed_len);
        if summary.is_empty() {
            tracing::warn!(
                session_id = %session_id,
                model = %summary_model.id(),
                "Compaction skipped: summarization model produced no summary"
            );
            return Ok(None);
        }

        let (model, mut usage) = run_usage(&cs, seed_len);
        usage.add(Some(&prior_usage));
        return Ok(Some(CompactionResult {
            summary,
            first_kept_entry,
            cost: prior_cost + cs.total_cost(),
            model,
            usage,
            input_tokens: cs.output_tokens,
        }));
    }
}

/// Go `runUsage`: model and token usage of the messages the summarization
/// run appended past the seed. When a fallback switches models mid-run the
/// last model wins: it produced the applied summary.
pub(crate) fn run_usage(sess: &Session, seed_len: usize) -> (String, ChatUsage) {
    let mut model = String::new();
    let mut usage = ChatUsage::default();
    for item in sess.messages.iter().skip(seed_len) {
        let Some(m) = &item.message else { continue };
        if !m.message.model.is_empty() {
            model = m.message.model.clone();
        }
        usage.add(m.message.usage.as_ref());
    }
    (model, usage)
}

/// Go `ComputeFirstKeptEntry`: the conversation index of the first message
/// kept verbatim, given the keep budget for `context_limit`. Used when a hook
/// supplies its own summary so the kept-tail policy matches [`run_llm`].
pub fn compute_first_kept_entry(sess: &Session, context_limit: i64) -> usize {
    let (messages, indices, item_count) = sess.compaction_input();
    let messages = bounded(messages);
    first_kept_session_index(
        &indices,
        item_count,
        compaction::split_index_for_keep(&messages, keep_token_budget(context_limit)),
    )
}

/// Go `builtins.BoundToolMessages` applied to the compaction input.
fn bounded(messages: Vec<ChatMessage>) -> Vec<ChatMessage> {
    ruagent_hooks::builtins::bound_tool_messages(&messages).unwrap_or(messages)
}

/// Go `extractMessages`: the summary request (canonical system prompt,
/// conversation, user prompt), the first kept entry, and the estimated size
/// of the conversation actually sent. Older messages are dropped from the
/// front to fit `context_limit − summary budget − prompts`; a positive
/// `conversation_budget` tightens that further. `now` stamps the prompts
/// (Go `time.Now()`; the runtime passes its injected clock).
pub fn extract_messages(
    sess: &Session,
    context_limit: i64,
    additional_prompt: &str,
    conversation_budget: i64,
    now: &str,
) -> (Vec<ChatMessage>, usize, i64) {
    let (messages, indices, item_count) = sess.compaction_input();
    let messages = bounded(messages);

    let split = compaction::split_index_for_keep(&messages, keep_token_budget(context_limit));
    let first_kept = first_kept_session_index(&indices, item_count, split);
    let all: Vec<ChatMessage> = messages[..split.min(messages.len())].to_vec();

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

    let mut available = (context_limit
        - summary_token_budget(context_limit)
        - compaction::estimate_message_tokens(&system)
        - compaction::estimate_message_tokens(&user))
    .max(0);
    if conversation_budget > 0 {
        available = available.min(conversation_budget);
    }

    // On overflow retries keep a prior summary in front: front-truncation
    // would drop it first, losing all history it carries.
    let (mut pinned, mut conversation): (&[ChatMessage], &[ChatMessage]) = (&[], &all);
    if conversation_budget > 0 && all.len() > 1 && is_prior_summary(sess, &all[0]) {
        pinned = &all[..1];
        conversation = &all[1..];
    }
    // Same estimator as first_index_in_budget, so a retry budgeted at half
    // of conversation_tokens is guaranteed to send less.
    let mut estimator = compaction::new_slice_estimator(conversation);
    let mut pinned_tokens = estimate_tokens(&estimator, pinned);
    if pinned_tokens >= available {
        pinned = &[];
        conversation = &all;
        pinned_tokens = 0;
        estimator = compaction::new_slice_estimator(conversation);
    }
    let first = compaction::first_index_in_budget(conversation, available - pinned_tokens);
    let conversation: &[ChatMessage] = if first < conversation.len() {
        &conversation[first..]
    } else {
        &[]
    };
    let conversation_tokens = pinned_tokens + estimate_tokens(&estimator, conversation);
    if !pinned.is_empty() && conversation.is_empty() {
        tracing::warn!(
            session_id = %sess.id,
            conversation_budget,
            "Summary retry budget only fits the prior summary; conversation since it is not summarized"
        );
    }

    let mut request = Vec::with_capacity(pinned.len() + conversation.len() + 2);
    request.push(system);
    request.extend_from_slice(pinned);
    request.extend_from_slice(conversation);
    request.push(user);
    (request, first_kept, conversation_tokens)
}

/// Go `isPriorSummary`: whether `m` is the synthetic message
/// `compaction_input` emits for the session's last summary.
fn is_prior_summary(sess: &Session, m: &ChatMessage) -> bool {
    let last = sess.last_summary();
    !last.is_empty()
        && m.role == MessageRole::User
        && m.content == session::summary_message_content(last)
}

fn estimate_tokens(estimator: &Estimator, messages: &[ChatMessage]) -> i64 {
    messages
        .iter()
        .map(|m| estimator.estimate_message_tokens(m))
        .sum()
}

/// Go `firstKeptSessionIndex`: maps a split index over the compaction input
/// back to a conversation index. Out-of-range splits map to `item_count`
/// (the "compact everything, keep nothing" sentinel). `item_count` must come
/// from the same `compaction_input` snapshot as `indices` (#3590).
pub fn first_kept_session_index(indices: &[usize], item_count: usize, split: usize) -> usize {
    indices.get(split).copied().unwrap_or(item_count)
}

/// Go `lastAssistantContentAfter`: the last non-blank assistant content
/// appended after the first `seed_len` items, trimmed; "" when none.
pub(crate) fn last_assistant_content_after(sess: &Session, seed_len: usize) -> String {
    sess.messages
        .iter()
        .skip(seed_len)
        .rev()
        .filter_map(|item| item.message.as_ref())
        .filter(|m| m.message.role == MessageRole::Assistant)
        .map(|m| m.message.content.trim())
        .find(|c| !c.is_empty())
        .unwrap_or_default()
        .to_string()
}

/// Go `toItems`: wraps chat messages into session items for the sub-run.
fn to_items(messages: Vec<ChatMessage>) -> Vec<Item> {
    messages
        .into_iter()
        .map(|message| {
            Item::message(session::Message {
                message,
                ..Default::default()
            })
        })
        .collect()
}

#[cfg(test)]
#[path = "compactor_test.rs"]
mod compactor_test;
#[cfg(test)]
#[path = "scenarios_test.rs"]
mod scenarios_test;
