//! Process execution seam for the container runtime CLI (`docker build`,
//! `docker image inspect`, `docker run`; Go `exec.CommandContext` in
//! `build.go` / `eval.go`). Tests substitute a recording fake.

use std::path::PathBuf;
use std::process::Stdio;
use std::time::Duration;

use async_trait::async_trait;
use ruagent_core::Context;
use tokio::io::AsyncWriteExt;

/// A command to run: program, argv, extra environment (added on top of the
/// inherited environment, like Go `append(os.Environ(), env...)`), working
/// directory and stdin.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Command {
    pub program: String,
    pub args: Vec<String>,
    pub env: Vec<(String, String)>,
    pub dir: Option<PathBuf>,
    pub stdin: Option<Vec<u8>>,
}

impl Command {
    pub fn new<I, S>(program: impl Into<String>, args: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: Into<String>,
    {
        Self {
            program: program.into(),
            args: args.into_iter().map(Into::into).collect(),
            ..Default::default()
        }
    }
}

/// The outcome of a command that started.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CommandOutput {
    pub stdout: Vec<u8>,
    pub stderr: Vec<u8>,
    /// Exit code; `None` when killed by a signal.
    pub code: Option<i32>,
    /// The context was cancelled while the command ran.
    pub canceled: bool,
}

impl CommandOutput {
    pub fn success(&self) -> bool {
        self.code == Some(0) && !self.canceled
    }

    /// Go `exec.ExitError.Error()` style text for a failed wait.
    pub fn wait_error(&self) -> Option<String> {
        if self.canceled {
            return Some("context canceled".into());
        }
        match self.code {
            Some(0) => None,
            Some(c) => Some(format!("exit status {c}")),
            None => Some("signal: killed".into()),
        }
    }
}

#[derive(Debug, thiserror::Error)]
pub enum CommandError {
    /// The context was already cancelled (Go `Start` returns `ctx.Err()`).
    #[error("context canceled")]
    Canceled,
    #[error(transparent)]
    Start(#[from] std::io::Error),
}

/// Go `exec.Cmd` seam.
#[async_trait]
pub trait CommandRunner: Send + Sync {
    async fn run(&self, ctx: &Context, cmd: Command) -> Result<CommandOutput, CommandError>;
}

/// Runs real processes with tokio. On cancellation the child gets SIGINT
/// (the Docker CLI proxies it to the container; SIGKILL is never proxied and
/// would leave the container running), then is killed after `wait_delay`.
#[derive(Debug, Clone)]
pub struct TokioCommandRunner {
    pub wait_delay: Duration,
}

impl Default for TokioCommandRunner {
    fn default() -> Self {
        Self {
            wait_delay: Duration::from_secs(10),
        }
    }
}

#[async_trait]
impl CommandRunner for TokioCommandRunner {
    async fn run(&self, ctx: &Context, cmd: Command) -> Result<CommandOutput, CommandError> {
        if ctx.cancel.is_cancelled() {
            return Err(CommandError::Canceled);
        }
        let mut c = tokio::process::Command::new(&cmd.program);
        c.args(&cmd.args)
            .envs(cmd.env.iter().map(|(k, v)| (k, v)))
            .stdin(if cmd.stdin.is_some() {
                Stdio::piped()
            } else {
                Stdio::null()
            })
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true);
        if let Some(dir) = &cmd.dir {
            c.current_dir(dir);
        }
        let mut child = c.spawn()?;
        if let (Some(data), Some(mut stdin)) = (cmd.stdin, child.stdin.take()) {
            tokio::spawn(async move {
                let _ = stdin.write_all(&data).await;
            });
        }
        let pid = child.id();
        let wait = child.wait_with_output();
        tokio::pin!(wait);
        let (out, canceled) = tokio::select! {
            out = &mut wait => (out?, false),
            _ = ctx.cancel.cancelled() => {
                interrupt(pid);
                let delay = if cfg!(unix) { self.wait_delay } else { Duration::ZERO };
                match tokio::time::timeout(delay, &mut wait).await {
                    Ok(out) => (out?, true),
                    // Dropping the future kills the child (kill_on_drop).
                    Err(_) => return Ok(CommandOutput { canceled: true, ..Default::default() }),
                }
            }
        };
        Ok(CommandOutput {
            stdout: out.stdout,
            stderr: out.stderr,
            code: out.status.code(),
            canceled,
        })
    }
}

#[cfg(unix)]
fn interrupt(pid: Option<u32>) {
    if let Some(pid) = pid.and_then(|p| i32::try_from(p).ok()) {
        // SAFETY: kill(2) with a pid we spawned and still own.
        unsafe {
            libc::kill(pid, libc::SIGINT);
        }
    }
}

#[cfg(not(unix))]
fn interrupt(_pid: Option<u32>) {
    // No SIGINT on Windows; the wait_delay timeout kills the child.
}
