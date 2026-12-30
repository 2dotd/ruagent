//! Port of the `github.com/rumpl/harness` core that `pkg/codingharness`
//! drives (`harness.go`, `run.go`, `usage.go`, `effort.go`,
//! `process_unix.go`): a provider builds the argv of a non-interactive CLI
//! turn, the runner spawns it and feeds each stdout line to the provider's
//! stream parser.
//!
//! Deviations:
//! - Only the shell-free path is ported (`CommandProvider.PrintArgs` /
//!   `ResumableCommandProvider.ResumeArgs`, which every shipped provider
//!   implements and `Run` prefers); `PrintCommand`/`InteractiveArgs` have no
//!   caller in docker-agent.
//! - Go keeps one parser per provider value and resets it on `result`;
//!   here every run gets a fresh parser (no cross-turn state either way).
//! - Events are the runtime's [`HarnessEvent`] directly (Go `adapt` copies
//!   field by field); `NumTurns`/`DurationMS` usage fields are dropped, as
//!   Go `adapt` does.

use std::time::Duration;

use ruagent_core::{Context, Error, Result};
use ruagent_runtime::runtime::harness::{HarnessEvent, HarnessUsage};
use serde_json::{Map, Value};
use tokio::io::AsyncReadExt;

/// Go `maxStreamLineBytes`.
pub const MAX_STREAM_LINE_BYTES: usize = 16 * 1024 * 1024;
/// Go `streamDrainTimeout`.
pub const STREAM_DRAIN_TIMEOUT: Duration = Duration::from_secs(2);

/// Go `harness.Effort` values in canonical ascending order.
pub const EFFORT_NONE: &str = "none";
pub const EFFORT_MINIMAL: &str = "minimal";
pub const EFFORT_LOW: &str = "low";
pub const EFFORT_MEDIUM: &str = "medium";
pub const EFFORT_HIGH: &str = "high";
pub const EFFORT_XHIGH: &str = "xhigh";
pub const EFFORT_MAX: &str = "max";

/// Go `harness.EffortCapabilities` (string levels, as upstream).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct EffortCapabilities {
    pub levels: Vec<String>,
    /// Empty while the CLI uses its default.
    pub current: String,
}

/// Go `harness.StreamValidator`: validates one invocation's output. Errors
/// must never quote stream contents (they may carry secrets).
pub trait StreamValidator: Send {
    fn validate_stream_line(&mut self, line: &str) -> std::result::Result<(), String>;
    fn end_stream(&mut self) -> std::result::Result<(), String>;
}

/// Per-run parser state (Go: the provider's `ParseStreamLine`).
pub trait StreamParser: Send {
    fn parse_line(&mut self, line: &str) -> Vec<HarnessEvent>;
}

/// Go `harness.Provider` + `ResumableCommandProvider` + the optional
/// `EffortProvider` / `streamValidatingProvider` capabilities.
pub trait CliProvider: Send + Sync {
    fn name(&self) -> &str;
    /// Go `PrintArgs`: argv (binary first) for a fresh turn.
    fn print_args(&self, prompt: &str) -> Vec<String>;
    /// Go `ResumeArgs`: argv continuing `session_id`.
    fn resume_args(&self, session_id: &str, prompt: &str) -> Vec<String>;
    /// Fresh `ParseStreamLine` state for one run.
    fn new_parser(&self) -> Box<dyn StreamParser>;
    /// Go `NewStreamValidator`; `None` when the provider does not validate.
    fn new_stream_validator(&self) -> Option<Box<dyn StreamValidator>> {
        None
    }
    /// Go `EffortProvider.EffortCapabilities`; `None` when not implemented
    /// (Go `SupportedEffortLevels` then returns empty capabilities).
    fn effort_capabilities(&self) -> Option<EffortCapabilities> {
        None
    }
    /// Go `streamingProvider` / `resumingStreamingProvider`: a custom
    /// transport that replaces the argv runner.
    fn streaming(&self) -> Option<&dyn StreamingProvider> {
        None
    }
    /// Go `EffortProvider` backed by runtime discovery; preferred over
    /// [`CliProvider::effort_capabilities`].
    fn effort_discovery(&self) -> Option<&dyn EffortDiscovery> {
        None
    }
}

/// Go `EffortProvider.EffortCapabilities(ctx)` for drivers that ask the
/// CLI; a non-blocking cache miss errors with `ERR_DISCOVERY_PENDING`.
#[async_trait::async_trait]
pub trait EffortDiscovery: Send + Sync {
    async fn effort_capabilities(&self, ctx: &Context) -> Result<EffortCapabilities>;
}

/// Go `streamingProvider` + `resumingStreamingProvider`.
#[async_trait::async_trait]
pub trait StreamingProvider: Send + Sync {
    async fn run(
        &self,
        ctx: &Context,
        prompt: &str,
        handle: &mut (dyn FnMut(HarnessEvent) + Send),
    ) -> Result<()>;
    async fn resume(
        &self,
        ctx: &Context,
        session_id: &str,
        prompt: &str,
        handle: &mut (dyn FnMut(HarnessEvent) + Send),
    ) -> Result<()>;
}

/// Go `harness.Run`.
pub async fn run(
    ctx: &Context,
    p: &dyn CliProvider,
    prompt: &str,
    handle: &mut (dyn FnMut(HarnessEvent) + Send),
) -> Result<()> {
    if let Some(sp) = p.streaming() {
        return sp.run(ctx, prompt, handle).await;
    }
    run_args(ctx, p, p.print_args(prompt), handle).await
}

/// Go `harness.Resume`.
pub async fn resume(
    ctx: &Context,
    p: &dyn CliProvider,
    session_id: &str,
    prompt: &str,
    handle: &mut (dyn FnMut(HarnessEvent) + Send),
) -> Result<()> {
    if session_id.is_empty() {
        return Err(other("resume: session ID is empty"));
    }
    if let Some(sp) = p.streaming() {
        return sp.resume(ctx, session_id, prompt, handle).await;
    }
    run_args(ctx, p, p.resume_args(session_id, prompt), handle).await
}

pub(crate) fn other(msg: impl Into<String>) -> Error {
    Error::Other(anyhow::anyhow!(msg.into()))
}

/// Go `runArgs`: spawns argv in its own process group with stderr
/// discarded, streams stdout lines through the validator and parser, and
/// bounds post-exit pipe draining to [`STREAM_DRAIN_TIMEOUT`] of idle time.
pub async fn run_args(
    ctx: &Context,
    p: &dyn CliProvider,
    args: Vec<String>,
    handle: &mut (dyn FnMut(HarnessEvent) + Send),
) -> Result<()> {
    let Some((bin, rest)) = args.split_first().filter(|(b, _)| !b.is_empty()) else {
        return Err(other("command: executable is empty"));
    };
    let mut cmd = tokio::process::Command::new(bin);
    cmd.args(rest)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        // Discard diagnostics rather than risk exposing credentials or tool contents.
        .stderr(std::process::Stdio::null())
        .kill_on_drop(true);
    #[cfg(unix)]
    cmd.process_group(0);
    let mut child = cmd.spawn().map_err(|e| other(format!("start: {e}")))?;
    let mut stdout = child
        .stdout
        .take()
        .ok_or_else(|| other("stdout pipe: missing"))?;
    let pid = child.id();

    let mut validator = p.new_stream_validator();
    let mut parser = p.new_parser();
    let mut stream = LineStream::default();
    let mut on_line = |line: &str| -> std::result::Result<(), String> {
        if let Some(v) = validator.as_mut() {
            v.validate_stream_line(line)?;
        }
        for ev in parser.parse_line(line) {
            handle(ev);
        }
        Ok(())
    };

    let mut buf = vec![0u8; 32 * 1024];
    let mut exit_status: Option<std::io::Result<std::process::ExitStatus>> = None;
    let mut remaining = STREAM_DRAIN_TIMEOUT;
    let read_err: Option<String> = loop {
        let started = tokio::time::Instant::now();
        let drain = async {
            if exit_status.is_some() {
                tokio::time::sleep(remaining).await
            } else {
                std::future::pending::<()>().await
            }
        };
        tokio::select! {
            _ = ctx.cancelled() => {
                kill_group(pid);
                let _ = child.wait().await;
                return Err(Error::Cancelled);
            }
            status = child.wait(), if exit_status.is_none() => {
                exit_status = Some(status);
            }
            _ = drain => break Some("stdout remained open after process exit".into()),
            n = stdout.read(&mut buf) => {
                if exit_status.is_some() {
                    remaining = remaining.saturating_sub(started.elapsed());
                }
                match n {
                    Ok(0) => break stream.finish(&mut on_line).err(),
                    Ok(n) => {
                        // Synchronous callbacks are back-pressure, not pipe idle time.
                        if let Err(e) = stream.write(&buf[..n], &mut on_line) {
                            break Some(e);
                        }
                        if exit_status.is_some() && remaining.is_zero() {
                            break Some("stdout remained open after process exit".into());
                        }
                    }
                    Err(e) => break Some(e.to_string()),
                }
            }
        }
    };
    let read_err = read_err.or_else(|| validator.as_mut().and_then(|v| v.end_stream().err()));
    if read_err.is_some() {
        // The leader may already be gone while descendants still own the pipe.
        kill_group(pid);
    }
    let wait = match exit_status {
        Some(status) => status,
        None => child.wait().await,
    };
    if ctx.is_cancelled() {
        return Err(Error::Cancelled);
    }
    if let Some(e) = read_err {
        return Err(other(format!("read stream: {e}")));
    }
    match wait {
        Ok(status) if status.success() => Ok(()),
        Ok(status) => {
            kill_group(pid);
            Err(other(format!("wait: {status}")))
        }
        Err(e) => Err(other(format!("wait: {e}"))),
    }
}

/// Go `configureProcess` cancel: kill tools as well as the CLI, including
/// inherited pipe owners.
fn kill_group(pid: Option<u32>) {
    #[cfg(unix)]
    if let Some(pid) = pid.and_then(|p| i32::try_from(p).ok()) {
        // SAFETY: plain syscall on a process group we created; ESRCH is fine.
        unsafe {
            libc::kill(-pid, libc::SIGKILL);
        }
    }
    #[cfg(not(unix))]
    let _ = pid;
}

/// Go `lineStream`.
#[derive(Default)]
struct LineStream {
    pending: Vec<u8>,
}

impl LineStream {
    fn write(
        &mut self,
        mut data: &[u8],
        handle: &mut dyn FnMut(&str) -> std::result::Result<(), String>,
    ) -> std::result::Result<(), String> {
        while !data.is_empty() {
            let (line, rest, found) = match data.iter().position(|b| *b == b'\n') {
                Some(i) => (&data[..i], &data[i + 1..], true),
                None => (data, &data[data.len()..], false),
            };
            if line.len() > MAX_STREAM_LINE_BYTES - self.pending.len() {
                return Err(format!("stream line exceeds {MAX_STREAM_LINE_BYTES} bytes"));
            }
            self.pending.extend_from_slice(line);
            if !found {
                break;
            }
            let text = String::from_utf8_lossy(trim_cr(&self.pending)).into_owned();
            handle(&text)?;
            self.pending.clear();
            data = rest;
        }
        Ok(())
    }

    fn finish(
        &mut self,
        handle: &mut dyn FnMut(&str) -> std::result::Result<(), String>,
    ) -> std::result::Result<(), String> {
        if self.pending.is_empty() {
            return Ok(());
        }
        let text = String::from_utf8_lossy(trim_cr(&self.pending)).into_owned();
        handle(&text)
    }
}

fn trim_cr(b: &[u8]) -> &[u8] {
    b.strip_suffix(b"\r").unwrap_or(b)
}

// ---- usage.go ---------------------------------------------------------------

/// Go `harness.ParseJSON`: `None` unless the line is a JSON object.
pub fn parse_json(line: &str) -> Option<Map<String, Value>> {
    if !line.starts_with('{') {
        return None;
    }
    match serde_json::from_str::<Value>(line) {
        Ok(Value::Object(m)) => Some(m),
        _ => None,
    }
}

pub(crate) fn json_number(m: &Map<String, Value>, key: &str) -> Option<i64> {
    m.get(key)?.as_f64().map(|f| f as i64)
}

fn json_number_or(m: &Map<String, Value>, key: &str) -> i64 {
    json_number(m, key).unwrap_or(0)
}

fn json_float_or(m: &Map<String, Value>, key: &str, fallback: f64) -> f64 {
    m.get(key).and_then(Value::as_f64).unwrap_or(fallback)
}

fn usage_map(obj: &Map<String, Value>) -> Option<&Map<String, Value>> {
    obj.get("usage")?.as_object()
}

/// Go `harness.ExtractUsage`.
pub fn extract_usage(obj: &Map<String, Value>) -> Option<HarnessUsage> {
    let u = usage_map(obj)?;
    Some(HarnessUsage {
        input_tokens: json_number(u, "input_tokens")?,
        output_tokens: json_number(u, "output_tokens")?,
        cache_read_input_tokens: json_number_or(u, "cache_read_input_tokens"),
        cache_creation_input_tokens: json_number_or(u, "cache_creation_input_tokens"),
        total_cost_usd: json_float_or(obj, "total_cost_usd", 0.0),
    })
}

/// Go `harness.ExtractPiUsage`.
pub fn extract_pi_usage(msg: &Map<String, Value>) -> Option<HarnessUsage> {
    let u = usage_map(msg)?;
    Some(HarnessUsage {
        input_tokens: json_number(u, "input")?,
        output_tokens: json_number(u, "output")?,
        cache_read_input_tokens: json_number_or(u, "cacheRead"),
        cache_creation_input_tokens: 0,
        total_cost_usd: u
            .get("cost")
            .and_then(Value::as_object)
            .map(|c| json_float_or(c, "total", 0.0))
            .unwrap_or(0.0),
    })
}

/// Go `harness.ExtractCodexUsage`.
pub fn extract_codex_usage(obj: &Map<String, Value>) -> Option<HarnessUsage> {
    let u = usage_map(obj)?;
    Some(HarnessUsage {
        input_tokens: json_number(u, "input_tokens")?,
        output_tokens: json_number(u, "output_tokens")?,
        cache_read_input_tokens: json_number_or(u, "cached_input_tokens"),
        cache_creation_input_tokens: 0,
        total_cost_usd: 0.0,
    })
}

// ---- shared parser helpers -------------------------------------------------

pub(crate) fn str_field<'a>(m: &'a Map<String, Value>, key: &str) -> &'a str {
    m.get(key).and_then(Value::as_str).unwrap_or("")
}

/// Go `jsonObjectString`: compact JSON of an object input, "" otherwise.
/// Keys are sorted, as Go's `json.Marshal` of a map does.
pub(crate) fn json_object_string(input: Option<&Value>) -> String {
    match input {
        Some(v @ Value::Object(_)) => serde_json::to_string(&sorted(v)).unwrap_or_default(),
        _ => String::new(),
    }
}

fn sorted(v: &Value) -> Value {
    match v {
        Value::Object(m) => {
            let mut keys: Vec<&String> = m.keys().collect();
            keys.sort();
            Value::Object(
                keys.into_iter()
                    .map(|k| (k.clone(), sorted(&m[k])))
                    .collect(),
            )
        }
        Value::Array(a) => Value::Array(a.iter().map(sorted).collect()),
        other => other.clone(),
    }
}

pub(crate) fn event(kind: ruagent_runtime::runtime::harness::HarnessEventType) -> HarnessEvent {
    HarnessEvent::new(kind)
}

pub(crate) fn levels(list: &[&str]) -> Vec<String> {
    list.iter().map(|s| s.to_string()).collect()
}
