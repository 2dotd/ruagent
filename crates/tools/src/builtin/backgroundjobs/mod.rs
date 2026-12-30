//! Port of `pkg/tools/builtin/backgroundjobs` (`backgroundjobs.go`,
//! `context.go`). Tool-name constants are frozen API.
//!
//! Deviations from Go:
//! - process-group termination shells out to `kill`/`taskkill` instead of
//!   syscalls (like the shell tool port); on Windows the job object of
//!   `internal/processgroup` is closed first, as Go `Terminate` does
//! - the job keeps a shared runtime handle ([`ToolRuntime::shared`]) for the
//!   recall sent after the handler returned: a borrowed `&dyn ToolRuntime`
//!   cannot outlive the call the way Go's `tools.Runtime` interface value does
//! - job output is rendered lossily (invalid UTF-8 becomes U+FFFD)
//! - an empty `env` inherits the host environment (Go inherits only for a
//!   nil slice; an empty one gives the child no environment at all)
//! - a cancelled wait always reports `context canceled`: the Rust context
//!   has no deadline error to tell apart from cancellation

pub mod types;

use std::collections::HashMap;
use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicI32, AtomicI64, Ordering};
use std::sync::{Arc, Mutex, RwLock, Weak};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use async_trait::async_trait;
use ruagent_config::latest;
use ruagent_core::context::Context;
use ruagent_core::tools::{
    Capability, Tool, ToolAnnotations, ToolCallResult, ToolHandler, ToolRuntime,
    ToolSet as CoreToolSet,
};
use ruagent_core::{Error, Result};
use serde_json::{json, Value};
use tokio::io::AsyncReadExt;
use tokio_util::sync::CancellationToken;

use crate::builtin::internal::processgroup;
use crate::capabilities::{Instructable, Startable};
use crate::handler::{new_handler, new_runtime_handler};
use crate::support::shellpath::detect_shell;

pub use types::{
    job_id_schema, run_background_job_recall_schema, run_background_job_schema,
    wait_background_job_schema, RunBackgroundJobArgs, RunBackgroundJobParams,
    RunBackgroundJobRecallArgs, StopBackgroundJobArgs, ViewBackgroundJobArgs,
    WaitBackgroundJobArgs,
};

/// Go `ToolNameRunBackgroundJob`.
pub const TOOL_NAME_RUN_BACKGROUND_JOB: &str = "run_background_job";
/// Go `ToolNameListBackgroundJobs`.
pub const TOOL_NAME_LIST_BACKGROUND_JOBS: &str = "list_background_jobs";
/// Go `ToolNameViewBackgroundJob`.
pub const TOOL_NAME_VIEW_BACKGROUND_JOB: &str = "view_background_job";
/// Go `ToolNameStopBackgroundJob`.
pub const TOOL_NAME_STOP_BACKGROUND_JOB: &str = "stop_background_job";
/// Go `ToolNameWaitBackgroundJob`.
pub const TOOL_NAME_WAIT_BACKGROUND_JOB: &str = "wait_background_job";

const TOOL_CATEGORY: &str = "background_jobs";
/// Go `maxBackgroundJobOutputBytes`.
pub const MAX_BACKGROUND_JOB_OUTPUT_BYTES: usize = 10 * 1024 * 1024;
/// Go `waitDelayAfterJobExit`: pipes held open by a backgrounded grandchild
/// (`sleep 30 &`) are closed this long after the direct child exited.
const WAIT_DELAY_AFTER_JOB_EXIT: Duration = Duration::from_secs(1);
const GRACEFUL_STOP_TIMEOUT: Duration = Duration::from_millis(500);
const FORCED_STOP_TIMEOUT: Duration = Duration::from_secs(2);
const DEFAULT_WAIT_TIMEOUT: Duration = Duration::from_secs(60);
const TRUNCATION_NOTICE: &str = "\n\n[Output truncated at 10MB limit]";

const STATUS_RUNNING: i32 = 0;
const STATUS_COMPLETED: i32 = 1;
const STATUS_STOPPED: i32 = 2;
const STATUS_FAILED: i32 = 3;

/// Go `noBackgroundJobsKey` context value.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct NoBackgroundJobs;

/// Go `WithoutBackgroundJobs`: prevents job launches in hosts that stop
/// their toolsets after each call.
pub fn without_background_jobs(ctx: &Context) -> Context {
    ctx.with_value(NoBackgroundJobs)
}

/// Go `backgroundJob`, with `outputMu` guarding the output buffer and exit code.
pub(crate) struct BackgroundJob {
    id: String,
    cmd: String,
    pid: Option<u32>,
    state: RwLock<JobState>,
    start_time: Instant,
    status: AtomicI32,
    exit_signalled: CancellationToken,
    stop_requested: AtomicBool,
    stop_mu: tokio::sync::Mutex<()>,
    /// Go `processGroup`.
    group: processgroup::Group,
    /// Go `rt`: the runtime recalled when the job finishes (recall jobs only).
    rt: Option<Arc<dyn ToolRuntime>>,
}

#[derive(Default)]
struct JobState {
    output: Vec<u8>,
    exit_code: i32,
}

impl BackgroundJob {
    fn new(id: String, cmd: String, pid: Option<u32>, rt: Option<Arc<dyn ToolRuntime>>) -> Self {
        Self {
            id,
            cmd,
            pid,
            state: RwLock::new(JobState::default()),
            start_time: Instant::now(),
            status: AtomicI32::new(STATUS_RUNNING),
            exit_signalled: CancellationToken::new(),
            stop_requested: AtomicBool::new(false),
            stop_mu: tokio::sync::Mutex::new(()),
            // A unit struct only off Windows.
            #[allow(clippy::default_constructed_unit_structs)]
            group: processgroup::Group::default(),
            rt,
        }
    }

    fn with_group(mut self, group: processgroup::Group) -> Self {
        self.group = group;
        self
    }

    /// Go `limitedWriter.Write`: keeps at most [`MAX_BACKGROUND_JOB_OUTPUT_BYTES`].
    fn append_output(&self, chunk: &[u8]) {
        let mut state = self.state.write().unwrap();
        let remaining = MAX_BACKGROUND_JOB_OUTPUT_BYTES.saturating_sub(state.output.len());
        let to_write = chunk.len().min(remaining);
        state.output.extend_from_slice(&chunk[..to_write]);
    }

    fn output(&self) -> String {
        String::from_utf8_lossy(&self.state.read().unwrap().output).into_owned()
    }
}

/// Go `filepath.Clean`: lexical only, so a relative path stays relative.
fn lexical_clean(p: &Path) -> PathBuf {
    use std::path::Component;
    let mut out = PathBuf::new();
    for component in p.components() {
        match component {
            Component::CurDir => {}
            Component::ParentDir => {
                // `..` above a root is dropped, above nothing it is kept.
                if !out.pop() && !out.has_root() {
                    out.push("..");
                }
            }
            c => out.push(c),
        }
    }
    if out.as_os_str().is_empty() {
        PathBuf::from(".")
    } else {
        out
    }
}

/// Go `statusToString`.
pub(crate) fn status_to_string(status: i32) -> &'static str {
    match status {
        STATUS_RUNNING => "running",
        STATUS_COMPLETED => "completed",
        STATUS_STOPPED => "stopped",
        STATUS_FAILED => "failed",
        _ => "unknown",
    }
}

/// Go `time.Duration.String` for a duration rounded to whole seconds.
fn rounded_seconds(d: Duration) -> String {
    let secs = (d.as_millis() + 500) / 1000;
    match (secs / 3600, (secs % 3600) / 60, secs % 60) {
        (0, 0, s) => format!("{s}s"),
        (0, m, s) => format!("{m}m{s}s"),
        (h, m, s) => format!("{h}h{m}m{s}s"),
    }
}

fn output_truncated(len: usize) -> bool {
    len >= MAX_BACKGROUND_JOB_OUTPUT_BYTES
}

/// Go `renderBackgroundJob`.
fn render_background_job(job: &BackgroundJob) -> String {
    // Status and exit code are read under one lock hold, like Go's `outputMu`.
    let state = job.state.read().unwrap();
    let status = job.status.load(Ordering::SeqCst);
    let output = String::from_utf8_lossy(&state.output).into_owned();
    let (output_len, exit_code) = (state.output.len(), state.exit_code);
    drop(state);

    let mut result = String::new();
    let _ = writeln!(result, "Job ID: {}", job.id);
    let _ = writeln!(result, "Command: {}", job.cmd);
    let _ = writeln!(result, "Status: {}", status_to_string(status));
    let _ = writeln!(
        result,
        "Runtime: {}",
        rounded_seconds(job.start_time.elapsed())
    );
    if status == STATUS_COMPLETED || status == STATUS_FAILED {
        let _ = writeln!(result, "Exit Code: {exit_code}");
    }
    result.push_str("\n--- Output ---\n");
    if output.is_empty() {
        result.push_str("<no output>\n");
    } else {
        result.push_str(&output);
        if output_truncated(output_len) {
            result.push_str(TRUNCATION_NOTICE);
        }
    }
    result
}

/// Go `formatBackgroundJobRecall`: the recall text, bounded by the
/// `limit_large_tool_results` backstop so a huge log cannot flood the agent.
pub(crate) fn format_background_job_recall(
    job: &BackgroundJob,
    status: i32,
    exit_code: i32,
    output: &str,
) -> String {
    let mut result = String::new();
    let _ = writeln!(
        result,
        "Background job {} finished with status {} (exit code {}).",
        job.id,
        status_to_string(status),
        exit_code
    );
    let _ = writeln!(result, "Command: {}\n", job.cmd);
    result.push_str("--- Output ---\n");
    if output.is_empty() {
        result.push_str("<no output>\n");
    } else {
        result.push_str(output);
        if output_truncated(output.len()) {
            result.push_str(TRUNCATION_NOTICE);
        }
    }
    ruagent_hooks::builtins::bound_tool_result(
        TOOL_CATEGORY,
        TOOL_NAME_VIEW_BACKGROUND_JOB,
        &result,
        "The retained output is available through view_background_job while this job exists.",
    )
}

/// Best-effort `kill` of the job's whole process group (Go `processgroup.Terminate`).
#[cfg(unix)]
async fn terminate_group(pid: Option<u32>, force: bool) -> std::io::Result<()> {
    let Some(pid) = pid else {
        return Err(std::io::Error::other("job process is gone"));
    };
    let signal = if force { "-KILL" } else { "-TERM" };
    let status = tokio::process::Command::new("kill")
        .args([signal, &format!("-{pid}")])
        .status()
        .await?;
    if status.success() {
        Ok(())
    } else {
        Err(std::io::Error::other(format!(
            "kill {signal} -{pid}: {status}"
        )))
    }
}

/// Go terminates the whole Windows job object; `taskkill /T /F` ends the tree.
#[cfg(windows)]
async fn terminate_group(pid: Option<u32>, _force: bool) -> std::io::Result<()> {
    let Some(pid) = pid else {
        return Err(std::io::Error::other("job process is gone"));
    };
    tokio::process::Command::new("taskkill")
        .args(["/T", "/F", "/PID", &pid.to_string()])
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status()
        .await
        .map(|_| ())
}

/// Go `waitForJob`.
async fn wait_for_job(job: &BackgroundJob, timeout: Duration) -> bool {
    tokio::time::timeout(timeout, job.exit_signalled.cancelled())
        .await
        .is_ok()
}

/// Go `stopBackgroundJob`.
async fn stop_background_job(
    job: &BackgroundJob,
    shutdown: bool,
) -> std::result::Result<(), String> {
    let _serial = job.stop_mu.lock().await;
    let status = job.status.load(Ordering::SeqCst);
    if status != STATUS_RUNNING {
        // A finished shell can still have live descendants in its Windows job.
        if job.group.close() || shutdown {
            return Ok(());
        }
        return Err(format!(
            "job {} is not running (current status: {})",
            job.id,
            status_to_string(status)
        ));
    }

    // Go stores stopRequested after the SIGTERM; a fast-exiting process can
    // then be reaped first and reported as failed. Set it before signalling.
    job.stop_requested.store(true, Ordering::SeqCst);
    job.group.close();
    if let Err(e) = terminate_group(job.pid, false).await {
        if job.status.load(Ordering::SeqCst) == STATUS_RUNNING {
            job.stop_requested.store(false, Ordering::SeqCst);
            return Err(format!("error stopping job {}: {e}", job.id));
        }
        return Ok(());
    }
    if !wait_for_job(job, GRACEFUL_STOP_TIMEOUT).await {
        if let Err(e) = terminate_group(job.pid, true).await {
            if job.status.load(Ordering::SeqCst) == STATUS_RUNNING {
                return Err(format!("error force-stopping job {}: {e}", job.id));
            }
        }
        if !wait_for_job(job, FORCED_STOP_TIMEOUT).await {
            return Err(format!("timed out waiting for job {} to stop", job.id));
        }
    }
    Ok(())
}

enum Pipe {
    Out(tokio::process::ChildStdout),
    Err(tokio::process::ChildStderr),
}

/// Go `monitorJob`: reaps the job, then publishes its final status. The task
/// is detached; it keeps the pipes, so the job outlives the handler call.
async fn monitor_job(job: Arc<BackgroundJob>, mut child: tokio::process::Child, ctx: Context) {
    let mut readers = Vec::new();
    for pipe in [
        child.stdout.take().map(Pipe::Out),
        child.stderr.take().map(Pipe::Err),
    ]
    .into_iter()
    .flatten()
    {
        let job = job.clone();
        readers.push(tokio::spawn(async move {
            let mut reader: Box<dyn tokio::io::AsyncRead + Unpin + Send> = match pipe {
                Pipe::Out(out) => Box::new(out),
                Pipe::Err(err) => Box::new(err),
            };
            let mut buf = [0u8; 8192];
            loop {
                match reader.read(&mut buf).await {
                    Ok(0) | Err(_) => break,
                    Ok(n) => job.append_output(&buf[..n]),
                }
            }
        }));
    }

    let exit = child.wait().await;
    // Go `WaitDelay`: a grandchild inheriting the pipes must not hold the
    // job open. Closing them truncates its output and typically ends it.
    let joined = async {
        for reader in readers.drain(..) {
            let _ = reader.await;
        }
    };
    if tokio::time::timeout(WAIT_DELAY_AFTER_JOB_EXIT, joined)
        .await
        .is_err()
    {
        for reader in readers.iter() {
            reader.abort();
        }
    }

    let (mut new_status, exit_code) = match exit {
        // A signalled process has no exit code in Go either (`ExitCode() == -1`).
        Ok(status) => {
            let code = status.code().unwrap_or(-1);
            (
                if code == 0 {
                    STATUS_COMPLETED
                } else {
                    STATUS_FAILED
                },
                code,
            )
        }
        Err(_) => (STATUS_FAILED, -1),
    };
    if job.stop_requested.load(Ordering::SeqCst) {
        new_status = STATUS_STOPPED;
    }
    {
        // Go stores both under `outputMu`, so a reader never pairs the new
        // status with the old exit code.
        let mut state = job.state.write().unwrap();
        state.exit_code = exit_code;
        job.status.store(new_status, Ordering::SeqCst);
    }

    let output = job.output();
    if let Some(rt) = job.rt.clone() {
        let message = format_background_job_recall(&job, new_status, exit_code, &output);
        if let Err(e) = rt.recall(&ctx, &message).await {
            tracing::warn!(job_id = %job.id, error = %e, "Failed to enqueue background job recall");
        }
    }
    job.exit_signalled.cancel();
}

/// Go `backgroundJobsHandler` + `ToolSet`: manages long-running shell commands.
pub struct BackgroundJobsToolSet {
    shell: String,
    shell_args_prefix: Vec<String>,
    /// `KEY=VALUE`; empty inherits the host env.
    env: Vec<String>,
    working_dir: PathBuf,
    /// Insertion order; Go's `jobs` map has no ordering either.
    jobs: Mutex<Vec<Arc<BackgroundJob>>>,
    job_counter: AtomicI64,
    recall: AtomicBool,
    me: Weak<Self>,
}

/// Go name (`backgroundjobs.ToolSet`).
pub type ToolSet = BackgroundJobsToolSet;

impl BackgroundJobsToolSet {
    /// Go `New`: a toolset with the supplied environment (recall off).
    pub fn new(env: Vec<String>, working_dir: impl Into<PathBuf>) -> Arc<Self> {
        Self::with_recall(env, working_dir, false)
    }

    pub fn with_recall(
        env: Vec<String>,
        working_dir: impl Into<PathBuf>,
        recall: bool,
    ) -> Arc<Self> {
        let (shell, shell_args_prefix) = detect_shell();
        Arc::new_cyclic(|me| Self {
            shell,
            shell_args_prefix,
            env,
            working_dir: working_dir.into(),
            jobs: Mutex::new(Vec::new()),
            job_counter: AtomicI64::new(0),
            recall: AtomicBool::new(recall),
            me: me.clone(),
        })
    }

    /// Go `CreateToolSet`: host env first, expanded toolset env last (wins).
    pub async fn create(
        ctx: &Context,
        toolset: &latest::Toolset,
        working_dir: &str,
        env: &dyn ruagent_platform::environment::Provider,
    ) -> std::result::Result<Arc<Self>, String> {
        let values = ruagent_platform::environment::to_values(&toolset.env);
        let expanded = ruagent_platform::environment::expand_all(ctx, &values, env)
            .await
            .map_err(|e| format!("failed to expand the toolset's environment variables: {e}"))?;
        let mut all: Vec<String> = std::env::vars().map(|(k, v)| format!("{k}={v}")).collect();
        all.extend(expanded);
        Ok(Self::with_recall(
            all,
            working_dir,
            toolset.recall == Some(true),
        ))
    }

    pub fn shell(&self) -> &str {
        &self.shell
    }

    pub fn recall(&self) -> bool {
        self.recall.load(Ordering::SeqCst)
    }

    /// Go `CreateToolSet` flipping `handler.recall` after `New`.
    #[cfg(test)]
    pub(crate) fn set_recall(&self, recall: bool) {
        self.recall.store(recall, Ordering::SeqCst);
    }

    fn job(&self, job_id: &str) -> Option<Arc<BackgroundJob>> {
        self.jobs
            .lock()
            .unwrap()
            .iter()
            .find(|job| job.id == job_id)
            .cloned()
    }

    /// Go `resolveWorkDir`.
    pub fn resolve_work_dir(&self, cwd: &str) -> PathBuf {
        if cwd.is_empty() || cwd == "." {
            return self.working_dir.clone();
        }
        let p = PathBuf::from(cwd);
        if p.is_absolute() {
            p
        } else {
            lexical_clean(&self.working_dir.join(p))
        }
    }

    /// Go `runBackgroundJob` (both the plain and the recall entry point).
    pub async fn run_background_job(
        &self,
        ctx: &Context,
        params: RunBackgroundJobParams,
        rt: &dyn ToolRuntime,
    ) -> Result<ToolCallResult> {
        if ctx.value::<NoBackgroundJobs>().is_some() {
            return Err(Error::Other(anyhow::anyhow!(
                "background jobs are not supported by this host; use the shell tool for synchronous commands"
            )));
        }
        if params.cmd.trim().is_empty() {
            return Ok(ToolCallResult::error(
                r#"Error: missing or empty "cmd" parameter. Pass the shell command as {"cmd": "..."}."#,
            ));
        }

        let recall_rt = if params.recall {
            if !self.recall() {
                return Ok(ToolCallResult::error(
                    r#"Error: "recall" is not enabled for this background_jobs toolset. Set recall: true on the background_jobs toolset before requesting recall."#,
                ));
            }
            if !rt.supports(Capability::Recall) {
                return Ok(ToolCallResult::error(
                    "Error: recall requested but the host does not support recall.",
                ));
            }
            let Some(shared) = rt.shared() else {
                return Ok(ToolCallResult::error(
                    "Error: recall requested but the host does not support recall.",
                ));
            };
            Some(shared)
        } else {
            None
        };

        let counter = self.job_counter.fetch_add(1, Ordering::SeqCst) + 1;
        let job_id = format!(
            "job_{}_{}",
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map(|since| since.as_secs())
                .unwrap_or_default(),
            counter
        );

        let cwd = self.resolve_work_dir(&params.cwd);
        let mut cmd = tokio::process::Command::new(&self.shell);
        cmd.args(&self.shell_args_prefix).arg(&params.cmd);
        if !self.env.is_empty() {
            cmd.env_clear();
            for kv in &self.env {
                if let Some((k, v)) = kv.split_once('=') {
                    cmd.env(k, v);
                }
            }
        }
        cmd.current_dir(&cwd)
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped());
        processgroup::configure(&mut cmd);
        let mut child = match cmd.spawn() {
            Ok(child) => child,
            Err(e) => {
                return Ok(ToolCallResult::error(format!(
                    "Error starting background command: {e}"
                )))
            }
        };
        let group = match processgroup::attach(&mut child).await {
            Ok(group) => group,
            Err(e) => {
                return Ok(ToolCallResult::error(format!(
                    "Error creating process group: {e}"
                )))
            }
        };

        let job = Arc::new(
            BackgroundJob::new(job_id.clone(), params.cmd.clone(), child.id(), recall_rt)
                .with_group(group),
        );
        self.jobs.lock().unwrap().push(job.clone());
        // Background jobs intentionally outlive the request context.
        tokio::spawn(monitor_job(job, child, ctx.without_cancel()));

        let recall_status = if params.recall {
            "\nRecall: requested; a steering message will be sent when the job finishes."
        } else {
            ""
        };
        Ok(ToolCallResult::success(format!(
            "Background job started with ID: {job_id}\nCommand: {}\nWorking directory: {}{}",
            params.cmd, params.cwd, recall_status
        )))
    }

    /// Go `ListBackgroundJobs`.
    pub fn list_background_jobs(&self) -> ToolCallResult {
        let mut output = String::from("Background Jobs:\n\n");
        let jobs = self.jobs.lock().unwrap().clone();
        for job in &jobs {
            let state = job.state.read().unwrap();
            let status = job.status.load(Ordering::SeqCst);
            let _ = writeln!(output, "ID: {}", job.id);
            let _ = writeln!(output, "  Command: {}", job.cmd);
            let _ = writeln!(output, "  Status: {}", status_to_string(status));
            let _ = writeln!(
                output,
                "  Runtime: {}",
                rounded_seconds(job.start_time.elapsed())
            );
            if status != STATUS_RUNNING {
                let _ = writeln!(output, "  Exit Code: {}", state.exit_code);
            }
            output.push('\n');
        }
        if jobs.is_empty() {
            output.push_str("No background jobs found.\n");
        }
        ToolCallResult::success(output)
    }

    /// Go `ViewBackgroundJob`.
    pub fn view_background_job(&self, params: &ViewBackgroundJobArgs) -> ToolCallResult {
        match self.job(&params.job_id) {
            Some(job) => ToolCallResult::success(render_background_job(&job)),
            None => ToolCallResult::error(format!("Job not found: {}", params.job_id)),
        }
    }

    /// Go `WaitBackgroundJob`.
    pub async fn wait_background_job(
        &self,
        ctx: &Context,
        params: &WaitBackgroundJobArgs,
    ) -> ToolCallResult {
        let Some(job) = self.job(&params.job_id) else {
            return ToolCallResult::error(format!("Job not found: {}", params.job_id));
        };

        let timeout = if params.timeout > 0 {
            Duration::from_secs(params.timeout as u64)
        } else {
            DEFAULT_WAIT_TIMEOUT
        };

        tokio::select! {
            _ = job.exit_signalled.cancelled() => {
                let status = status_to_string(job.status.load(Ordering::SeqCst));
                ToolCallResult::success(format!("Job {} {}.\n\n{}", job.id, status, render_background_job(&job)))
            }
            _ = tokio::time::sleep(timeout) => ToolCallResult::success(format!(
                "Timed out after {} waiting for job {}; it is still running.\n\n{}",
                rounded_seconds(timeout),
                job.id,
                render_background_job(&job)
            )),
            _ = ctx.cancelled() => ToolCallResult::error(format!(
                "Wait cancelled for job {}: context canceled",
                job.id
            )),
        }
    }

    /// Go `StopBackgroundJob`.
    pub async fn stop_job(&self, params: &StopBackgroundJobArgs) -> ToolCallResult {
        let Some(job) = self.job(&params.job_id) else {
            return ToolCallResult::error(format!("Job not found: {}", params.job_id));
        };
        match stop_background_job(&job, false).await {
            Ok(()) => {
                ToolCallResult::success(format!("Job {} stopped successfully", params.job_id))
            }
            Err(e) => ToolCallResult::error(format!("Error: {e}")),
        }
    }

    /// Go `runBackgroundJobDescription`.
    fn run_background_job_description(&self) -> String {
        let mut description = "Starts a shell command in the background and returns immediately with a job ID. Use this for long-running processes like servers, watches, or any command that should run while other tasks are performed.".to_string();
        if self.recall() {
            description.push_str(" Set recall=true to receive a steering message with the job output when it finishes.");
        }
        description
    }
}

impl Instructable for BackgroundJobsToolSet {
    fn instructions(&self) -> String {
        let mut instructions = "## Background Job Tools\n\nUse run_background_job for long-running processes (servers, watchers). Output capped at 10MB per job. All jobs auto-terminate when the agent stops.\n\nUse wait_background_job to block until a job finishes and retrieve its exit code and full output. Pass an optional timeout (seconds) to cap how long to wait; the job keeps running if the timeout fires.".to_string();
        if self.recall() {
            instructions.push_str("\n\nWhen starting a background job, set \"recall\": true if you want the agent loop to be steered automatically with a short completion message and the job output when it finishes.");
        }
        instructions
    }
}

#[async_trait]
impl Startable for BackgroundJobsToolSet {
    async fn start(&self, _ctx: &Context) -> Result<()> {
        Ok(())
    }

    /// Go `Stop`: every job is force-stopped, all at once.
    async fn stop(&self, _ctx: &Context) -> Result<()> {
        let jobs = self.jobs.lock().unwrap().clone();
        let results =
            futures::future::join_all(jobs.iter().map(|job| stop_background_job(job, true))).await;
        let errors: Vec<String> = results
            .into_iter()
            .filter_map(std::result::Result::err)
            .collect();
        if errors.is_empty() {
            Ok(())
        } else {
            Err(Error::Other(anyhow::anyhow!(errors.join("\n"))))
        }
    }
}

fn string_schema() -> Value {
    json!({"type": "string"})
}

fn tool(
    name: &str,
    description: &str,
    parameters: Value,
    annotations: ToolAnnotations,
    handler: Arc<dyn ToolHandler>,
) -> Tool {
    Tool {
        name: name.into(),
        category: TOOL_CATEGORY.into(),
        description: description.into(),
        parameters,
        output_schema: string_schema(),
        handler: Some(handler),
        annotations,
        add_description_parameter: true,
        ..Default::default()
    }
}

#[async_trait]
impl CoreToolSet for BackgroundJobsToolSet {
    async fn tools(&self, _ctx: &Context) -> Result<Vec<Tool>> {
        let me = self
            .me
            .upgrade()
            .expect("BackgroundJobsToolSet is always held in an Arc");
        let recall = self.recall();

        // Go `runBackgroundJobHandler` / `runBackgroundJobParameters`: the
        // recall variant has its own args type, schema and handler.
        let run_handler: Arc<dyn ToolHandler> = if recall {
            let me = me.clone();
            new_runtime_handler(
                run_background_job_recall_schema(),
                move |ctx, args: RunBackgroundJobRecallArgs, rt| {
                    let me = me.clone();
                    Box::pin(async move { me.run_background_job(ctx, args.into(), rt).await })
                },
            )
        } else {
            let me = me.clone();
            new_runtime_handler(
                run_background_job_schema(),
                move |ctx, args: RunBackgroundJobArgs, rt| {
                    let me = me.clone();
                    Box::pin(async move { me.run_background_job(ctx, args.into(), rt).await })
                },
            )
        };

        let list_me = me.clone();
        let list_handler = new_handler(
            json!({"type": "object"}),
            move |_ctx, _args: HashMap<String, Value>| {
                let me = list_me.clone();
                async move { Ok(me.list_background_jobs()) }
            },
        );
        let view_me = me.clone();
        let view_handler =
            new_handler(job_id_schema(), move |_ctx, args: ViewBackgroundJobArgs| {
                let me = view_me.clone();
                async move { Ok(me.view_background_job(&args)) }
            });
        let stop_me = me.clone();
        let stop_handler =
            new_handler(job_id_schema(), move |_ctx, args: StopBackgroundJobArgs| {
                let me = stop_me.clone();
                async move { Ok(me.stop_job(&args).await) }
            });
        let wait_me = me.clone();
        let wait_handler = new_handler(
            wait_background_job_schema(),
            move |ctx, args: WaitBackgroundJobArgs| {
                let me = wait_me.clone();
                async move { Ok(me.wait_background_job(&ctx, &args).await) }
            },
        );

        let read_only = ToolAnnotations {
            read_only_hint: Some(true),
            ..Default::default()
        };

        Ok(vec![
            tool(
                TOOL_NAME_RUN_BACKGROUND_JOB,
                &self.run_background_job_description(),
                if recall { run_background_job_recall_schema() } else { run_background_job_schema() },
                ToolAnnotations {
                    title: "Background Job".into(),
                    ..Default::default()
                },
                run_handler,
            ),
            tool(
                TOOL_NAME_LIST_BACKGROUND_JOBS,
                "Lists all background jobs with their status, runtime, and other information.",
                json!({"type": "object"}),
                ToolAnnotations {
                    title: "List Background Jobs".into(),
                    ..read_only.clone()
                },
                list_handler,
            ),
            tool(
                TOOL_NAME_VIEW_BACKGROUND_JOB,
                "Views the output and status of a specific background job by job ID.",
                job_id_schema(),
                ToolAnnotations {
                    title: "View Background Job Output".into(),
                    ..read_only.clone()
                },
                view_handler,
            ),
            tool(
                TOOL_NAME_STOP_BACKGROUND_JOB,
                "Stops a running background job by job ID. The process and all its child processes will be terminated.",
                job_id_schema(),
                ToolAnnotations {
                    title: "Stop Background Job".into(),
                    ..Default::default()
                },
                stop_handler,
            ),
            tool(
                TOOL_NAME_WAIT_BACKGROUND_JOB,
                "Blocks until a background job completes (or the optional timeout expires) and returns its exit code and captured output. Safe to call on an already-finished job — returns the cached result immediately. Use this instead of polling view_background_job in a loop.",
                wait_background_job_schema(),
                ToolAnnotations {
                    title: "Wait for Background Job".into(),
                    ..read_only
                },
                wait_handler,
            ),
        ])
    }

    fn provide(
        self: Arc<Self>,
        cap: std::any::TypeId,
    ) -> Option<Box<dyn std::any::Any + Send + Sync>> {
        crate::provide_caps!(self, cap, dyn Instructable, dyn Startable, Self)
    }
}

#[cfg(test)]
#[path = "backgroundjobs_tests.rs"]
mod tests;
