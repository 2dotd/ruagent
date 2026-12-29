//! Port of docker-agent `pkg/runtime/jscommands`: wires the Boa-backed
//! evaluator into the runtime without making registration an import side
//! effect.

use std::sync::Arc;

use ruagent_core::tools::Tool;
use ruagent_core::Context;
use ruagent_platform::js::Evaluator;

use super::commands::{register_command_evaluator, CommandEvaluator, CommandEvaluatorFactory};

impl CommandEvaluator for Evaluator {
    fn evaluate(&self, ctx: &Context, instruction: &str, args: &[String]) -> String {
        Evaluator::evaluate(self, ctx, instruction, args)
    }
}

/// Go `jscommands.Register`.
pub fn register() {
    register_command_evaluator(command_evaluator_factory());
}

/// Go `jscommands.Factory`.
pub fn factory(agent_tools: Vec<Tool>) -> Arc<dyn CommandEvaluator> {
    Arc::new(Evaluator::new(agent_tools))
}

/// Function-object form accepted by runtime registration.
/// Instance-scoped runtime selection lands with full `commands.go` wiring.
pub fn command_evaluator_factory() -> CommandEvaluatorFactory {
    Arc::new(factory)
}

#[cfg(test)]
#[path = "jscommands_test.rs"]
mod tests;
