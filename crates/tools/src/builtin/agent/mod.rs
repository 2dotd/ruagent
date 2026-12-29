//! Port of `pkg/tools/builtin/agent` (`agent.go`, `wait.go`): the
//! background sub-agent toolset (`run`/`list`/`view`/`stop`/`wait`).
//! Tool-name constants are frozen API.
//!
//! Deviations from Go:
//! - the OTel span plumbing of `HandleRun` (WithNewRoot, span links, gen_ai
//!   attributes) is not ported; the lifecycle logs become `tracing::debug!`
//! - Go's optional `SessionSubAgentResolver` interface is a default method on
//!   [`Runner`] returning `Option`; `None` falls back to
//!   `current_agent_sub_agent_names`
//! - `handle_list`/`handle_view`/`handle_stop`/`handle_wait` drop Go's unused
//!   `*session.Session` parameter; only `handle_run` takes a session
//! - a cancelled wait always reports `context canceled`: the Rust context has
//!   no deadline error to tell apart from cancellation
//! - `list_background_agents` has no parameters in Go (nil); the port keeps
//!   `Value::Null` rather than Go's omitted field
//! - Go `Handler.RegisterHandlers` is runtime wiring, not part of this tool
//!   crate: all five handler methods are complete here, while production
//!   registration remains with the runtime background-agent integration
//! - the session is generic `S: Clone + Send + Sync` (the runtime will use
//!   `SharedSession = Arc<RwLock<Session>>`); `Arc::ptr_eq` on `S` reproduces
//!   Go's `assert.Same` session identity checks

pub mod types;

pub use types::{
    RunBackgroundAgentArgs, StopBackgroundAgentArgs, ViewBackgroundAgentArgs,
    WaitBackgroundAgentsArgs, WaitResult, WaitTaskResult, run_background_agent_schema,
    stop_background_agent_schema, view_background_agent_schema, wait_background_agents_schema,
};

use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicI32, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use ruagent_core::context::Context;
use ruagent_core::tools::{
    Tool, ToolAnnotations, ToolCall, ToolCallResult, ToolSet as CoreToolSet,
};
use ruagent_core::{Error, Result};
use ruagent_platform_ext::worktree::Worktree;
use tokio_util::sync::CancellationToken;
use tokio_util::task::TaskTracker;

use crate::capabilities::Instructable;
use crate::handler::{result_json, unmarshal_tool_arguments};

/// Go `ToolNameRunBackgroundAgent`.
pub const TOOL_NAME_RUN_BACKGROUND_AGENT: &str = "run_background_agent";
/// Go `ToolNameListBackgroundAgents`.
pub const TOOL_NAME_LIST_BACKGROUND_AGENTS: &str = "list_background_agents";
/// Go `ToolNameViewBackgroundAgent`.
pub const TOOL_NAME_VIEW_BACKGROUND_AGENT: &str = "view_background_agent";
/// Go `ToolNameStopBackgroundAgent`.
pub const TOOL_NAME_STOP_BACKGROUND_AGENT: &str = "stop_background_agent";
/// Go `ToolNameWaitBackgroundAgents`.
pub const TOOL_NAME_WAIT_BACKGROUND_AGENTS: &str = "wait_background_agents";

/// Go `maxConcurrentTasks`: the maximum number of simultaneously running
/// background agent tasks.
pub const MAX_CONCURRENT_TASKS: usize = 20;
/// Go `maxTotalTasks`: caps total stored tasks (running + completed) to
/// prevent unbounded memory growth.
pub const MAX_TOTAL_TASKS: usize = 100;
/// Go `maxOutputBytes`: caps the live output buffer per task, mirroring the
/// shell tool's limit.
pub const MAX_OUTPUT_BYTES: usize = 10 * 1024 * 1024; // 10 MB

/// Go `defaultWaitTimeout` (seconds).
const DEFAULT_WAIT_TIMEOUT: i64 = 300;
/// Go `maxWaitTimeout` (seconds).
const MAX_WAIT_TIMEOUT: i64 = 3600;
/// Go `maxWaitOutputBytes`: per-entry output/error cap in wait results.
const MAX_WAIT_OUTPUT_BYTES: usize = 4096;

/// Go `taskRunning`.
const STATUS_RUNNING: i32 = 0;
/// Go `taskCompleted`.
const STATUS_COMPLETED: i32 = 1;
/// Go `taskStopped`.
const STATUS_STOPPED: i32 = 2;
/// Go `taskFailed`.
const STATUS_FAILED: i32 = 3;

/// Go `taskStatus.String`.
pub(crate) fn status_to_string(status: i32) -> &'static str {
    match status {
        STATUS_RUNNING => "running",
        STATUS_COMPLETED => "completed",
        STATUS_STOPPED => "stopped",
        STATUS_FAILED => "failed",
        _ => "unknown",
    }
}

/// Go `time.Duration.String` for a duration rounded to whole seconds
/// (shared shape with the backgroundjobs port).
fn rounded_seconds(d: Duration) -> String {
    let secs = (d.as_millis() + 500) / 1000;
    match (secs / 3600, (secs % 3600) / 60, secs % 60) {
        (0, 0, s) => format!("{s}s"),
        (0, m, s) => format!("{m}m{s}s"),
        (h, m, s) => format!("{h}h{m}m{s}s"),
    }
}

/// Callback invoked when a background task creates an isolated worktree.
pub type OnWorktree = Box<dyn Fn(&Worktree) + Send>;

/// Callback invoked when a background task streams output content.
pub type OnContent = Box<dyn Fn(&str) + Send>;

/// Go `RunParams`: holds the parameters for running a sub-agent. The two
/// callbacks mirror Go's `OnWorktree`/`OnContent` func fields; the handler
/// wires them to the task's own setters.
pub struct RunParams<S> {
    /// Go `Worktree`.
    pub worktree: bool,
    /// Go `OnWorktree`: reports the isolated checkout back to the handler.
    pub on_worktree: Option<OnWorktree>,
    /// Go `AgentName`.
    pub agent_name: String,
    /// Go `Task`.
    pub task: String,
    /// Go `ExpectedOutput`.
    pub expected_output: String,
    /// Go `ParentSession`.
    pub parent_session: S,
    /// Go `OnContent`: appends streamed content to the task's output buffer.
    pub on_content: Option<OnContent>,
}

/// Go `RunResult`: holds the outcome of a sub-agent execution.
#[derive(Debug, Default, Clone)]
pub struct RunResult {
    /// Go `Result`: final assistant message on completion.
    pub result: String,
    /// Go `ErrMsg`: error detail if failed.
    pub err_msg: String,
}

/// Go `Runner`: abstracts the runtime dependency for background agent
/// execution.
///
/// Go's optional [`SessionSubAgentResolver`] is the [`Runner::sub_agent_names`]
/// default method: `Some` resolves dispatchable sub-agents from the calling
/// session (a pinned background session resolves to its pinned agent, so a
/// nested `run_background_agent` dispatched from a detached background task
/// validates against the actual caller, not whatever the concurrent foreground
/// loop's current agent points at — #3886); `None` keeps the legacy shared
/// current-agent method as the compatibility fallback.
#[async_trait]
pub trait Runner<S>: Send + Sync + 'static {
    /// Go `CurrentAgentSubAgentNames`: the names of the current agent's
    /// sub-agents.
    fn current_agent_sub_agent_names(&self) -> Vec<String>;

    /// Go `RunAgent`: starts a sub-agent and blocks until completion or
    /// cancellation.
    async fn run_agent(&self, ctx: &Context, params: RunParams<S>) -> RunResult;

    /// Go `SessionSubAgentResolver.SubAgentNames` (optional): the names of the
    /// sub-agents the given session's agent may dispatch to.
    fn sub_agent_names(&self, _sess: &S) -> Option<Vec<String>> {
        None
    }
}

/// Go `task`: tracks a single background sub-agent execution.
pub(crate) struct Task {
    /// Go `id`.
    id: String,
    /// Go `agentName`.
    agent_name: String,
    /// Go `cancel`: cancels the task's execution context.
    cancel: CancellationToken,
    /// Go `done`: cancelled after execution and cleanup, not when
    /// cancellation is requested.
    done: CancellationToken,
    /// Go `startTime`.
    start_time: tokio::time::Instant,
    /// Go `status atomic.Int32`.
    status: AtomicI32,
    /// Go `result`: written before the CAS so readers who observe completed
    /// always see the populated value.
    result: Mutex<String>,
    /// Go `errMsg`.
    err_msg: Mutex<String>,
    /// Go `outputMu` protects the output, output_bytes, view_count,
    /// last_viewed_output_bytes and worktree fields.
    output: Mutex<TaskOutput>,
}

/// The output section of a [`Task`], guarded by one mutex like Go's
/// `outputMu`.
#[derive(Default)]
struct TaskOutput {
    /// Go `worktree` (guarded by outputMu).
    worktree: Option<Worktree>,
    /// Go `output strings.Builder`.
    output: String,
    /// Go `outputBytes`.
    output_bytes: usize,
    /// Go `viewCount`.
    view_count: usize,
    /// Go `lastViewedOutputBytes`.
    last_viewed_output_bytes: usize,
}

impl Default for Task {
    fn default() -> Self {
        Self {
            id: String::new(),
            agent_name: String::new(),
            cancel: CancellationToken::new(),
            done: CancellationToken::new(),
            start_time: tokio::time::Instant::now(),
            status: AtomicI32::new(STATUS_RUNNING),
            result: Mutex::new(String::new()),
            err_msg: Mutex::new(String::new()),
            output: Mutex::new(TaskOutput::default()),
        }
    }
}

impl Task {
    /// Go `loadStatus`.
    fn load_status(&self) -> i32 {
        self.status.load(Ordering::SeqCst)
    }

    /// Go `storeStatus`.
    fn store_status(&self, status: i32) {
        self.status.store(status, Ordering::SeqCst);
    }

    /// Go `finish`: CAS running → next.
    fn finish(&self, next: i32) -> bool {
        self.status
            .compare_exchange(STATUS_RUNNING, next, Ordering::SeqCst, Ordering::SeqCst)
            .is_ok()
    }

    /// Go `writeOutput`: appends content to the task's live output buffer,
    /// respecting the maxOutputBytes cap. Safe for concurrent use.
    fn write_output(&self, content: &str) {
        let mut out = self.output.lock().unwrap();
        if out.output_bytes < MAX_OUTPUT_BYTES {
            out.output.push_str(content);
            out.output_bytes += content.len();
        }
    }

    /// Go `formatView`: builds the human-readable output section for
    /// HandleView. Covers all terminal and in-progress states; the caller
    /// supplies the pre-loaded status and elapsed duration.
    fn format_view(&self, status: i32, elapsed: Duration) -> String {
        let mut out = String::new();
        out.push_str(&format!("Task ID: {}\n", self.id));
        out.push_str(&format!("Agent:   {}\n", self.agent_name));
        out.push_str(&format!("Status:  {}\n", status_to_string(status)));
        out.push_str(&format!("Runtime: {}\n", rounded_seconds(elapsed)));
        out.push_str(&self.worktree_summary());
        out.push_str("\n--- Output ---\n");

        match status {
            STATUS_COMPLETED => {
                let result = self.result.lock().unwrap();
                if result.is_empty() {
                    out.push_str("<no output>");
                } else {
                    out.push_str(&result);
                }
            }
            STATUS_FAILED => {
                out.push_str("<task failed>");
                let err_msg = self.err_msg.lock().unwrap();
                if !err_msg.is_empty() {
                    out.push_str(&format!("\nError: {err_msg}"));
                }
            }
            STATUS_STOPPED => {
                out.push_str("<task was stopped>");
            }
            // taskRunning (or any unexpected value)
            _ => {
                let mut guard = self.output.lock().unwrap();
                let progress = guard.output.clone();
                let truncated = guard.output_bytes >= MAX_OUTPUT_BYTES;
                let current_bytes = guard.output_bytes;

                let view_count = if current_bytes == guard.last_viewed_output_bytes {
                    guard.view_count += 1;
                    guard.view_count
                } else {
                    guard.view_count = 1;
                    guard.last_viewed_output_bytes = current_bytes;
                    1
                };
                drop(guard);

                if !progress.is_empty() {
                    out.push_str(&progress);
                    if truncated {
                        out.push_str("\n\n[output truncated at 10MB limit — still running...]");
                    } else {
                        out.push_str("\n\n[still running...]");
                    }
                } else {
                    out.push_str("<no output yet — still running>");
                }
                if view_count > 1 {
                    out.push_str(&format!(
                        "\n\n[No new output since last check — poll #{view_count}]"
                    ));
                }
            }
        }

        out
    }

    /// Go `setWorktree`: stores a copy under the output lock.
    fn set_worktree(&self, wt: &Worktree) {
        self.output.lock().unwrap().worktree = Some(wt.clone());
    }

    /// Go `worktreeSnapshot`: a copy, so callers cannot mutate the task's
    /// state through it.
    fn worktree_snapshot(&self) -> Option<Worktree> {
        self.output.lock().unwrap().worktree.clone()
    }

    /// Go `worktreeSummary`.
    fn worktree_summary(&self) -> String {
        if let Some(wt) = self.worktree_snapshot() {
            let mut summary = format!(
                "Worktree: {}\nBranch:   {}\nBase:     {}\nRetained for inspection and merging; only committed changes can be merged.\n",
                wt.dir.display(),
                wt.branch,
                wt.base_commit
            );
            for warning in &wt.warnings {
                summary.push_str(&format!("Warning: {warning}\n"));
            }
            summary
        } else {
            String::new()
        }
    }

    /// Go `(*task).waitResult` (wait.go).
    fn wait_result(&self) -> WaitTaskResult {
        let mut entry = WaitTaskResult {
            task_id: self.id.clone(),
            done: self.done.is_cancelled(),
            ..Default::default()
        };
        if let Some(wt) = self.worktree_snapshot() {
            entry.worktree = wt.dir.display().to_string();
            entry.branch = wt.branch;
            entry.base_commit = wt.base_commit;
            entry.warnings = wt.warnings;
        }
        let status = self.load_status();
        entry.status = status_to_string(status).to_string();
        match status {
            STATUS_COMPLETED => {
                let result = self.result.lock().unwrap();
                entry.output =
                    ruagent_core::chat::truncate_utf8_bytes(&result, MAX_WAIT_OUTPUT_BYTES)
                        .to_string();
                entry.truncated = entry.output.len() < result.len();
            }
            STATUS_FAILED => {
                let err_msg = self.err_msg.lock().unwrap();
                entry.error =
                    ruagent_core::chat::truncate_utf8_bytes(&err_msg, MAX_WAIT_OUTPUT_BYTES)
                        .to_string();
                entry.truncated = entry.error.len() < err_msg.len();
            }
            _ => {
                let guard = self.output.lock().unwrap();
                entry.output =
                    ruagent_core::chat::truncate_utf8_bytes(&guard.output, MAX_WAIT_OUTPUT_BYTES)
                        .to_string();
                entry.truncated = entry.output.len() < guard.output_bytes
                    || guard.output_bytes >= MAX_OUTPUT_BYTES;
            }
        }
        entry
    }
}

/// Go `Handler`'s admission state, shared with spawned tasks so the spawn
/// cleanup can release admission without borrowing the handler. The mutex is
/// Go's `admissionMu`; `active_tasks` and `stopping` are guarded by it.
#[derive(Default)]
struct Admission {
    mu: Mutex<AdmissionState>,
}

/// The fields Go guards with `admissionMu`.
#[derive(Default)]
struct AdmissionState {
    /// Go `activeTasks`.
    active_tasks: usize,
    /// Go `stopping`.
    stopping: bool,
}

impl Admission {
    /// Go `(*Handler).releaseAdmission`.
    fn release(&self) {
        self.mu.lock().unwrap().active_tasks -= 1;
    }
}

/// Go `Handler`: owns all background agent tasks and provides tool handlers.
pub struct Handler<S> {
    runner: Arc<dyn Runner<S>>,
    /// Go `wg sync.WaitGroup`: tracks every spawned task so [`Handler::stop_all`]
    /// can wait for clean teardown.
    tracker: TaskTracker,
    tasks: Mutex<HashMap<String, Arc<Task>>>,
    admission: Arc<Admission>,
}

impl<S: Clone + Send + Sync + 'static> Handler<S> {
    /// Go `NewHandler`.
    pub fn new(runner: Arc<dyn Runner<S>>) -> Self {
        Self {
            runner,
            tracker: TaskTracker::new(),
            tasks: Mutex::new(HashMap::new()),
            admission: Arc::new(Admission::default()),
        }
    }

    /// Go `newTaskID`.
    fn new_task_id() -> String {
        format!("agent_task_{}", uuid::Uuid::new_v4())
    }

    /// Go `runningTaskCount` (test-only: production reads status per task).
    #[cfg(test)]
    fn running_task_count(&self) -> usize {
        self.tasks
            .lock()
            .unwrap()
            .values()
            .filter(|t| t.load_status() == STATUS_RUNNING)
            .count()
    }

    /// Go `totalTaskCount`.
    fn total_task_count(&self) -> usize {
        self.tasks.lock().unwrap().len()
    }

    /// Go `pruneCompleted` (test-only: `handle_run` calls the `_locked`
    /// variant while already holding the admission lock).
    #[cfg(test)]
    fn prune_completed(&self) {
        let _admission = self.admission.mu.lock().unwrap();
        self.prune_completed_locked();
    }

    /// Go `pruneCompletedLocked`: deletes tasks whose `done` is closed.
    fn prune_completed_locked(&self) {
        let mut tasks = self.tasks.lock().unwrap();
        let to_delete: Vec<String> = tasks
            .iter()
            .filter(|(_, t)| t.done.is_cancelled())
            .map(|(id, _)| id.clone())
            .collect();
        for id in to_delete {
            tasks.remove(&id);
        }
    }

    /// Go `(*Handler).subAgentNames`: the session-aware resolver is preferred
    /// when the Runner implements it (the runtime does, so nested background
    /// dispatch validates against the pinned caller — #3886); the legacy
    /// shared current-agent method is the compatibility fallback for Runners
    /// that predate `SessionSubAgentResolver`.
    fn sub_agent_names(&self, sess: &S) -> Vec<String> {
        match self.runner.sub_agent_names(sess) {
            Some(names) => names,
            None => self.runner.current_agent_sub_agent_names(),
        }
    }

    /// Go `HandleRun`: starts a sub-agent task asynchronously and returns a
    /// task ID immediately.
    pub async fn handle_run(
        &self,
        ctx: &Context,
        sess: &S,
        tool_call: &ToolCall,
    ) -> Result<ToolCallResult> {
        let params: RunBackgroundAgentArgs =
            unmarshal_tool_arguments(tool_call, &run_background_agent_schema())
                .map_err(|e| Error::Other(anyhow::anyhow!("invalid arguments: {e}")))?;

        if params.agent.trim().is_empty() {
            return Ok(ToolCallResult::error("agent name must not be empty"));
        }
        if params.task.trim().is_empty() {
            return Ok(ToolCallResult::error("task must not be empty"));
        }

        let sub_agent_names = self.sub_agent_names(sess);
        if !sub_agent_names.contains(&params.agent) {
            if !sub_agent_names.is_empty() {
                return Ok(ToolCallResult::error(format!(
                    "agent {:?} is not in the sub-agents list. Available: {}",
                    params.agent,
                    sub_agent_names.join(", ")
                )));
            }
            return Ok(ToolCallResult::error(format!(
                "agent {:?} is not in the sub-agents list. This agent has no sub-agents configured.",
                params.agent
            )));
        }

        // Admission, insertion, and pruning are one transaction. StopAll uses
        // the same lock to prevent Wait racing a new spawned task.
        let mut admission = self.admission.mu.lock().unwrap();
        if admission.stopping {
            return Ok(ToolCallResult::error(
                "background agent handler is stopping",
            ));
        }
        if admission.active_tasks >= MAX_CONCURRENT_TASKS {
            return Ok(ToolCallResult::error(format!(
                "maximum concurrent background agent tasks ({MAX_CONCURRENT_TASKS}) reached; stop or wait for existing tasks to complete"
            )));
        }
        if self.total_task_count() >= MAX_TOTAL_TASKS {
            self.prune_completed_locked();
            if self.total_task_count() >= MAX_TOTAL_TASKS {
                return Ok(ToolCallResult::error(format!(
                    "maximum total background agent tasks ({MAX_TOTAL_TASKS}) reached; view and discard old tasks first"
                )));
            }
        }
        admission.active_tasks += 1;

        let task_id = Self::new_task_id();

        // Use WithoutCancel so the background task is not killed when the
        // parent message context is cancelled (e.g. the user sends a new
        // message in the TUI). The task can still be explicitly stopped via
        // handle_stop, which cancels the token.
        let task_ctx = ctx.without_cancel();

        let task = Arc::new(Task {
            id: task_id.clone(),
            agent_name: params.agent.clone(),
            cancel: task_ctx.cancel.clone(),
            done: CancellationToken::new(),
            start_time: tokio::time::Instant::now(),
            status: AtomicI32::new(STATUS_RUNNING),
            result: Mutex::new(String::new()),
            err_msg: Mutex::new(String::new()),
            output: Mutex::new(TaskOutput::default()),
        });
        self.tasks
            .lock()
            .unwrap()
            .insert(task_id.clone(), task.clone());

        // Go `h.wg.Go`: the OTel span setup (WithNewRoot + span link back to
        // the spawning trace + gen_ai attributes) is not ported.
        let runner = self.runner.clone();
        let admission = self.admission.clone();
        let worktree = params.worktree;
        let agent_name = params.agent.clone();
        let task_desc = params.task.clone();
        let expected_output = params.expected_output.clone();
        let parent_session = sess.clone();
        let task_for_worktree = task.clone();
        let task_for_content = task.clone();
        self.tracker.spawn(async move {
            tracing::debug!(task_id = %task.id, agent = %agent_name, "Starting background agent task");
            let result = runner
                .run_agent(
                    &task_ctx,
                    RunParams {
                        worktree,
                        on_worktree: Some(Box::new(move |wt: &Worktree| {
                            task_for_worktree.set_worktree(wt);
                        })),
                        agent_name,
                        task: task_desc,
                        expected_output,
                        parent_session,
                        on_content: Some(Box::new(move |content: &str| {
                            task_for_content.write_output(content);
                        })),
                    },
                )
                .await;

            if !result.err_msg.is_empty() {
                *task.err_msg.lock().unwrap() = result.err_msg.clone();
                if task.finish(STATUS_FAILED) {
                    tracing::debug!(
                        task_id = %task.id,
                        agent = %task.agent_name,
                        error = %result.err_msg,
                        "Background agent task failed"
                    );
                }
            } else if task_ctx.is_cancelled() && task.load_status() == STATUS_RUNNING {
                task.store_status(STATUS_STOPPED);
                tracing::debug!(task_id = %task.id, "Background agent task stopped");
            } else {
                // Write result before the CAS so readers who observe completed
                // always see the populated result field.
                *task.result.lock().unwrap() = result.result;
                if task.finish(STATUS_COMPLETED) {
                    tracing::debug!(
                        task_id = %task.id,
                        agent = %task.agent_name,
                        "Background agent task completed"
                    );
                }
            }

            // Go's defers run LIFO: cancel(), releaseAdmission(), close(done).
            task_ctx.cancel.cancel();
            admission.release();
            task.done.cancel();
        });

        Ok(ToolCallResult::success(format!(
            "Background agent task started with ID: {task_id}\nAgent: {}\nTask: {}",
            params.agent, params.task
        )))
    }

    /// Go `HasActiveTasks`: includes admitted tasks that have not started or
    /// finished draining.
    pub fn has_active_tasks(&self) -> bool {
        self.admission.mu.lock().unwrap().active_tasks != 0
    }

    /// Go `releaseAdmission` (test-only: the spawn cleanup calls
    /// `Admission::release` directly).
    #[cfg(test)]
    fn release_admission(&self) {
        self.admission.release();
    }

    /// Test-only: mirrors Go's `h.wg.Wait()` without marking the handler as
    /// stopping. `TaskTracker::wait` only resolves once the tracker is closed,
    /// so we close, drain, and reopen.
    #[cfg(test)]
    async fn wait_tasks(&self) {
        self.tracker.close();
        self.tracker.wait().await;
        self.tracker.reopen();
    }

    /// Go `HandleList`: lists all background agent tasks.
    pub async fn handle_list(
        &self,
        _ctx: &Context,
        _tool_call: &ToolCall,
    ) -> Result<ToolCallResult> {
        let mut out = String::from("Background Agent Tasks:\n\n");

        let mut count = 0;
        for t in self.tasks.lock().unwrap().values() {
            count += 1;
            let elapsed = rounded_seconds(t.start_time.elapsed());
            out.push_str(&format!("ID: {}\n", t.id));
            out.push_str(&format!("  Agent:   {}\n", t.agent_name));
            out.push_str(&format!(
                "  Status:  {}\n",
                status_to_string(t.load_status())
            ));
            out.push_str(&format!("  Runtime: {elapsed}\n"));
            out.push_str(&t.worktree_summary());
            out.push('\n');
        }

        if count == 0 {
            out.push_str("No background agent tasks found.\n");
        }

        Ok(ToolCallResult::success(out))
    }

    /// Go `HandleView`: returns the output and status of a specific
    /// background agent task.
    pub async fn handle_view(
        &self,
        _ctx: &Context,
        tool_call: &ToolCall,
    ) -> Result<ToolCallResult> {
        let params: ViewBackgroundAgentArgs =
            unmarshal_tool_arguments(tool_call, &view_background_agent_schema())
                .map_err(|e| Error::Other(anyhow::anyhow!("invalid arguments: {e}")))?;

        let task = self.tasks.lock().unwrap().get(&params.task_id).cloned();
        let Some(task) = task else {
            return Ok(ToolCallResult::error(format!(
                "task not found: {}",
                params.task_id
            )));
        };

        let status = task.load_status();
        let elapsed = task.start_time.elapsed();

        Ok(ToolCallResult::success(task.format_view(status, elapsed)))
    }

    /// Go `HandleStop`: cancels a running background agent task.
    pub async fn handle_stop(
        &self,
        _ctx: &Context,
        tool_call: &ToolCall,
    ) -> Result<ToolCallResult> {
        let params: StopBackgroundAgentArgs =
            unmarshal_tool_arguments(tool_call, &stop_background_agent_schema())
                .map_err(|e| Error::Other(anyhow::anyhow!("invalid arguments: {e}")))?;

        let task = self.tasks.lock().unwrap().get(&params.task_id).cloned();
        let Some(task) = task else {
            return Ok(ToolCallResult::error(format!(
                "task not found: {}",
                params.task_id
            )));
        };

        if !task.finish(STATUS_STOPPED) {
            return Ok(ToolCallResult::error(format!(
                "task {} is not running (status: {})",
                params.task_id,
                status_to_string(task.load_status())
            )));
        }

        task.cancel.cancel();

        Ok(ToolCallResult::success(format!(
            "Background agent task {} stopped.",
            params.task_id
        )))
    }

    /// Go `StopAll`: cancels all running tasks and waits for their tasks to
    /// exit. Called during runtime shutdown to ensure clean teardown.
    pub async fn stop_all(&self) {
        let mut cancels: Vec<CancellationToken> = Vec::new();
        {
            let mut admission = self.admission.mu.lock().unwrap();
            admission.stopping = true;
            let tasks = self.tasks.lock().unwrap();
            for t in tasks.values() {
                if t.finish(STATUS_STOPPED) {
                    cancels.push(t.cancel.clone());
                }
            }
        }

        for cancel in cancels {
            cancel.cancel();
        }
        self.tracker.close();
        self.tracker.wait().await;
    }

    /// Go `HandleWait` (wait.go): joins a fixed set of tasks without
    /// cancelling their execution.
    pub async fn handle_wait(&self, ctx: &Context, tool_call: &ToolCall) -> Result<ToolCallResult> {
        let params: WaitBackgroundAgentsArgs =
            unmarshal_tool_arguments(tool_call, &wait_background_agents_schema())
                .map_err(|e| Error::Other(anyhow::anyhow!("invalid arguments: {e}")))?;
        if params.task_ids.is_empty() || params.task_ids.len() > MAX_TOTAL_TASKS {
            return Ok(ToolCallResult::error(format!(
                "task_ids must contain 1 to {MAX_TOTAL_TASKS} distinct task IDs"
            )));
        }
        if params.timeout < 0 || params.timeout > MAX_WAIT_TIMEOUT {
            return Ok(ToolCallResult::error(format!(
                "timeout must be between 0 and {MAX_WAIT_TIMEOUT} seconds"
            )));
        }
        let mut seen = HashSet::with_capacity(params.task_ids.len());
        for id in &params.task_ids {
            if id.trim().is_empty() {
                return Ok(ToolCallResult::error("task IDs must not be empty"));
            }
            if !seen.insert(id.clone()) {
                return Ok(ToolCallResult::error(format!("duplicate task ID: {id}")));
            }
        }

        // Retain references so pruning cannot lose a task while the join is
        // waiting.
        let tasks: Vec<Option<Arc<Task>>> = {
            let tasks = self.tasks.lock().unwrap();
            params
                .task_ids
                .iter()
                .map(|id| tasks.get(id).cloned())
                .collect()
        };

        let timeout = if params.timeout == 0 {
            DEFAULT_WAIT_TIMEOUT
        } else {
            params.timeout
        };
        // One timer for the whole group (Go `time.NewTimer`): the timeout is
        // shared, not per task.
        let deadline = tokio::time::sleep(Duration::from_secs(timeout.max(0) as u64));
        tokio::pin!(deadline);

        let mut result = WaitResult {
            all_done: true,
            tasks: Vec::with_capacity(tasks.len()),
            ..Default::default()
        };
        'wait: for t in &tasks {
            let Some(t) = t else { continue };
            // Prefer an already-finished task even if the wait budget has
            // expired.
            if t.done.is_cancelled() {
                continue;
            }
            tokio::select! {
                _ = t.done.cancelled() => {}
                _ = &mut deadline => {
                    result.timed_out = true;
                    break 'wait;
                }
                _ = ctx.cancelled() => {
                    // Go: "Wait cancelled: " + ctx.Err(); the Rust context has
                    // no deadline error to distinguish.
                    result.error = "Wait cancelled: context canceled".to_string();
                    break 'wait;
                }
            }
        }

        let mut is_error = !result.error.is_empty();
        for (i, t) in tasks.iter().enumerate() {
            let entry = match t {
                Some(t) => t.wait_result(),
                None => WaitTaskResult {
                    task_id: params.task_ids[i].clone(),
                    status: "not_found".to_string(),
                    error: "Task not found; it may have been pruned.".to_string(),
                    ..Default::default()
                },
            };
            if t.is_none() {
                is_error = true;
            }
            result.all_done = result.all_done && entry.done;
            result.tasks.push(entry);
        }
        let mut out = result_json(&result);
        out.is_error = is_error;
        Ok(out)
    }
}

/// Go `New`: returns a lightweight ToolSet for registering background agent
/// tool definitions and instructions. It does not require a Runner and is
/// suitable for use in the teamloader registry.
pub struct AgentToolSet;

impl AgentToolSet {
    /// Go `New`.
    pub fn new() -> Arc<Self> {
        Arc::new(Self)
    }

    /// Go `CreateToolSet` (used by the tools registry).
    pub fn create() -> Result<Arc<Self>> {
        Ok(Self::new())
    }
}

impl Default for AgentToolSet {
    fn default() -> Self {
        Self
    }
}

#[async_trait]
impl CoreToolSet for AgentToolSet {
    async fn tools(&self, _ctx: &Context) -> Result<Vec<Tool>> {
        Ok(background_agent_tools())
    }

    fn provide(
        self: Arc<Self>,
        cap: std::any::TypeId,
    ) -> Option<Box<dyn std::any::Any + Send + Sync>> {
        crate::provide_caps!(self, cap, dyn Instructable, Self)
    }
}

impl Instructable for AgentToolSet {
    /// Go `(*ToolSet).Instructions`.
    fn instructions(&self) -> String {
        r#"# Background Agent Tasks

Use background agent tasks to dispatch work to sub-agents concurrently.

- **run_background_agent**: Start a command and return its task ID. Native sub-agents inherit the current session's safety policy and permissions; calls requiring confirmation are denied because background tasks are non-interactive. External harnesses enforce their own permission model.
- **list_background_agents**: Show all tasks with status and runtime
- **view_background_agent**: Get output and status of a task by task_id
- **stop_background_agent**: Terminate a task by task_id
- **wait_background_agents**: Join specified tasks and collect their results. Prefer this over polling; a timeout leaves the tasks running.

**Worktree isolation**: Use worktree: true for concurrent coding tasks in a git repository or an existing git worktree. Each task gets a separate checkout and branch from the caller's current HEAD; uncommitted changes are not copied. Relative paths resolve inside the new checkout. For isolated tasks, describe files relative to the repository rather than passing paths into the original checkout. Have each agent commit its changes (respecting the project's signing policy), then wait for all tasks, inspect the reported branches, and merge them one at a time in the parent checkout. Resolve conflicts and run tests at the top level. No automatic commit or merge is performed. Worktrees are retained even on failure or cancellation; remove them only after integrating or deliberately discarding their work. This is checkout isolation, not a security sandbox. Dispatch all background worktree tasks from the top-level orchestrator; nested background dispatch is not supported inside isolated tasks. External harness agents do not currently support this option.

**Notes**: Output capped at 10MB per task. All tasks auto-terminate when the agent stops."#
            .to_string()
    }
}

/// Go `backgroundAgentTools`: the five definitions, in Go's order (run, list,
/// view, wait, stop). The tools carry runtime-handler names; the runtime
/// owns the handlers (Go `Handler.RegisterHandlers`).
fn background_agent_tools() -> Vec<Tool> {
    vec![
        Tool {
            name: TOOL_NAME_RUN_BACKGROUND_AGENT.to_owned(),
            runtime_handler: TOOL_NAME_RUN_BACKGROUND_AGENT.to_owned(),
            category: "transfer".to_owned(),
            description: r#"Start a sub-agent task in the background and return immediately with a task ID.
Use this to dispatch work to multiple sub-agents concurrently. Native sub-agents inherit the current
session's safety policy and permissions; calls requiring confirmation are denied because background
tasks are non-interactive. External harnesses enforce their own permission model. Check progress with
view_background_agent, or join tasks and collect results with wait_background_agents instead of polling.
Set worktree to true to isolate coding changes on a separate git branch and checkout. The caller must
inspect and merge committed changes explicitly; worktrees are retained. External harnesses are not supported."#.to_owned(),
            parameters: run_background_agent_schema(),
            annotations: ToolAnnotations {
                title: "Run Background Agent".to_owned(),
                ..Default::default()
            },
            ..Default::default()
        },
        Tool {
            name: TOOL_NAME_LIST_BACKGROUND_AGENTS.to_owned(),
            runtime_handler: TOOL_NAME_LIST_BACKGROUND_AGENTS.to_owned(),
            category: "transfer".to_owned(),
            description: "List all background agent tasks with their status and runtime.".to_owned(),
            // Go leaves Parameters nil for this tool.
            parameters: serde_json::Value::Null,
            annotations: ToolAnnotations {
                title: "List Background Agents".to_owned(),
                read_only_hint: Some(true),
                ..Default::default()
            },
            ..Default::default()
        },
        Tool {
            name: TOOL_NAME_VIEW_BACKGROUND_AGENT.to_owned(),
            runtime_handler: TOOL_NAME_VIEW_BACKGROUND_AGENT.to_owned(),
            category: "transfer".to_owned(),
            description: "View the output and status of a specific background agent task by task ID. Returns live buffered output if still running, or the final result if complete.".to_owned(),
            parameters: view_background_agent_schema(),
            annotations: ToolAnnotations {
                title: "View Background Agent".to_owned(),
                read_only_hint: Some(true),
                ..Default::default()
            },
            ..Default::default()
        },
        Tool {
            name: TOOL_NAME_WAIT_BACKGROUND_AGENTS.to_owned(),
            runtime_handler: TOOL_NAME_WAIT_BACKGROUND_AGENTS.to_owned(),
            category: "transfer".to_owned(),
            description: "Wait for all specified background agent tasks to finish and return their statuses and bounded outputs in task_ids order. Use this to join concurrent tasks instead of polling. Failed or stopped tasks do not end the wait early. Already-finished tasks return immediately. The timeout is shared by the whole group; timeout or cancellation of the wait does not stop the tasks. Check all_done before continuing dependent work; use view_background_agent for truncated output.".to_owned(),
            parameters: wait_background_agents_schema(),
            annotations: ToolAnnotations {
                title: "Wait for Background Agents".to_owned(),
                read_only_hint: Some(true),
                ..Default::default()
            },
            ..Default::default()
        },
        Tool {
            name: TOOL_NAME_STOP_BACKGROUND_AGENT.to_owned(),
            runtime_handler: TOOL_NAME_STOP_BACKGROUND_AGENT.to_owned(),
            category: "transfer".to_owned(),
            description: "Stop a running background agent task by task ID.".to_owned(),
            parameters: stop_background_agent_schema(),
            annotations: ToolAnnotations {
                title: "Stop Background Agent".to_owned(),
                ..Default::default()
            },
            ..Default::default()
        },
    ]
}

#[cfg(test)]
#[path = "agent_tests.rs"]
mod agent_tests;
#[cfg(test)]
#[path = "wait_tests.rs"]
mod wait_tests;
