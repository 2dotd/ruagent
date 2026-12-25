//! Port of `pkg/evaluation/judge.go`.
//!
//! Deviation: `pkg/telemetry/genai` has no Rust port; `gen_ai.evaluation.result`
//! records are emitted as `tracing` events with the same fields.

use std::sync::Arc;

use async_trait::async_trait;
use futures::StreamExt;
use ruagent_core::provider::Provider;
use ruagent_core::Context;
use serde::{Deserialize, Serialize};

use super::error::{join_errors, Error, Result};
use super::judge_llm::LlmJudge;

/// Go `JudgeBackend`: assesses one criterion; must support concurrent calls.
#[async_trait]
pub trait JudgeBackend: Send + Sync {
    async fn check(&self, ctx: &Context, transcript: &str, criterion: &str) -> Result<Judgment>;

    /// Stands in for Go's `assert.IsType` on the concrete backend.
    fn kind(&self) -> &'static str {
        "custom"
    }
}

/// Go `Judgment`: a backend-independent verdict.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Judgment {
    pub passed: bool,
    pub reason: String,
    pub probability: Option<f64>,
}

/// Go `RelevanceResult`.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct RelevanceResult {
    #[serde(default)]
    pub criterion: String,
    #[serde(default)]
    pub passed: bool,
    #[serde(default)]
    pub reason: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub probability: Option<f64>,
}

/// Go `Judge`: runs relevance checks concurrently on a shared backend.
pub struct Judge {
    pub(crate) backend: Arc<dyn JudgeBackend>,
    pub(crate) concurrency: usize,
}

impl Judge {
    /// Go `NewJudge`: an LLM judge; concurrency below 1 becomes 1.
    pub fn new(model: Arc<dyn Provider>, concurrency: i64) -> Self {
        Self::with_backend(Arc::new(LlmJudge::new(model)), concurrency)
    }

    /// Go `NewJudgeWithBackend`.
    pub fn with_backend(backend: Arc<dyn JudgeBackend>, concurrency: i64) -> Self {
        Self {
            backend,
            concurrency: usize::try_from(concurrency.max(1)).unwrap_or(1),
        }
    }

    pub fn concurrency(&self) -> usize {
        self.concurrency
    }

    pub fn backend_kind(&self) -> &'static str {
        self.backend.kind()
    }

    /// Go `Validate`: an end-to-end check before any evaluation runs.
    pub async fn validate(&self, ctx: &Context) -> Result<()> {
        const TEST_RESPONSE: &str = "The sky is blue.";
        const TEST_CRITERION: &str = "The response mentions a color.";
        let verdict = self
            .backend
            .check(ctx, TEST_RESPONSE, TEST_CRITERION)
            .await
            .map_err(|e| e.wrap("judge model validation failed"))?;
        if !verdict.passed {
            return Err(Error::msg(
                "judge model validation failed: expected the test criterion to pass but the judge returned 'fail'",
            ));
        }
        Ok(())
    }

    async fn check_one(
        &self,
        ctx: &Context,
        response: &str,
        index: usize,
        criterion: &str,
    ) -> (usize, Result<Judgment>) {
        if ctx.cancel.is_cancelled() {
            return (index, Err(Error::Canceled.wrap("context cancelled")));
        }
        (index, self.backend.check(ctx, response, criterion).await)
    }

    /// Go `CheckRelevance`: a result per criterion (in order) plus the joined
    /// error of every failed check, so misconfiguration fails fast.
    pub async fn check_relevance(
        &self,
        ctx: &Context,
        response: &str,
        criteria: &[String],
    ) -> (Vec<RelevanceResult>, Result<()>) {
        if criteria.is_empty() {
            return (Vec::new(), Ok(()));
        }
        let checks: Vec<_> = criteria
            .iter()
            .enumerate()
            .map(|(i, criterion)| self.check_one(ctx, response, i, criterion))
            .collect();
        let mut raw: Vec<(usize, Result<Judgment>)> = futures::stream::iter(checks)
            .buffer_unordered(self.concurrency)
            .collect()
            .await;
        raw.sort_by_key(|(i, _)| *i);

        let mut errs = Vec::new();
        let mut results: Vec<RelevanceResult> = criteria
            .iter()
            .map(|c| RelevanceResult {
                criterion: c.clone(),
                ..Default::default()
            })
            .collect();
        for (i, r) in raw {
            match r {
                Err(e) => {
                    tracing::info!(
                        target: "gen_ai.evaluation.result",
                        name = "relevance",
                        score_label = "error",
                        error = %e,
                    );
                    errs.push(e.wrap(format!("checking {:?}", criteria[i])));
                }
                Ok(v) => {
                    let (score, label) = if v.passed {
                        (1.0, "passed")
                    } else {
                        (0.0, "failed")
                    };
                    tracing::info!(
                        target: "gen_ai.evaluation.result",
                        name = "relevance",
                        score_label = label,
                        score_value = score,
                        explanation = %v.reason,
                    );
                    results[i].passed = v.passed;
                    results[i].reason = v.reason;
                    results[i].probability = v.probability;
                }
            }
        }
        let err = join_errors(errs).map_or(Ok(()), Err);
        (results, err)
    }
}
