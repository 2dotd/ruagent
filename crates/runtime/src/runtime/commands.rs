//! Command-evaluator seam from docker-agent `pkg/runtime/commands.go`.
//!
//! The runtime owns only the evaluator contract and registration. The JS
//! implementation lives in `jscommands`, keeping that dependency optional for
//! embedders that never use `${...}` slash-command expressions.

use std::sync::{Arc, RwLock};

use ruagent_core::tools::Tool;
use ruagent_core::Context;

/// Go `CommandEvaluator`.
pub trait CommandEvaluator: Send + Sync {
    fn evaluate(&self, ctx: &Context, instruction: &str, args: &[String]) -> String;
}

/// Go `CommandEvaluatorFactory`.
pub type CommandEvaluatorFactory =
    Arc<dyn Fn(Vec<Tool>) -> Arc<dyn CommandEvaluator> + Send + Sync>;

static COMMAND_EVALUATOR_FACTORY: RwLock<Option<CommandEvaluatorFactory>> = RwLock::new(None);

/// Go `RegisterCommandEvaluator`. Replacing an existing factory is deliberate:
/// callers can register after runtime construction, and repeated registration
/// is safe and idempotent.
pub fn register_command_evaluator(factory: CommandEvaluatorFactory) {
    *COMMAND_EVALUATOR_FACTORY
        .write()
        .expect("command evaluator factory lock poisoned") = Some(factory);
}

/// Returns the currently registered global factory, if any.
pub fn global_command_evaluator_factory() -> Option<CommandEvaluatorFactory> {
    COMMAND_EVALUATOR_FACTORY
        .read()
        .expect("command evaluator factory lock poisoned")
        .clone()
}

#[cfg(test)]
pub(crate) fn replace_command_evaluator_factory_for_test(
    factory: Option<CommandEvaluatorFactory>,
) -> Option<CommandEvaluatorFactory> {
    let mut slot = COMMAND_EVALUATOR_FACTORY
        .write()
        .expect("command evaluator factory lock poisoned");
    std::mem::replace(&mut *slot, factory)
}
