//! Port of `pkg/evaluator`: typed assessments without decision policies.

use std::collections::BTreeMap;
use std::sync::Arc;

use async_trait::async_trait;
use ruagent_core::context::Context;
use serde::{Deserialize, Serialize};
use serde_json::Value;

#[cfg(test)]
mod tests;

/// Go `Evaluator`: assesses a string, JSON object, or JSON array.
#[async_trait]
pub trait Evaluator: Send + Sync {
    async fn evaluate(&self, ctx: &Context, state: Value) -> anyhow::Result<EvaluatorResult>;
}

/// Go `Usage`: tokens consumed by an evaluation.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Usage {
    pub input_tokens: i64,
    pub output_tokens: i64,
}

/// Go `Result`: an assessment; callers decide how it affects behaviour.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct EvaluatorResult {
    #[serde(rename = "type")]
    pub r#type: String,
    pub model: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub probability: Option<f64>,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub choice: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub score: Option<f64>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub probabilities: BTreeMap<String, f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub confidence: Option<f64>,
    #[serde(default)]
    pub usage: Usage,
    /// Estimated USD charge; `None` means usage or pricing is unknown.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cost: Option<f64>,
    /// Provider's accepted deviation of the probability sum from one.
    #[serde(skip)]
    pub probability_tolerance: f64,
}

/// Go `ProbabilitySumWithin`, absorbing float rounding at the boundary.
pub fn probability_sum_within(sum: f64, tolerance: f64) -> bool {
    (sum - 1.0).abs() <= tolerance + 1e-9
}

/// Go `TerminalError`: a failure that must end the run (exhausted budget,
/// untrustworthy accounting); fallbacks must not apply to it.
#[derive(Debug, thiserror::Error)]
#[error(transparent)]
pub struct TerminalError(pub anyhow::Error);

/// Go `IsTerminal`: `err` or anything it wraps is terminal.
pub fn is_terminal(err: &anyhow::Error) -> bool {
    err.chain().any(|e| e.is::<TerminalError>())
}

/// Go `UsageRecord`: request accounting independent of answer validity.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct UsageRecord {
    /// The returned model ID, or the requested one when unavailable.
    pub model: String,
    /// `None` when token counts are missing or invalid, not when zero.
    pub usage: Option<Usage>,
    pub cost: Option<f64>,
}

pub type UsageObserver = Arc<dyn Fn(UsageRecord) + Send + Sync>;

#[derive(Clone)]
struct ObserverKey(Option<UsageObserver>);

/// Go `WithUsageObserver`: replaces any inherited observer; `None` disables.
pub fn with_usage_observer(ctx: &Context, observer: Option<UsageObserver>) -> Context {
    ctx.with_value(ObserverKey(observer))
}

/// Go `ObserveUsage`: delivers `record` (by value, so observers cannot
/// mutate the caller's copy) once per attempted request.
pub fn observe_usage(ctx: &Context, record: &UsageRecord) {
    if let Some(ObserverKey(Some(f))) = ctx.value::<ObserverKey>() {
        f(record.clone());
    }
}
