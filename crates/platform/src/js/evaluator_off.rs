//! Engine-free command evaluator, matching Go's
//! `docker_agent_no_js_expansion` build-tag implementation.

use ruagent_core::tools::Tool;
use ruagent_core::Context;

/// Go `js.Expander` from `expand_off.go`, as built by `NewEvaluator`.
#[derive(Clone, Default)]
pub struct Evaluator;

impl Evaluator {
    pub fn new(_tools: Vec<Tool>) -> Self {
        Self
    }

    /// Without the JavaScript engine, command expressions and tool calls stay
    /// unchanged. The command evaluator has no environment binding, so even
    /// `${env.NAME}` is intentionally untouched.
    pub fn evaluate(&self, _ctx: &Context, input: &str, _args: &[String]) -> String {
        input.to_owned()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // Command-evaluator slice of Go TestJSExpansionDisabledExpand.
    #[test]
    fn expressions_stay_unexpanded_without_js_feature() {
        let evaluator = Evaluator::new(Vec::new());
        assert_eq!(
            evaluator.evaluate(
                &Context::background(),
                "${args[0]} ${tool({x: 1})}",
                &["value".to_owned()],
            ),
            "${args[0]} ${tool({x: 1})}"
        );
    }
}
