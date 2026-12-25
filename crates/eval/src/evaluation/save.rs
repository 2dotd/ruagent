//! Port of `pkg/evaluation/save.go`.

use std::collections::HashSet;
use std::path::{Path, PathBuf};

use chrono::DateTime;
use ruagent_core::chat::{Message as ChatMessage, MessageRole, Usage};
use ruagent_core::tools::{Tool, ToolCall};
use ruagent_runtime::session::store::{SqliteSessionStore, Store};
use ruagent_runtime::session::{Message, Session};
use serde::Serialize;
use serde_json::Value;

use super::agent_image::resolved_agent_image;
use super::error::{Error, Result};
use super::gofmt::{duration_string, round_duration};
use super::session_ext::{
    AssertionsCheck, EvalCriteria, EvalResult, EvalSession, Evaluation, RelevanceCheck,
    RelevanceCriterionResult, SizeCheck, ToolCallsCheck,
};
use super::structured_output::accepted_structured_outputs;
use super::termination::TerminationTracker;
use super::types::{CaseResult, EvalRun, Event, RunOutput, RunOutputConfig};

/// Go `SaveRunSessions`: stores every result session in `<output_dir>/<name>.db`
/// using the regular session store schema.
///
/// Deviation: the runtime SQLite store does not persist `input_id`, `evals`,
/// `eval_result` or evaluation items yet; only the runtime session is saved.
pub async fn save_run_sessions(run: &EvalRun, output_dir: impl AsRef<Path>) -> Result<PathBuf> {
    let output_dir = output_dir.as_ref();
    let db_path = output_dir.join(format!("{}.db", run.name));
    create_dir_all_private(output_dir)
        .map_err(|e| Error::from(e).wrap("creating output directory"))?;
    let store =
        SqliteSessionStore::open(&db_path).map_err(|e| Error::from(e).wrap("creating session store"))?;
    let mut res = Ok(());
    for result in &run.results {
        let Some(sess) = &result.session else { continue };
        if let Err(e) = store.add_session(&sess.session).await {
            res = Err(Error::from(e).wrap(format!("saving session for {:?}", result.title)));
            break;
        }
    }
    let _ = store.close().await;
    res.map(|()| db_path)
}

/// Go `SessionFromEvents`: rebuilds a session from raw container events.
/// The working dir stays empty: the transcript ran inside a container.
pub fn session_from_events(events: &[Event], title: &str, questions: &[String]) -> EvalSession {
    Replay::new(title, questions).run(events)
}

struct Replay<'a> {
    sess: EvalSession,
    questions: &'a [String],
    question_idx: usize,
    user_message_added: bool,
    content: String,
    reasoning: String,
    tool_calls: Vec<ToolCall>,
    tool_definitions: Vec<Tool>,
    agent_name: String,
    model: String,
    usage: Option<Usage>,
    cost: f64,
    timestamp: String,
    // Guards and results can interleave with sibling tool calls: keep the
    // assistant batch intact, then append these items in arrival order.
    pending: Vec<Pending>,
    seen_evaluations: HashSet<String>,
    terminations: TerminationTracker,
}

enum Pending {
    Message(Message),
    Evaluation(Evaluation),
}

fn str_of<'a>(m: &'a serde_json::Map<String, Value>, key: &str) -> Option<&'a str> {
    m.get(key).and_then(Value::as_str)
}

impl<'a> Replay<'a> {
    fn new(title: &str, questions: &'a [String]) -> Self {
        let session = Session::new()
            .with_title(title)
            .with_tools_approved(true)
            .with_non_interactive(true);
        Self {
            sess: EvalSession::new(session),
            questions,
            question_idx: 0,
            user_message_added: false,
            content: String::new(),
            reasoning: String::new(),
            tool_calls: Vec::new(),
            tool_definitions: Vec::new(),
            agent_name: String::new(),
            model: String::new(),
            usage: None,
            cost: 0.0,
            timestamp: String::new(),
            pending: Vec::new(),
            seen_evaluations: HashSet::new(),
            terminations: TerminationTracker::default(),
        }
    }

    fn add_next_question(&mut self, timestamp: String) {
        if let Some(q) = self.questions.get(self.question_idx) {
            self.sess.add_message(Message {
                message: ChatMessage {
                    role: MessageRole::User,
                    content: q.clone(),
                    created_at: timestamp,
                    ..Default::default()
                },
                ..Default::default()
            });
            self.question_idx += 1;
            self.user_message_added = true;
        }
    }

    fn has_batch_boundary(&self) -> bool {
        self.usage.is_some() || !self.pending.is_empty()
    }

    /// Flushes the assistant batch before its deferred evaluations and results.
    fn flush(&mut self) {
        if !self.content.is_empty()
            || !self.reasoning.is_empty()
            || !self.tool_calls.is_empty()
            || self.usage.is_some()
        {
            self.sess.add_message(Message {
                agent_name: self.agent_name.clone(),
                message: ChatMessage {
                    role: MessageRole::Assistant,
                    content: std::mem::take(&mut self.content),
                    reasoning_content: std::mem::take(&mut self.reasoning),
                    tool_calls: std::mem::take(&mut self.tool_calls),
                    tool_definitions: std::mem::take(&mut self.tool_definitions),
                    created_at: std::mem::take(&mut self.timestamp),
                    model: std::mem::take(&mut self.model),
                    usage: self.usage.take(),
                    cost: std::mem::take(&mut self.cost),
                    ..Default::default()
                },
                ..Default::default()
            });
        }
        for item in std::mem::take(&mut self.pending) {
            match item {
                Pending::Evaluation(e) => self.sess.add_evaluation(e),
                Pending::Message(m) => {
                    self.sess.add_message(m);
                }
            }
        }
    }

    fn run(mut self, events: &[Event]) -> EvalSession {
        let outputs = accepted_structured_outputs(events);
        for (index, event) in events.iter().enumerate() {
            let kind = str_of(event, "type").unwrap_or("");
            let ts = parse_event_timestamp(event);
            match kind {
                "user_message" => {
                    if !self.user_message_added {
                        self.flush();
                        self.add_next_question(ts);
                    }
                }
                "agent_choice" | "agent_choice_reasoning" => {
                    if self.has_batch_boundary() {
                        self.flush();
                    }
                    // Event streams may lack a user_message event.
                    if !self.user_message_added {
                        self.add_next_question(ts.clone());
                    }
                    if let Some(content) = str_of(event, "content") {
                        if kind == "agent_choice_reasoning" {
                            self.reasoning.push_str(content);
                        } else {
                            self.content.push_str(content);
                        }
                    }
                    self.observe_agent(event, ts);
                }
                "partial_tool_call" => {
                    if self.has_batch_boundary() {
                        self.flush();
                    }
                }
                "tool_call" => {
                    if let Some(tc) = event.get("tool_call").and_then(Value::as_object) {
                        self.tool_calls.push(parse_tool_call(tc));
                    }
                    // Empty definitions keep indices aligned with the calls.
                    self.tool_definitions.push(
                        event
                            .get("tool_definition")
                            .and_then(Value::as_object)
                            .map(parse_tool_definition)
                            .unwrap_or_default(),
                    );
                    self.observe_agent(event, ts);
                }
                "tool_call_response" => {
                    let is_error = event
                        .get("result")
                        .and_then(Value::as_object)
                        .and_then(|r| r.get("isError"))
                        .and_then(Value::as_bool)
                        .unwrap_or(false);
                    self.pending.push(Pending::Message(Message {
                        message: ChatMessage {
                            role: MessageRole::Tool,
                            content: str_of(event, "response").unwrap_or("").to_string(),
                            tool_call_id: str_of(event, "tool_call_id").unwrap_or("").to_string(),
                            created_at: ts.clone(),
                            is_error,
                            ..Default::default()
                        },
                        ..Default::default()
                    }));
                    if let Some(output) = outputs.get(&index) {
                        self.flush();
                        self.sess.add_message(Message {
                            agent_name: str_of(event, "agent_name").unwrap_or("").to_string(),
                            message: ChatMessage {
                                role: MessageRole::Assistant,
                                content: output.clone(),
                                created_at: ts,
                                ..Default::default()
                            },
                            ..Default::default()
                        });
                    }
                }
                "evaluation_usage" => self.observe_evaluation(event, ts),
                "token_usage" => self.observe_token_usage(event, ts),
                "error" => {
                    self.flush();
                    if let Some(msg) = str_of(event, "error").filter(|m| !m.is_empty()) {
                        self.sess.add_message(Message {
                            message: ChatMessage {
                                role: MessageRole::System,
                                content: format!("Error: {msg}"),
                                created_at: ts,
                                ..Default::default()
                            },
                            ..Default::default()
                        });
                    }
                }
                "session_title" => {
                    if let Some(t) = str_of(event, "title").filter(|t| !t.is_empty()) {
                        self.sess.set_title(t);
                    }
                }
                "budget_exceeded" => {
                    // A budget stop is a structured termination, never an
                    // error; message_added events are ignored entirely.
                    if !self.user_message_added {
                        self.add_next_question(ts);
                    }
                    self.flush();
                    let (term, stop) = self.terminations.observe_budget_exceeded(event);
                    if let Some(t) = term {
                        self.sess.add_termination(t);
                    }
                    if let Some(m) = stop {
                        self.sess.add_message(m);
                    }
                }
                "stream_stopped" => {
                    self.flush();
                    // Multi-turn: the next user_message (or agent_choice) adds the next question.
                    self.user_message_added = false;
                }
                _ => {}
            }
        }
        self.flush();
        while self.question_idx < self.questions.len() {
            self.add_next_question(super::save::now_rfc3339());
        }
        self.sess
    }

    fn observe_agent(&mut self, event: &Event, ts: String) {
        if let Some(name) = str_of(event, "agent_name").filter(|n| !n.is_empty()) {
            self.agent_name = name.to_string();
        }
        if !ts.is_empty() {
            self.timestamp = ts;
        }
    }

    fn observe_evaluation(&mut self, event: &Event, ts: String) {
        let raw = event.get("evaluation").cloned().unwrap_or(Value::Null);
        let evaluation = match serde_json::from_value::<Option<Evaluation>>(raw) {
            Ok(e) => e,
            Err(err) => {
                tracing::warn!(error = %err, "Failed to parse evaluator usage event");
                return;
            }
        };
        let Some(evaluation) = evaluation.filter(|e| !e.id.is_empty()) else {
            tracing::warn!("Ignoring evaluator usage event without an evaluation ID");
            return;
        };
        if !self.seen_evaluations.insert(evaluation.id.clone()) {
            return;
        }
        if !self.user_message_added {
            self.add_next_question(ts);
        }
        self.pending.push(Pending::Evaluation(evaluation));
    }

    fn observe_token_usage(&mut self, event: &Event, ts: String) {
        let Some(usage) = event.get("usage").and_then(Value::as_object) else {
            return;
        };
        // A new per-message usage record also bounds an empty response.
        let last = usage.get("last_message").and_then(Value::as_object);
        if last.is_some() && self.has_batch_boundary() {
            self.flush();
        }
        if !self.user_message_added {
            self.add_next_question(ts.clone());
        }
        // Keep previous values for fields absent from the event.
        let (mut input, mut output, mut cost) = self.sess.tokens_and_cost();
        if let Some(v) = usage.get("input_tokens").and_then(Value::as_f64) {
            input = v as i64;
        }
        if let Some(v) = usage.get("output_tokens").and_then(Value::as_f64) {
            output = v as i64;
        }
        if let Some(v) = usage.get("cost").and_then(Value::as_f64) {
            cost = v;
        }
        self.sess.set_tokens_and_cost(input, output, cost);
        if let Some(last) = last {
            self.usage = Some(parse_message_usage(last));
            if self.agent_name.is_empty() {
                self.agent_name = str_of(event, "agent_name").unwrap_or("").to_string();
            }
            if self.timestamp.is_empty() {
                self.timestamp = ts;
            }
            if let Some(m) = str_of(last, "Model") {
                self.model = m.to_string();
            }
            if let Some(c) = last.get("Cost").and_then(Value::as_f64) {
                self.cost = c;
            }
        }
    }
}

/// Go `parseToolCall`.
pub(crate) fn parse_tool_call(tc: &serde_json::Map<String, Value>) -> ToolCall {
    let mut call = ToolCall::default();
    if let Some(id) = str_of(tc, "id") {
        call.id = id.to_string();
    }
    if let Some(kind) = str_of(tc, "type") {
        call.kind = kind.to_string();
    }
    if let Some(f) = tc.get("function").and_then(Value::as_object) {
        if let Some(name) = str_of(f, "name") {
            call.function.name = name.to_string();
        }
        if let Some(args) = str_of(f, "arguments") {
            call.function.arguments = args.to_string();
        }
    }
    call
}

/// Go `parseToolDefinition`.
pub(crate) fn parse_tool_definition(td: &serde_json::Map<String, Value>) -> Tool {
    let mut tool = Tool::default();
    if let Some(v) = str_of(td, "name") {
        tool.name = v.to_string();
    }
    if let Some(v) = str_of(td, "category") {
        tool.category = v.to_string();
    }
    if let Some(v) = str_of(td, "description") {
        tool.description = v.to_string();
    }
    if let Some(v) = td.get("parameters") {
        tool.parameters = v.clone();
    }
    tool
}

/// Go `parseMessageUsage`: snake_case keys first, Go field names as fallback.
pub(crate) fn parse_message_usage(m: &serde_json::Map<String, Value>) -> Usage {
    let get = |snake: &str, go: &str| {
        m.get(snake)
            .and_then(Value::as_f64)
            .or_else(|| m.get(go).and_then(Value::as_f64))
            .map_or(0, |v| v as i64)
    };
    Usage {
        input_tokens: get("input_tokens", "InputTokens"),
        output_tokens: get("output_tokens", "OutputTokens"),
        cached_input_tokens: get("cached_input_tokens", "CachedInputTokens"),
        cache_write_tokens: get("cached_write_tokens", "CacheWriteTokens"),
        reasoning_tokens: get("reasoning_tokens", "ReasoningTokens"),
        ..Default::default()
    }
}

pub(crate) fn now_rfc3339() -> String {
    chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Secs, true)
}

/// Go `parseEventTimestamp`: the event's RFC 3339 timestamp, else now.
pub(crate) fn parse_event_timestamp(event: &Event) -> String {
    match str_of(event, "timestamp") {
        Some(ts) if !ts.is_empty() && DateTime::parse_from_rfc3339(ts).is_ok() => ts.to_string(),
        _ => now_rfc3339(),
    }
}

/// Go `SaveRunJSON`: the raw run (kept for debugging).
pub fn save_run_json(run: &EvalRun, output_dir: impl AsRef<Path>) -> Result<PathBuf> {
    save_json(run, &output_dir.as_ref().join(format!("{}.json", run.name)))
}

/// Go `SaveRunSessionsJSON`: run metadata plus every session with its eval
/// criteria and scoring outcome.
pub fn save_run_sessions_json(run: &mut EvalRun, output_dir: impl AsRef<Path>) -> Result<PathBuf> {
    for r in &mut run.results {
        populate_eval_result(r);
    }
    let output = RunOutput {
        name: run.name.clone(),
        timestamp: run.timestamp,
        duration: duration_string(round_duration(
            run.duration,
            std::time::Duration::from_millis(1),
        )),
        config: RunOutputConfig {
            agent: run.config.agent_filename.clone(),
            flavors: run.config.flavors.clone(),
            judge_model: run.config.judge_model.clone(),
            judge_type: run.config.judge_type.clone(),
            concurrency: run.config.concurrency,
            evals_dir: run.config.evals_dir.clone(),
            base_image: run.config.base_image.clone(),
            agent_image: resolved_agent_image(&run.config),
            container_runtime: run.config.container_runtime.clone(),
        },
        summary: run.summary.clone(),
        sessions: run.results.iter().filter_map(|r| r.session.clone()).collect(),
    };
    save_json(&output, &output_dir.as_ref().join(format!("{}.json", run.name)))
}

/// Go `populateEvalResult`: copies scoring data into the session's EvalResult.
pub(crate) fn populate_eval_result(result: &mut CaseResult) {
    let (successes, failures) = result.check_results();
    let Some(sess) = result.session.as_ref() else {
        return;
    };
    let mut eval = EvalResult {
        passed: failures.is_empty(),
        successes,
        failures,
        error: result.error.clone(),
        cost: result.cost,
        output_tokens: result.output_tokens,
        // Informational only: does not take part in scoring.
        termination: sess.termination().cloned(),
        ..Default::default()
    };
    if !result.size_expected.is_empty() {
        eval.checks.size = Some(SizeCheck {
            passed: result.size == result.size_expected,
            actual: result.size.clone(),
            expected: result.size_expected.clone(),
        });
    }
    if result.tool_calls_expected > 0.0 {
        eval.checks.tool_calls = Some(ToolCallsCheck {
            passed: result.tool_calls_score >= 1.0,
            score: result.tool_calls_score,
        });
    }
    if result.relevance_expected > 0.0 {
        eval.checks.relevance = Some(RelevanceCheck {
            passed: result.relevance_passed >= result.relevance_expected,
            passed_count: result.relevance_passed,
            total: result.relevance_expected,
            results: result
                .relevance_results
                .iter()
                .map(|r| RelevanceCriterionResult {
                    criterion: r.criterion.clone(),
                    passed: r.passed,
                    reason: r.reason.clone(),
                    probability: r.probability,
                })
                .collect(),
        });
    }
    if result.assertions_total > 0 {
        eval.checks.assertions = Some(AssertionsCheck {
            passed: result.assertions_passed >= result.assertions_total,
            passed_count: result.assertions_passed as i64,
            total: result.assertions_total as i64,
            results: result.assertion_results.clone(),
        });
    }
    if let Some(sess) = result.session.as_mut() {
        sess.eval_result = Some(eval);
    }
}

/// Go `Save`: writes `evals/<filename or session id>.json` (relative to the
/// working directory), adding `_N` suffixes to avoid clobbering.
pub fn save(sess: &mut EvalSession, filename: &str) -> Result<PathBuf> {
    save_in(Path::new("evals"), sess, filename)
}

/// [`save`] with an explicit evals directory.
pub fn save_in(dir: &Path, sess: &mut EvalSession, filename: &str) -> Result<PathBuf> {
    let base = if filename.is_empty() {
        sess.id.clone()
    } else {
        filename.to_string()
    };
    let mut eval_file = dir.join(format!("{base}.json"));
    let mut number = 1;
    while eval_file.exists() {
        eval_file = dir.join(format!("{base}_{number}.json"));
        number += 1;
    }
    // Empty criteria make the file easy to discover and fill in.
    if sess.evals.is_none() {
        sess.evals = Some(EvalCriteria {
            relevance: Some(Vec::new()),
            ..Default::default()
        });
    }
    save_json(&*sess, &eval_file)
}

fn save_json(value: &impl Serialize, output_path: &Path) -> Result<PathBuf> {
    let data = serde_json::to_vec_pretty(value)?;
    if let Some(parent) = output_path.parent().filter(|p| !p.as_os_str().is_empty()) {
        create_dir_all_private(parent)?;
    }
    write_private(output_path, &data)?;
    Ok(output_path.to_path_buf())
}

fn create_dir_all_private(dir: &Path) -> std::io::Result<()> {
    let mut b = std::fs::DirBuilder::new();
    b.recursive(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        b.mode(0o700);
    }
    b.create(dir)
}

pub(crate) fn write_private(path: &Path, data: &[u8]) -> std::io::Result<()> {
    let mut o = std::fs::OpenOptions::new();
    o.write(true).create(true).truncate(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        o.mode(0o600);
    }
    std::io::Write::write_all(&mut o.open(path)?, data)
}
