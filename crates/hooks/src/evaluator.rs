//! Interim seam for `pkg/evaluator` (not ported yet; `platform::evaluator`
//! is reserved for it). Only the contract evaluator hooks consume.

use std::collections::BTreeMap;

use async_trait::async_trait;
use ruagent_core::context::Context;
use serde::{Deserialize, Serialize};
use serde_json::Value;

/// Go `evaluator.Evaluator`.
#[async_trait]
pub trait Evaluator: Send + Sync {
    async fn evaluate(&self, ctx: &Context, state: Value) -> anyhow::Result<EvaluatorResult>;
}

/// Go `evaluator.Usage`.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct EvaluatorUsage {
    pub input_tokens: i64,
    pub output_tokens: i64,
}

/// Go `evaluator.Result`.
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
    pub usage: EvaluatorUsage,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cost: Option<f64>,
    /// Provider's accepted deviation of the probability sum from one.
    #[serde(skip)]
    pub probability_tolerance: f64,
}

/// Go `evaluator.TerminalError`: cancellation, budgets and invalid
/// accounting end the run rather than falling back.
#[derive(Debug, thiserror::Error)]
#[error("{0}")]
pub struct TerminalError(pub String);

/// Go `evaluator.IsTerminal`.
pub fn is_terminal(err: &anyhow::Error) -> bool {
    err.chain().any(|e| e.is::<TerminalError>())
}

/// Go `evaluator.ProbabilitySumWithin`.
pub fn probability_sum_within(sum: f64, tolerance: f64) -> bool {
    (sum - 1.0).abs() <= tolerance + 1e-9
}
