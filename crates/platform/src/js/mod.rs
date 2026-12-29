//! Port of docker-agent `pkg/js`, currently the command evaluator used by
//! `pkg/runtime/jscommands`.

#[cfg(feature = "js")]
mod evaluator;
#[cfg(not(feature = "js"))]
mod evaluator_off;

#[cfg(feature = "js")]
pub use evaluator::Evaluator;
#[cfg(not(feature = "js"))]
pub use evaluator_off::Evaluator;
