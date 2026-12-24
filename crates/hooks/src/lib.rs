//! Port of docker-agent `pkg/hooks` and `pkg/hooks/builtins`: lifecycle
//! hooks (command, builtin, model, evaluator) dispatched by the runtime.
//! Event contracts come from `ruagent_config::hook_events`. See
//! docs/port/hooks.md for the Go -> Rust mapping and deviations.

pub mod builtins;
pub mod config;
pub mod evaluator;
pub mod evaluator_handler;
pub mod executor;
pub mod handler;
mod interim;
pub mod model_handler;
pub mod model_prompt;
pub mod portcullis;
mod protocol;
pub mod template;
pub mod types;

#[cfg(test)]
mod tests;

pub use config::{
    builtin_hook, event_contract, Config, Hook, MatcherConfig, ERR_HOOK_TEMPLATES_DISABLED,
    HOOK_TYPE_BUILTIN, HOOK_TYPE_COMMAND, HOOK_TYPE_EVALUATOR, HOOK_TYPE_MODEL,
};
pub use evaluator_handler::{new_evaluator_factory, EvaluatorOptions};
pub use executor::Executor;
pub use handler::{
    builtin_fn, env_from_context, BuiltinFunc, Handler, HandlerEnv, HandlerFactory, HandlerResult,
    Registry, DEFAULT_REGISTRY,
};
pub use model_handler::{
    new_model_factory, register_response_schema, register_response_shape, ModelClient,
    ResponseShape, SHAPE_GUARD_DECISION, SHAPE_PRE_TOOL_USE_DECISION,
};
pub use types::*;
