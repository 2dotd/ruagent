//! Port of docker-agent `pkg/evaluation`: runs eval sessions against an agent
//! inside containers, scores them (size, tool-call F1, judge relevance,
//! assertions), reports and saves the results, and gates against baselines.

mod agent_image;
mod assertions;
mod baseline;
mod build;
mod command;
mod error;
mod eval;
mod gofmt;
mod judge;
mod judge_container;
mod judge_evaluator;
mod judge_factory;
mod judge_llm;
mod names;
mod progress;
mod reference;
mod repeat;
mod runtime_config;
mod save;
mod scoring;
mod session_ext;
mod singleflight;
mod structured_output;
mod tabwriter;
mod termination;
mod types;
mod writer;

#[cfg(test)]
mod tests;

pub use agent_image::{default_agent_image, resolved_agent_image, NO_AGENT_IMAGE};
pub use assertions::AssertionResult;
pub use baseline::{
    compare, load_baseline, metrics_of, print_comparison, Baseline, Comparison, EvalChange,
    MetricDelta, Metrics, MAX_TOLERANCE,
};
pub use command::{Command, CommandError, CommandOutput, CommandRunner, TokioCommandRunner};
pub use error::{Error, Result};
pub use eval::{evaluate, Runner};
pub use gofmt::{duration_string, format_time};
pub use judge::{Judge, JudgeBackend, Judgment, RelevanceResult};
pub use judge_evaluator::{Evaluator, EvaluatorResult};
pub use judge_factory::{JUDGE_TYPE_EVALUATOR, JUDGE_TYPE_LLM};
pub use names::generate_run_name;
pub use runtime_config::{
    AgentSource, ConfigLoader, EvaluatorFactory, EvaluatorOptions, FileConfigLoader, FileSource,
    ProviderEvaluatorFactory, RuntimeConfig,
};
pub use save::{
    save, save_in, save_run_json, save_run_sessions, save_run_sessions_json, session_from_events,
};
pub use session_ext::{
    Assertion, AssertionsCheck, EvalCriteria, EvalResult, EvalResultChecks, EvalSession,
    Evaluation, ItemRef, RelevanceCheck, RelevanceCriterionResult, SizeCheck, ToolCallsCheck,
};
pub use structured_output::STRUCTURED_OUTPUT_TOOL_NAME;
pub use types::{
    CaseResult, Config, EvalRun, Event, InputSession, RepeatCostMetrics, RepeatCostOutlier,
    RepeatEvalMetrics, RepeatMetrics, RunOutput, RunOutputConfig, Summary,
    DEFAULT_CONTAINER_RUNTIME,
};
pub use writer::{Discard, SharedWriter, Stdout, Writer};
