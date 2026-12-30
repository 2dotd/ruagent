//! Port of docker-agent `pkg/js`: the command evaluator used by
//! `pkg/runtime/jscommands` (`NewEvaluator`) and the template expander
//! (`NewJsExpander`, `ExpandMapFunc`). The `js` feature mirrors Go's
//! `docker_agent_no_js_expansion` build tag (engine on by default).

mod braces;
mod lookup;

#[cfg(feature = "js")]
mod evaluator;
#[cfg(not(feature = "js"))]
mod evaluator_off;
#[cfg(feature = "js")]
mod expander;
#[cfg(not(feature = "js"))]
mod expander_off;

#[cfg(feature = "js")]
pub use evaluator::Evaluator;
#[cfg(not(feature = "js"))]
pub use evaluator_off::Evaluator;
#[cfg(feature = "js")]
pub use expander::{expand_map_func, Expander};
#[cfg(not(feature = "js"))]
pub use expander_off::{expand_map_func, Expander};
