//! Port of `pkg/evaluation/types.go`.

use std::sync::Arc;
use std::time::Duration;

use chrono::{DateTime, Utc};
use ruagent_core::chat::MessageRole;
use ruagent_runtime::session::{Item, Session};
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use serde_json::{Map, Value};

use super::gofmt::{self, duration_nanos, time_serde};
use super::judge::RelevanceResult;
use super::session_ext::{AssertionResult, EvalCriteria, EvalSession};

/// A raw `docker agent run --exec --json` event (Go `map[string]any`).
pub type Event = Map<String, Value>;

/// Go `InputSession`: an eval file's session plus its source path.
#[derive(Debug, Clone)]
pub struct InputSession {
    pub session: Arc<EvalSession>,
    /// Path to the source eval file (not serialized).
    pub source_path: String,
    /// Repeat iteration (1-based); 0 means no repeat.
    pub repeat_index: usize,
}

impl InputSession {
    pub fn new(session: EvalSession) -> Self {
        Self {
            session: Arc::new(session),
            source_path: String::new(),
            repeat_index: 0,
        }
    }

    /// Title with an optional `#N` repeat suffix.
    pub(crate) fn display_title(&self) -> String {
        if self.repeat_index > 0 {
            format!("{} #{}", self.session.title, self.repeat_index)
        } else {
            self.session.title.clone()
        }
    }

    /// The session's criteria, or empty criteria when it declares none.
    pub(crate) fn criteria(&self) -> EvalCriteria {
        self.session.evals.clone().unwrap_or_default()
    }
}

/// Go `evaluation.Result`: the outcome of a single eval case. Renamed because
/// `Result` is the error-result alias in Rust.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct CaseResult {
    pub input_path: String,
    pub title: String,
    pub question: String,
    pub response: String,
    pub cost: f64,
    pub output_tokens: i64,
    pub size: String,
    pub size_expected: String,
    pub tool_calls_score: f64,
    #[serde(rename = "tool_calls_score_expected")]
    pub tool_calls_expected: f64,
    #[serde(rename = "relevance")]
    pub relevance_passed: f64,
    pub relevance_expected: f64,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub relevance_results: Vec<RelevanceResult>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub assertion_results: Vec<AssertionResult>,
    pub assertions_passed: usize,
    pub assertions_total: usize,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub error: String,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub raw_output: Vec<Event>,
    /// Full session for database storage (Go `json:"-"`).
    #[serde(skip)]
    pub session: Option<EvalSession>,
}

impl CaseResult {
    /// Go `checkResults`: (successes, failures) for this result.
    pub(crate) fn check_results(&self) -> (Vec<String>, Vec<String>) {
        if !self.error.is_empty() {
            return (Vec::new(), vec![self.error.clone()]);
        }
        let mut successes = Vec::new();
        let mut failures = Vec::new();

        if !self.size_expected.is_empty() {
            if self.size_expected == self.size {
                successes.push(format!("size {}", self.size));
            } else {
                failures.push(format!(
                    "size expected {}, got {}",
                    self.size_expected, self.size
                ));
            }
        }

        if self.tool_calls_expected > 0.0 {
            if self.tool_calls_score >= 1.0 {
                successes.push("tool calls".to_string());
            } else {
                failures.push(format!("tool calls score {:.2}", self.tool_calls_score));
            }
        }

        if self.relevance_expected > 0.0 {
            if self.relevance_passed >= self.relevance_expected {
                successes.push(format!(
                    "relevance {:.0}/{:.0}",
                    self.relevance_passed, self.relevance_expected
                ));
            } else {
                for r in self.relevance_results.iter().filter(|r| !r.passed) {
                    if r.reason.is_empty() {
                        failures.push(format!("relevance: {}", r.criterion));
                    } else {
                        failures.push(format!(
                            "relevance: {} (reason: {})",
                            r.criterion, r.reason
                        ));
                    }
                }
            }
        }

        if self.assertions_total > 0 {
            if self.assertions_passed >= self.assertions_total {
                successes.push(format!(
                    "assertions {}/{}",
                    self.assertions_passed, self.assertions_total
                ));
            } else {
                for a in self.assertion_results.iter().filter(|a| !a.passed) {
                    if a.reason.is_empty() {
                        failures.push(format!("assertion: {}", a.name));
                    } else {
                        failures.push(format!("assertion {}: {}", a.name, a.reason));
                    }
                }
            }
        }

        (successes, failures)
    }
}

/// Go `Summary`: aggregate statistics across all evaluations.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Summary {
    pub total_evals: usize,
    pub failed_evals: usize,
    pub total_cost: f64,
    pub sizes_passed: usize,
    pub sizes_total: usize,
    pub tools_f1_sum: f64,
    pub tools_count: usize,
    pub relevance_passed: f64,
    pub relevance_total: f64,
    pub assertions_passed: usize,
    pub assertions_total: usize,
    /// Populated only when `--repeat > 1`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub repeat_metrics: Option<RepeatMetrics>,
}

/// Go `EvalRun`: results and metadata of an evaluation run.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct EvalRun {
    pub name: String,
    #[serde(with = "time_serde")]
    pub timestamp: DateTime<Utc>,
    #[serde(with = "duration_nanos")]
    pub duration: Duration,
    /// Used to build [`RunOutput`]; not serialized directly.
    #[serde(skip)]
    pub config: Config,
    #[serde(default, deserialize_with = "null_as_empty")]
    pub results: Vec<CaseResult>,
    #[serde(default)]
    pub summary: Summary,
}

impl Default for EvalRun {
    fn default() -> Self {
        Self {
            name: String::new(),
            timestamp: gofmt::zero_time(),
            duration: Duration::ZERO,
            config: Config::default(),
            results: Vec::new(),
            summary: Summary::default(),
        }
    }
}

/// Go `RunOutput`: top-level structure of the run JSON output.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RunOutput {
    #[serde(default)]
    pub name: String,
    #[serde(with = "time_serde", default = "gofmt::zero_time")]
    pub timestamp: DateTime<Utc>,
    #[serde(default)]
    pub duration: String,
    #[serde(default)]
    pub config: RunOutputConfig,
    #[serde(default)]
    pub summary: Summary,
    /// Go nil slice: `null` when there are no sessions.
    #[serde(
        default,
        serialize_with = "empty_as_null",
        deserialize_with = "null_as_empty"
    )]
    pub sessions: Vec<EvalSession>,
}

/// Go `RunOutputConfig`: the evaluation run configuration.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct RunOutputConfig {
    pub agent: String,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub flavors: Vec<String>,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub judge_model: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub judge_type: String,
    pub concurrency: usize,
    pub evals_dir: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub base_image: String,
    /// The resolved image (see `resolved_agent_image`); always present so
    /// `--agent-image none` is distinguishable from older runs.
    pub agent_image: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub container_runtime: String,
}

/// Go `Config`: configuration for evaluation runs.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Config {
    /// Path to the agent configuration file.
    pub agent_filename: String,
    /// Selected config patches, in application order.
    pub flavors: Vec<String>,
    /// Directory containing evaluation files.
    pub evals_dir: String,
    /// provider/model reference or named evaluator for relevance checking.
    pub judge_model: String,
    /// `llm` (default) or `evaluator`.
    pub judge_type: String,
    /// Number of concurrent runs.
    pub concurrency: usize,
    /// File descriptor for terminal size queries.
    pub tty_fd: i32,
    /// Only run evaluations matching these patterns.
    pub only: Vec<String>,
    /// Custom base image for running evaluations.
    pub base_image: String,
    /// Image injected into eval containers ("" = pin to host version, "none" = skip).
    pub agent_image: String,
    /// Keep containers after evaluation (skip `--rm`).
    pub keep_containers: bool,
    /// Variables to pass: `KEY` (value from env) or `KEY=VALUE`.
    pub env_vars: Vec<String>,
    /// Number of times to repeat each evaluation (default 1).
    pub repeat: usize,
    /// Docker-compatible container runtime executable (default "docker").
    pub container_runtime: String,
}

/// Go `DefaultContainerRuntime`.
pub const DEFAULT_CONTAINER_RUNTIME: &str = "docker";

impl Config {
    /// Go `containerRuntimeOrDefault`.
    pub(crate) fn container_runtime_or_default(&self) -> &str {
        if self.container_runtime.is_empty() {
            DEFAULT_CONTAINER_RUNTIME
        } else {
            &self.container_runtime
        }
    }
}

/// Go `RepeatMetrics`: pass@k ("any pass") and pass^k ("all pass").
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct RepeatMetrics {
    pub k: usize,
    #[serde(rename = "pass_at_k")]
    pub pass_k: f64,
    #[serde(rename = "pass_hat_k")]
    pub hat_k: f64,
    pub total: usize,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub evals: Vec<RepeatEvalMetrics>,
}

/// Go `RepeatEvalMetrics`: observed stability of one source evaluation.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct RepeatEvalMetrics {
    pub input_path: String,
    pub status: String,
    pub passed: usize,
    pub total: usize,
    pub errors: usize,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub failed_runs: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cost: Option<RepeatCostMetrics>,
}

/// Go `RepeatCostMetrics`: costs of repetitions without execution errors.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct RepeatCostMetrics {
    pub samples: usize,
    pub median: f64,
    pub min: f64,
    pub max: f64,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub outliers: Vec<RepeatCostOutlier>,
}

/// Go `RepeatCostOutlier`: a repetition costing more than twice the median.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct RepeatCostOutlier {
    pub title: String,
    pub cost: f64,
}

pub(crate) fn get_user_messages(sess: &Session) -> Vec<String> {
    sess.get_all_messages()
        .into_iter()
        .filter(|m| m.message.role == MessageRole::User)
        .map(|m| m.message.content)
        .collect()
}

pub(crate) fn extract_tool_calls(items: &[Item]) -> Vec<String> {
    let mut names = Vec::new();
    for item in items {
        if let Some(m) = &item.message {
            names.extend(m.message.tool_calls.iter().map(|tc| tc.function.name.clone()));
        }
        if let Some(sub) = &item.sub_session {
            names.extend(extract_tool_calls(&sub.messages));
        }
    }
    names
}

fn empty_as_null<S: Serializer, T: Serialize>(v: &[T], s: S) -> Result<S::Ok, S::Error> {
    if v.is_empty() {
        s.serialize_none()
    } else {
        v.serialize(s)
    }
}

fn null_as_empty<'de, D: Deserializer<'de>, T: Deserialize<'de>>(d: D) -> Result<Vec<T>, D::Error> {
    Ok(Option::<Vec<T>>::deserialize(d)?.unwrap_or_default())
}
