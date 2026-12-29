//! Server-side fallback attribution from `beta_adapter.go`: which model
//! served the turn (`ServedBy`) and the per-model usage attempts
//! (`serverFallbackAttempts`).
//!
//! Go reports the serving model through `contracts.ServedStream`, a type
//! assertion on the returned stream. The core `MessageStream` has no
//! metadata seam, so, like the rule-based router's `RoutedStream`, the
//! client exposes it through [`ServedStream`] and
//! [`Client::create_served_stream`](super::Client::create_served_stream).

use std::pin::Pin;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use futures::stream::Stream;
use futures::task::{Context as TaskContext, Poll};
use ruagent_core::chat::{MessageStreamResponse, UsageAttempt};
use ruagent_core::provider::MessageStream;
use ruagent_core::Result;
use serde_json::Value;

use crate::provider::contracts::{Config, ServingModel};

/// Go `billedBeforeOutput`: refusal categories billed even when the model
/// declined before any output, as of September 2026.
const BILLED_BEFORE_OUTPUT: &[&str] = &["bio", "frontier_llm", "reasoning_extraction"];

/// The adapter's `provisional`/`served`/`settled` atomics. The runtime may
/// read them while another task still polls the stream (cancellation, idle
/// timeout), hence the locks.
#[derive(Debug, Default)]
pub(crate) struct ServedSlot {
    provisional: Mutex<Option<String>>,
    served: Mutex<Option<String>>,
    settled: AtomicBool,
}

fn set(slot: &Mutex<Option<String>>, model: &str) {
    *slot.lock().unwrap_or_else(|e| e.into_inner()) = Some(model.to_owned());
}

fn get(slot: &Mutex<Option<String>>) -> Option<String> {
    slot.lock().unwrap_or_else(|e| e.into_inner()).clone()
}

impl ServedSlot {
    pub(crate) fn set_provisional(&self, model: &str) {
        set(&self.provisional, model);
    }

    pub(crate) fn set_served(&self, model: &str) {
        set(&self.served, model);
    }

    pub(crate) fn settle(&self) {
        self.settled.store(true, Ordering::SeqCst);
    }
}

/// Go `betaStreamAdapter.ServedBy`, readable from any task.
#[derive(Debug, Clone)]
pub struct ServedHandle {
    slot: Arc<ServedSlot>,
    config: Config,
}

impl ServedHandle {
    pub(crate) fn new(config: Config) -> Self {
        Self {
            slot: Arc::default(),
            config,
        }
    }

    pub(crate) fn slot(&self) -> Arc<ServedSlot> {
        self.slot.clone()
    }

    /// The model a server fallback handed the turn to; `None` when the
    /// dispatched model served it.
    pub fn served_by(&self) -> Option<ServingModel> {
        let served = get(&self.slot.served).or_else(|| {
            (!self.slot.settled.load(Ordering::SeqCst))
                .then(|| get(&self.slot.provisional))
                .flatten()
        })?;
        let mut config = self.config.clone();
        config.model_config.model = served;
        // The primary's display name and cost overrides don't describe the
        // fallback model, which is priced from the catalogue.
        config.model_config.display_model = String::new();
        config.model_config.cost = None;
        Some(ServingModel {
            id: config.id(),
            config,
        })
    }
}

/// Go `contracts.ServedStream`: the completion stream plus its serving model.
pub struct ServedStream {
    inner: MessageStream,
    served: ServedHandle,
}

impl ServedStream {
    pub(crate) fn new(inner: MessageStream, served: ServedHandle) -> Self {
        Self { inner, served }
    }

    /// Go `ServedBy`: final once the stream has ended.
    pub fn served_by(&self) -> Option<ServingModel> {
        self.served.served_by()
    }

    /// A handle that keeps reporting after the stream moved to another task.
    pub fn served_handle(&self) -> ServedHandle {
        self.served.clone()
    }
}

impl Stream for ServedStream {
    type Item = Result<MessageStreamResponse>;

    fn poll_next(mut self: Pin<&mut Self>, cx: &mut TaskContext<'_>) -> Poll<Option<Self::Item>> {
        self.inner.as_mut().poll_next(cx)
    }
}

impl std::fmt::Debug for ServedStream {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ServedStream").finish_non_exhaustive()
    }
}

/// Go `refusalEvidence`: wire-level category presence bound to the model
/// that declined. `category` is `None` when the field is absent (or the
/// trigger is not a refusal), `Some(Value::Null)` for an explicit null.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Refusal {
    pub(crate) from: String,
    pub(crate) to: String,
    pub(crate) category: Option<Value>,
}

/// Go `refusalEvidence` extraction: only a refusal trigger carries a category.
pub(crate) fn refusal_category(holder: &Value) -> Option<Value> {
    if holder.get("type").and_then(Value::as_str) != Some("refusal") {
        return None;
    }
    holder.get("category").cloned()
}

fn int(v: &Value, key: &str) -> i64 {
    v.get(key).and_then(Value::as_i64).unwrap_or(0)
}

fn kind(v: &Value) -> &str {
    v.get("type").and_then(Value::as_str).unwrap_or("")
}

fn model(v: &Value) -> &str {
    v.get("model").and_then(Value::as_str).unwrap_or("")
}

/// Go `serverFallbackAttempts`: server-tool iterations aggregated into model
/// hops. Unmatched refusal evidence never exempts a hop from billing.
pub(crate) fn server_fallback_attempts(
    iterations: &[Value],
    refusals: &[Refusal],
    requested_model: &str,
    stop_reason: &str,
    terminal: Option<Value>,
) -> Vec<UsageAttempt> {
    if !iterations.iter().any(|it| kind(it) == "fallback_message") {
        return Vec::new();
    }
    let mut attempts: Vec<UsageAttempt> = Vec::new();
    for it in iterations {
        if !matches!(kind(it), "message" | "fallback_message") {
            continue;
        }
        if !matches!(attempts.last(), Some(a) if a.model == model(it)) {
            attempts.push(UsageAttempt {
                model: model(it).to_owned(),
                billed: true,
                ..Default::default()
            });
        }
        let hop = attempts.last_mut().expect("pushed above");
        hop.input_tokens += int(it, "input_tokens");
        hop.output_tokens += int(it, "output_tokens");
        hop.cached_input_tokens += int(it, "cache_read_input_tokens");
        hop.cache_write_tokens += int(it, "cache_creation_input_tokens");
    }
    let requested_ran = refusals.first().is_some_and(|r| r.from == requested_model);
    // On malformed chains only the prefix before any fallback target can use
    // the requested model's pricing, regardless of iteration type or aliases.
    for a in attempts.iter_mut() {
        if refusals.iter().any(|r| r.to == a.model) {
            break;
        }
        a.dispatched = requested_ran;
    }
    if attempts.len() != refusals.len() + 1 {
        return attempts;
    }
    for (i, r) in refusals.iter().enumerate() {
        // The primary's `from` echoes the request alias; other marker IDs are canonical.
        let primary_alias = i == 0 && requested_ran;
        if r.from.is_empty()
            || r.to.is_empty()
            || (!primary_alias && r.from != attempts[i].model)
            || r.to != attempts[i + 1].model
        {
            return attempts;
        }
    }
    for (i, a) in attempts.iter_mut().enumerate() {
        a.dispatched = requested_ran && i == 0;
    }
    for (i, a) in attempts.iter_mut().enumerate() {
        let category = if i < refusals.len() {
            refusals[i].category.as_ref()
        } else if stop_reason == "refusal" {
            terminal.as_ref()
        } else {
            None
        };
        if a.output_tokens == 0 && unbilled_refusal_category(category) {
            a.billed = false;
        }
    }
    attempts
}

/// Go `unbilledRefusalCategory`: an explicit null is unbilled; an absent,
/// empty or non-string category is unknown evidence and stays billed.
fn unbilled_refusal_category(category: Option<&Value>) -> bool {
    match category {
        Some(Value::Null) => true,
        Some(Value::String(c)) if !c.is_empty() => !BILLED_BEFORE_OUTPUT.contains(&c.as_str()),
        _ => false,
    }
}

#[cfg(test)]
mod tests;
