//! Port of `builtins/max_iterations.go`.

use ruagent_core::context::Context;

use super::BuiltinResult;
use crate::types::{Input, Output, DECISION_BLOCK_VALUE};

pub const MAX_ITERATIONS: &str = "max_iterations";

/// Blocks once `input.iteration` exceeds `args[0]`. Missing or invalid args
/// make it a no-op so a typo never caps a run at zero.
pub(crate) fn max_iterations(_: &Context, input: &Input, args: &[String]) -> BuiltinResult {
    let Some(arg) = args.first() else { return Ok(None) };
    if input.iteration <= 0 {
        return Ok(None);
    }
    let limit = match arg.parse::<i64>() {
        Ok(n) if n > 0 => n,
        _ => {
            tracing::debug!(arg, "max_iterations: ignoring invalid limit");
            return Ok(None);
        }
    };
    if input.iteration <= limit {
        return Ok(None);
    }
    tracing::warn!(iteration = input.iteration, limit, session_id = %input.session_id, "max_iterations tripped");
    Ok(Some(Output {
        decision: DECISION_BLOCK_VALUE.into(),
        reason: format!(
            "Agent terminated: max_iterations builtin reached its limit of {limit} model call(s)."
        ),
        ..Default::default()
    }))
}
