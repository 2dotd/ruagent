//! Port of docker-agent `pkg/runtime/attempt_cost.go`: pricing a response
//! a server fallback spread across models.
//!
//! Deviation: core providers expose only their `ModelId`, not Go's
//! `base.Config`, so the dispatched attempt keeps the dispatched model's ID
//! but no display alias or config-level cost override; every attempt is
//! priced from the model store.

use ruagent_core::Context;
use ruagent_core::chat::UsageAttempt;
use ruagent_core::provider::ModelId;

use super::local::{LocalRuntime, compute_message_cost};

/// Go `attemptConfig`: the model an attempt ran on. The dispatched attempt
/// is the requested model, whose reported ID may be a resolved form of the
/// configured one; any other attempt ran on its reported model at the same
/// provider.
pub fn attempt_config(attempt: &UsageAttempt, dispatched: &ModelId) -> ModelId {
    if attempt.dispatched {
        return dispatched.clone();
    }
    ModelId {
        provider: dispatched.provider.clone(),
        model: attempt.model.clone(),
    }
}

/// Go `reportedAttempts`: the attempts with each model named by its
/// provider-qualified ID.
pub fn reported_attempts(attempts: &[UsageAttempt], dispatched: &ModelId) -> Vec<UsageAttempt> {
    attempts
        .iter()
        .map(|a| UsageAttempt {
            model: attempt_config(a, dispatched).to_string(),
            ..a.clone()
        })
        .collect()
}

impl LocalRuntime {
    /// Go `attemptsCost`: each billed attempt at its own model's rates,
    /// never the top-level usage (which repeats the last attempt). `None`
    /// when any billed attempt cannot be priced.
    pub(crate) async fn attempts_cost(
        &self,
        ctx: &Context,
        attempts: &[UsageAttempt],
        dispatched: &ModelId,
    ) -> Option<f64> {
        let mut total = 0.0;
        for attempt in attempts.iter().filter(|a| a.billed) {
            let id = attempt_config(attempt, dispatched);
            let def = self.model_definition(ctx, &id).await;
            total += compute_message_cost(Some(&attempt.usage()), def.as_ref())?;
        }
        Some(total)
    }
}
