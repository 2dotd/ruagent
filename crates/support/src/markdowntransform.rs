//! Port of docker-agent `pkg/markdowntransform` command side:
//! `markdowntransform.go` (`Config`, `Input`, the transformer list built by
//! `Start`), `command.go`, `rpc.go`, `transformer.go` and `process_*.go`.
//! The `Display` scheduler (`display.go`) lives in `ruagent_tui::markdowntransform`
//! and calls these transformers from its single worker thread, so the API
//! here is blocking.
//!
//! A transformer is one long-lived process speaking newline-delimited
//! JSON-RPC 2.0 on stdin/stdout. Results are display-only.

use std::collections::BTreeMap;
use std::io::{self, BufRead, BufReader, Read, Write};
use std::process::{Child, ChildStdin, Command as StdCommand, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};

use crate::{path, shellpath};

const MAX_LINE_BYTES: usize = 16 << 20;
const TRANSFORM_METHOD: &str = "markdown/transform";
const DEFAULT_TIMEOUT: Duration = Duration::from_secs(1);
const RESTART_DELAY: Duration = Duration::from_secs(1);
const POLL: Duration = Duration::from_millis(10);

/// Go `markdowntransform.Config`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Config {
    pub command: String,
    #[serde(default, skip_serializing_if = "is_zero")]
    pub timeout_ms: i64,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub working_dir: String,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub env: BTreeMap<String, String>,
}

fn is_zero(v: &i64) -> bool {
    *v == 0
}

/// Go `markdowntransform.Input`: params of a `markdown/transform` request.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Input {
    pub markdown: String,
    pub message_type: String,
    pub is_streaming: bool,
    pub available_width: i64,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub session_id: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub message_id: String,
}

/// Transformer failures. [`Error::Rpc`] is a well-formed error reply (Go
/// `rpcError`): the stream stays usable; every other error restarts the process.
#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("JSON-RPC error {code}: {message}")]
    Rpc { code: i64, message: String },
    /// Go `errStreamClosed`.
    #[error("stream closed")]
    StreamClosed,
    #[error("context deadline exceeded")]
    Timeout,
    #[error("transformer is restarting")]
    Restarting,
    #[error("start {command:?}: {source}")]
    Start { command: String, source: io::Error },
    #[error("write request: {0}")]
    Write(io::Error),
    #[error("invalid response: {0}")]
    InvalidResponse(serde_json::Error),
    #[error("{0}")]
    Encode(serde_json::Error),
}

/// The transformers Go's `Start` builds: one per config with a command;
/// configs without one are skipped with a warning.
pub fn transformers(configs: &[Config]) -> Vec<CommandTransformer> {
    configs
        .iter()
        .filter(|c| {
            let ok = !c.command.trim().is_empty();
            if !ok {
                tracing::warn!("Ignoring Markdown transformer without a command");
            }
            ok
        })
        .cloned()
        .map(CommandTransformer::new)
        .collect()
}

/// Go `apply`: runs transformers in order; a failing one leaves the Markdown
/// produced so far unchanged and the chain continues.
pub fn apply(transformers: &mut [CommandTransformer], mut input: Input) -> String {
    for t in transformers {
        if let Ok(out) = t.transform(&input) {
            input.markdown = out;
        }
    }
    input.markdown
}

/// Go `command`: a running process exposed as a line stream.
struct Command {
    stdin: Arc<Mutex<ChildStdin>>,
    lines: Receiver<Vec<u8>>,
    stop: Arc<AtomicBool>,
}

/// Go `startCommand`: runs `config.command` under the user's shell until
/// [`Command::close`], then kills it with all its descendants. Stderr goes
/// to the debug log, never the terminal.
fn start_command(config: &Config) -> Result<Command, Error> {
    let (shell, args) = shellpath::detect_shell();
    let mut cmd = StdCommand::new(shell);
    cmd.args(args).arg(&config.command);
    set_process_group(&mut cmd);
    let dir = path::expand_working_dir("markdown_transformers.working_dir", &config.working_dir);
    if !dir.is_empty() {
        cmd.current_dir(dir);
    }
    cmd.envs(&config.env)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let mut child = cmd.spawn().map_err(|source| Error::Start {
        command: config.command.clone(),
        source,
    })?;
    let stdin = child.stdin.take().expect("piped stdin");
    let stdout = child.stdout.take().expect("piped stdout");
    let stderr = child.stderr.take().expect("piped stderr");

    let command = config.command.clone();
    thread::spawn(move || {
        for line in BufReader::new(stderr).lines().map_while(Result::ok) {
            tracing::debug!(command = %command, output = %line.trim(), "Markdown transformer stderr");
        }
    });

    let stop = Arc::new(AtomicBool::new(false));
    let waiter_stop = stop.clone();
    thread::spawn(move || wait_and_reap(child, &waiter_stop));

    let (tx, lines) = mpsc::sync_channel(0);
    thread::spawn(move || {
        let mut rd = BufReader::new(stdout);
        loop {
            let mut line = Vec::new();
            match (&mut rd)
                .take(MAX_LINE_BYTES as u64 + 1)
                .read_until(b'\n', &mut line)
            {
                Ok(0) | Err(_) => return,
                Ok(_) => {}
            }
            // Go's Scanner stops on a line over the buffer limit.
            if line.len() > MAX_LINE_BYTES && !line.ends_with(b"\n") {
                return;
            }
            while matches!(line.last(), Some(b'\n' | b'\r')) {
                line.pop();
            }
            if tx.send(line).is_err() {
                return;
            }
        }
    });
    Ok(Command {
        stdin: Arc::new(Mutex::new(stdin)),
        lines,
        stop,
    })
}

// Go kills the shell through the context and, right after it is reaped, its
// process group: live descendants still pin the group ID then, so it cannot
// have been reused.
fn wait_and_reap(mut child: Child, stop: &AtomicBool) {
    let kill_group = process_group_killer(&child);
    loop {
        match child.try_wait() {
            Ok(Some(_)) | Err(_) => break,
            Ok(None) if stop.load(Ordering::Relaxed) => {
                let _ = child.kill();
                let _ = child.wait();
                break;
            }
            Ok(None) => thread::sleep(POLL),
        }
    }
    kill_group();
}

impl Command {
    /// Go `command.Close`.
    fn close(&self) {
        self.stop.store(true, Ordering::Relaxed);
    }
}

impl Drop for Command {
    fn drop(&mut self) {
        self.close();
    }
}

/// Go `setProcessGroup` (unix): the shell leads a new process group.
#[cfg(unix)]
fn set_process_group(cmd: &mut StdCommand) {
    use std::os::unix::process::CommandExt;
    cmd.process_group(0);
}

/// Go `setProcessGroup` (windows/other): no-op.
#[cfg(not(unix))]
fn set_process_group(_: &mut StdCommand) {}

/// Go `processGroupKiller` (unix): kills the descendants left in the
/// shell's process group.
#[cfg(unix)]
fn process_group_killer(child: &Child) -> impl FnOnce() {
    let pgid = child.id() as libc::pid_t;
    // SAFETY: kill(2) on a negative pid signals that process group only.
    move || unsafe {
        libc::kill(-pgid, libc::SIGKILL);
    }
}

/// Go `processGroupKiller` (windows): the shell's descendants share a job
/// object that terminates its processes when the handle is closed.
#[cfg(windows)]
fn process_group_killer(child: &Child) -> impl FnOnce() {
    let job = kill_on_close_job(child.id()).ok();
    move || {
        if let Some(job) = job {
            // SAFETY: `job` is a handle we own and close exactly once.
            unsafe {
                windows_sys::Win32::Foundation::CloseHandle(job as _);
            }
        }
    }
}

/// Go `killOnCloseJob`: a job object with `KILL_ON_JOB_CLOSE` holding `pid`.
/// The handle is returned as `isize` so the killer stays `Send`.
#[cfg(windows)]
fn kill_on_close_job(pid: u32) -> std::io::Result<isize> {
    use std::io::Error;
    use std::mem::{size_of, zeroed};
    use std::ptr::null;
    use windows_sys::Win32::Foundation::CloseHandle;
    use windows_sys::Win32::System::JobObjects::{
        AssignProcessToJobObject, CreateJobObjectW, JobObjectExtendedLimitInformation,
        SetInformationJobObject, JOBOBJECT_EXTENDED_LIMIT_INFORMATION,
        JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
    };
    use windows_sys::Win32::System::Threading::{
        OpenProcess, PROCESS_SET_QUOTA, PROCESS_TERMINATE,
    };

    // SAFETY: plain Win32 calls; every handle opened here is closed on each
    // error path, and the process handle is closed before returning.
    unsafe {
        let job = CreateJobObjectW(null(), null());
        if job.is_null() {
            return Err(Error::last_os_error());
        }
        let mut info: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = zeroed();
        info.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
        if SetInformationJobObject(
            job,
            JobObjectExtendedLimitInformation,
            &info as *const _ as *const _,
            size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
        ) == 0
        {
            let err = Error::last_os_error();
            CloseHandle(job);
            return Err(err);
        }
        let process = OpenProcess(PROCESS_SET_QUOTA | PROCESS_TERMINATE, 0, pid);
        if process.is_null() {
            let err = Error::last_os_error();
            CloseHandle(job);
            return Err(err);
        }
        let assigned = AssignProcessToJobObject(job, process);
        let err = Error::last_os_error();
        CloseHandle(process);
        if assigned == 0 {
            CloseHandle(job);
            return Err(err);
        }
        Ok(job as isize)
    }
}

/// Go `processGroupKiller` (other): nothing to kill beyond the shell.
#[cfg(not(any(unix, windows)))]
fn process_group_killer(_: &Child) -> impl FnOnce() {
    || {}
}

/// Go `rpcClient`: newline-delimited JSON-RPC 2.0 over a line stream.
/// Calls must not overlap; replies to other IDs are skipped.
struct RpcClient {
    next_id: u64,
}

#[derive(Deserialize)]
struct RpcErrorBody {
    #[serde(default)]
    code: i64,
    #[serde(default)]
    message: String,
}

#[derive(Deserialize)]
struct Response {
    #[serde(default)]
    id: serde_json::Value,
    #[serde(default)]
    result: serde_json::Value,
    #[serde(default)]
    error: Option<RpcErrorBody>,
}

impl RpcClient {
    /// Go `rpcClient.call`.
    fn call<P: Serialize, R: for<'de> Deserialize<'de>>(
        &mut self,
        cmd: &Command,
        timeout: Duration,
        method: &str,
        params: &P,
    ) -> Result<R, Error> {
        self.next_id += 1;
        let id = self.next_id;
        let mut request = serde_json::to_vec(&serde_json::json!({
            "jsonrpc": "2.0",
            "id": id,
            "method": method,
            "params": params,
        }))
        .map_err(Error::Encode)?;
        request.push(b'\n');

        let (wtx, written) = mpsc::channel();
        let stdin = cmd.stdin.clone();
        thread::spawn(move || {
            let mut w = stdin.lock().unwrap_or_else(|e| e.into_inner());
            let _ = wtx.send(w.write_all(&request).and_then(|_| w.flush()));
        });

        let deadline = Instant::now() + timeout;
        loop {
            if let Ok(Err(e)) = written.try_recv() {
                return Err(Error::Write(e));
            }
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return Err(Error::Timeout);
            }
            let line = match cmd.lines.recv_timeout(left.min(POLL)) {
                Ok(line) => line,
                Err(RecvTimeoutError::Timeout) => continue,
                Err(RecvTimeoutError::Disconnected) => return Err(Error::StreamClosed),
            };
            let response: Response =
                serde_json::from_slice(&line).map_err(Error::InvalidResponse)?;
            // IDs may be strings or null; only our numeric ID matches.
            if response.id.as_u64() != Some(id) {
                continue;
            }
            if let Some(e) = response.error {
                return Err(Error::Rpc {
                    code: e.code,
                    message: e.message,
                });
            }
            return serde_json::from_value(response.result).map_err(|e| Error::Rpc {
                code: -32603,
                message: format!("invalid result: {e}"),
            });
        }
    }
}

/// Go `commandTransformer`: serves `markdown/transform` from a lazily
/// started command, restarting it after transport failures.
pub struct CommandTransformer {
    config: Config,
    timeout: Duration,
    cmd: Option<(Command, RpcClient)>,
    retry_at: Option<Instant>,
    failing: bool,
}

impl CommandTransformer {
    /// Go `newCommandTransformer`: `timeout_ms <= 0` uses one second.
    pub fn new(config: Config) -> Self {
        let timeout = u64::try_from(config.timeout_ms)
            .ok()
            .filter(|&ms| ms > 0)
            .map_or(DEFAULT_TIMEOUT, Duration::from_millis);
        Self {
            config,
            timeout,
            cmd: None,
            retry_at: None,
            failing: false,
        }
    }

    /// Go `commandTransformer.transform`. Failures are logged once per
    /// failing streak.
    pub fn transform(&mut self, input: &Input) -> Result<String, Error> {
        match self.request(input) {
            Ok(out) => {
                self.failing = false;
                Ok(out)
            }
            Err(e) => {
                if !matches!(e, Error::Rpc { .. }) {
                    // Timeouts and broken streams may leave a late reply; restart instead.
                    self.restart();
                }
                if !self.failing {
                    tracing::warn!(command = %self.config.command, error = %e, "Markdown transformer failed");
                }
                self.failing = true;
                Err(e)
            }
        }
    }

    /// Go `commandTransformer.request`.
    fn request(&mut self, input: &Input) -> Result<String, Error> {
        if self.cmd.is_none() {
            if self.retry_at.is_some_and(|at| Instant::now() < at) {
                return Err(Error::Restarting);
            }
            match start_command(&self.config) {
                Ok(cmd) => self.cmd = Some((cmd, RpcClient { next_id: 0 })),
                Err(e) => {
                    self.retry_at = Some(Instant::now() + RESTART_DELAY);
                    return Err(e);
                }
            }
        }
        #[derive(Deserialize)]
        struct TransformResult {
            #[serde(default)]
            markdown: Option<String>,
        }
        let (cmd, client) = self.cmd.as_mut().expect("started above");
        let result: TransformResult = client.call(cmd, self.timeout, TRANSFORM_METHOD, input)?;
        result.markdown.ok_or_else(|| Error::Rpc {
            code: -32603,
            message: "result requires a markdown string".into(),
        })
    }

    /// Go `commandTransformer.restart`.
    fn restart(&mut self) {
        if let Some((cmd, _)) = self.cmd.take() {
            cmd.close();
            self.retry_at = Some(Instant::now() + RESTART_DELAY);
        }
    }
}
