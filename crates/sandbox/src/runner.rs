//! Process execution seam for the `sbx` CLI (Go `exec.CommandContext` in
//! `backend.go`, `cloud.go`, `sandbox.go`, `loginkit.go`). Production uses
//! [`TokioRunner`]; tests use [`fake::FakeRunner`] and assert argv.

use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;

use async_trait::async_trait;
use ruagent_core::Context;
use tokio::io::AsyncReadExt;

/// Where a child's stdin comes from.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Input {
    #[default]
    Null,
    /// The host process's stdin (Go `cmd.Stdin = os.Stdin`).
    Inherit,
}

/// Where a child's stdout/stderr goes.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Output {
    /// Captured into [`CmdOutput`].
    #[default]
    Capture,
    /// The host stream of the same name.
    Inherit,
    /// The host's stderr (Go `cmd.Stdout = os.Stderr`).
    HostStderr,
}

/// A fully described command; the runner never consults hidden state.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Cmd {
    pub program: String,
    pub args: Vec<String>,
    /// Added on top of the inherited environment (Go `append(os.Environ(), env...)`).
    pub env: Vec<(String, String)>,
    pub stdin: Input,
    pub stdout: Output,
    pub stderr: Output,
    /// On cancellation send an interrupt and wait [`GRACEFUL_WAIT_DELAY`]
    /// before killing (Go `gracefulCancel`): sbx needs time to stop the
    /// remote process before the VM is suspended.
    pub graceful_cancel: bool,
}

/// Go `cmd.WaitDelay` in `gracefulCancel`.
pub const GRACEFUL_WAIT_DELAY: Duration = Duration::from_secs(10);

impl Cmd {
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

    /// Go `cmd.Args`: program followed by its arguments.
    pub fn argv(&self) -> Vec<String> {
        std::iter::once(self.program.clone())
            .chain(self.args.iter().cloned())
            .collect()
    }

    /// `KEY=VALUE` entries added to the environment.
    pub fn env_entries(&self) -> Vec<String> {
        self.env.iter().map(|(k, v)| format!("{k}={v}")).collect()
    }

    /// Builds the tokio command for interactive callers that run it themselves.
    pub fn to_tokio(&self) -> tokio::process::Command {
        let mut c = tokio::process::Command::new(&self.program);
        c.args(&self.args)
            .envs(self.env.iter().map(|(k, v)| (k, v)))
            .stdin(match self.stdin {
                Input::Null => Stdio::null(),
                Input::Inherit => Stdio::inherit(),
            })
            .stdout(stdio_for(self.stdout))
            .stderr(stdio_for(self.stderr));
        c
    }
}

fn stdio_for(o: Output) -> Stdio {
    match o {
        Output::Capture => Stdio::piped(),
        Output::Inherit => Stdio::inherit(),
        Output::HostStderr => Stdio::from(std::io::stderr()),
    }
}

/// Result of a command that started.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CmdOutput {
    pub stdout: Vec<u8>,
    pub stderr: Vec<u8>,
    /// Exit code; `None` when killed by a signal.
    pub code: Option<i32>,
    /// The context was cancelled before or while the command ran.
    pub canceled: bool,
}

impl CmdOutput {
    pub fn success(&self) -> bool {
        self.code == Some(0) && !self.canceled
    }

    pub fn stdout_str(&self) -> String {
        String::from_utf8_lossy(&self.stdout).into_owned()
    }

    pub fn stderr_str(&self) -> String {
        String::from_utf8_lossy(&self.stderr).into_owned()
    }

    /// Go `CombinedOutput`; ordering between the streams is not preserved.
    pub fn combined(&self) -> String {
        let mut s = self.stdout_str();
        s.push_str(&self.stderr_str());
        s
    }

    /// Go `exec.ExitError.Error()` text, or `None` on success.
    pub fn exit_error(&self) -> Option<String> {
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

/// Go `exec.LookPath` + `exec.Cmd.Run`.
#[async_trait]
pub trait CommandRunner: Send + Sync {
    /// Resolves `program` on PATH; the error text mirrors Go `exec.ErrNotFound`.
    fn look_path(&self, program: &str) -> Result<PathBuf, String>;

    /// Runs `cmd` to completion. A spawn failure is an `Err`; a non-zero exit
    /// is reported through [`CmdOutput::code`]. A cancelled context yields
    /// `canceled = true` without starting the process.
    async fn run(&self, ctx: &Context, cmd: &Cmd) -> std::io::Result<CmdOutput>;
}

/// Runs real processes with tokio.
#[derive(Debug, Clone, Default)]
pub struct TokioRunner;

#[async_trait]
impl CommandRunner for TokioRunner {
    fn look_path(&self, program: &str) -> Result<PathBuf, String> {
        look_path_in(program, std::env::var_os("PATH"))
    }

    async fn run(&self, ctx: &Context, cmd: &Cmd) -> std::io::Result<CmdOutput> {
        if ctx.cancel.is_cancelled() {
            return Ok(CmdOutput {
                canceled: true,
                ..Default::default()
            });
        }
        let mut child = cmd.to_tokio().kill_on_drop(true).spawn()?;
        let out_task = child.stdout.take().map(|mut s| {
            tokio::spawn(async move {
                let mut buf = Vec::new();
                let _ = s.read_to_end(&mut buf).await;
                buf
            })
        });
        let err_task = child.stderr.take().map(|mut s| {
            tokio::spawn(async move {
                let mut buf = Vec::new();
                let _ = s.read_to_end(&mut buf).await;
                buf
            })
        });

        let mut canceled = false;
        let status = tokio::select! {
            s = child.wait() => s?,
            _ = ctx.cancel.cancelled() => {
                canceled = true;
                if cmd.graceful_cancel && interrupt(&child) {
                    match tokio::time::timeout(GRACEFUL_WAIT_DELAY, child.wait()).await {
                        Ok(s) => s?,
                        Err(_) => {
                            let _ = child.kill().await;
                            child.wait().await?
                        }
                    }
                } else {
                    let _ = child.kill().await;
                    child.wait().await?
                }
            }
        };

        let stdout = match out_task {
            Some(t) => t.await.unwrap_or_default(),
            None => Vec::new(),
        };
        let stderr = match err_task {
            Some(t) => t.await.unwrap_or_default(),
            None => Vec::new(),
        };
        Ok(CmdOutput {
            stdout,
            stderr,
            code: status.code(),
            canceled,
        })
    }
}

#[cfg(unix)]
fn interrupt(child: &tokio::process::Child) -> bool {
    match child.id() {
        // SAFETY: plain kill(2) on our own child's pid.
        Some(pid) => unsafe { libc::kill(pid as libc::pid_t, libc::SIGINT) == 0 },
        None => false,
    }
}

#[cfg(not(unix))]
fn interrupt(_: &tokio::process::Child) -> bool {
    // No console-signal delivery to a single child on Windows; Go's
    // Process.Signal(os.Interrupt) fails there too and falls back to Kill.
    false
}

/// Go `exec.LookPath` over an explicit PATH value.
pub fn look_path_in(program: &str, path: Option<OsString>) -> Result<PathBuf, String> {
    let not_found = || format!("exec: {program:?}: executable file not found in $PATH");
    if Path::new(program).components().count() > 1 {
        return if is_executable(Path::new(program)) {
            Ok(PathBuf::from(program))
        } else {
            Err(not_found())
        };
    }
    let Some(path) = path else {
        return Err(not_found());
    };
    for dir in std::env::split_paths(&path) {
        let dir = if dir.as_os_str().is_empty() {
            PathBuf::from(".")
        } else {
            dir
        };
        for candidate in candidates(&dir, program) {
            if is_executable(&candidate) {
                return Ok(candidate);
            }
        }
    }
    Err(not_found())
}

#[cfg(windows)]
fn candidates(dir: &Path, program: &str) -> Vec<PathBuf> {
    let exts = std::env::var("PATHEXT").unwrap_or_else(|_| ".COM;.EXE;.BAT;.CMD".into());
    let mut out = Vec::new();
    if Path::new(program).extension().is_some() {
        out.push(dir.join(program));
    }
    out.extend(
        exts.split(';')
            .filter(|e| !e.is_empty())
            .map(|e| dir.join(format!("{program}{e}"))),
    );
    out
}

#[cfg(not(windows))]
fn candidates(dir: &Path, program: &str) -> Vec<PathBuf> {
    vec![dir.join(program)]
}

#[cfg(unix)]
fn is_executable(p: &Path) -> bool {
    use std::os::unix::fs::PermissionsExt;
    std::fs::metadata(p).is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
}

#[cfg(not(unix))]
fn is_executable(p: &Path) -> bool {
    std::fs::metadata(p).is_ok_and(|m| m.is_file())
}

/// Recording fake runner for argv-level tests (also usable by dependent crates).
pub mod fake {
    use std::collections::BTreeSet;
    use std::path::PathBuf;
    use std::sync::{Arc, Mutex};

    use async_trait::async_trait;
    use ruagent_core::Context;

    use super::{Cmd, CmdOutput, CommandRunner};

    /// What the fake process "prints" and how it exits.
    #[derive(Debug, Clone, Default, PartialEq, Eq)]
    pub struct Reply {
        pub stdout: String,
        pub stderr: String,
        pub code: i32,
    }

    impl Reply {
        pub fn ok(stdout: impl Into<String>) -> Self {
            Self {
                stdout: stdout.into(),
                ..Default::default()
            }
        }

        pub fn exit(code: i32) -> Self {
            Self {
                code,
                ..Default::default()
            }
        }

        pub fn fail(code: i32, stderr: impl Into<String>) -> Self {
            Self {
                stderr: stderr.into(),
                code,
                ..Default::default()
            }
        }

        pub fn with_stderr(mut self, stderr: impl Into<String>) -> Self {
            self.stderr = stderr.into();
            self
        }
    }

    type Handler = dyn Fn(&Cmd) -> Reply + Send + Sync;

    /// Answers every command with `handler` and records it. Programs not in
    /// `installed` fail [`CommandRunner::look_path`] and fail to spawn.
    #[derive(Clone)]
    pub struct FakeRunner {
        handler: Arc<Handler>,
        installed: BTreeSet<String>,
        calls: Arc<Mutex<Vec<Cmd>>>,
    }

    impl FakeRunner {
        /// A runner with `sbx` installed.
        pub fn new(handler: impl Fn(&Cmd) -> Reply + Send + Sync + 'static) -> Self {
            Self {
                handler: Arc::new(handler),
                installed: ["sbx".to_string()].into(),
                calls: Arc::default(),
            }
        }

        /// A runner where no program is installed.
        pub fn missing() -> Self {
            Self {
                handler: Arc::new(|_| Reply::exit(127)),
                installed: BTreeSet::new(),
                calls: Arc::default(),
            }
        }

        pub fn calls(&self) -> Vec<Cmd> {
            self.calls.lock().unwrap().clone()
        }

        /// Each call's arguments joined by spaces (Go tests' `echo "$@" >> log`).
        pub fn call_lines(&self) -> Vec<String> {
            self.calls().iter().map(|c| c.args.join(" ")).collect()
        }

        pub fn log(&self) -> String {
            self.call_lines()
                .iter()
                .map(|l| format!("{l}\n"))
                .collect()
        }
    }

    #[async_trait]
    impl CommandRunner for FakeRunner {
        fn look_path(&self, program: &str) -> Result<PathBuf, String> {
            if self.installed.contains(program) {
                Ok(PathBuf::from("/fake/bin").join(program))
            } else {
                Err(format!(
                    "exec: {program:?}: executable file not found in $PATH"
                ))
            }
        }

        async fn run(&self, ctx: &Context, cmd: &Cmd) -> std::io::Result<CmdOutput> {
            if ctx.cancel.is_cancelled() {
                return Ok(CmdOutput {
                    canceled: true,
                    ..Default::default()
                });
            }
            if !self.installed.contains(&cmd.program) {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::NotFound,
                    format!("exec: {:?}: executable file not found in $PATH", cmd.program),
                ));
            }
            self.calls.lock().unwrap().push(cmd.clone());
            let r = (self.handler)(cmd);
            Ok(CmdOutput {
                stdout: r.stdout.into_bytes(),
                stderr: r.stderr.into_bytes(),
                code: Some(r.code),
                canceled: false,
            })
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn look_path_missing_program() {
        let dir = tempfile::tempdir().unwrap();
        let err = look_path_in("sbx", Some(dir.path().as_os_str().to_owned())).unwrap_err();
        assert_eq!(err, r#"exec: "sbx": executable file not found in $PATH"#);
        assert!(look_path_in("sbx", None).is_err());
    }

    #[test]
    fn look_path_finds_program() {
        let dir = tempfile::tempdir().unwrap();
        let name = if cfg!(windows) { "sbx.exe" } else { "sbx" };
        let p = dir.path().join(name);
        std::fs::write(&p, b"").unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        let got = look_path_in("sbx", Some(dir.path().as_os_str().to_owned())).unwrap();
        // PATHEXT casing may differ on Windows.
        assert!(got.to_string_lossy().eq_ignore_ascii_case(&p.to_string_lossy()), "{got:?}");
    }

    #[test]
    fn exit_error_text() {
        let ok = CmdOutput {
            code: Some(0),
            ..Default::default()
        };
        assert!(ok.success());
        assert_eq!(ok.exit_error(), None);
        let failed = CmdOutput {
            code: Some(7),
            ..Default::default()
        };
        assert_eq!(failed.exit_error().as_deref(), Some("exit status 7"));
        let canceled = CmdOutput {
            canceled: true,
            ..Default::default()
        };
        assert!(!canceled.success());
        assert_eq!(canceled.exit_error().as_deref(), Some("context canceled"));
    }

    #[tokio::test]
    async fn tokio_runner_cancelled_context_does_not_start() {
        let ctx = Context::background();
        ctx.cancel.cancel();
        let out = TokioRunner
            .run(&ctx, &Cmd::new("definitely-not-a-real-binary", ["x"]))
            .await
            .unwrap();
        assert!(out.canceled);
    }

    #[tokio::test]
    async fn tokio_runner_spawn_failure_is_err() {
        let err = TokioRunner
            .run(
                &Context::background(),
                &Cmd::new("definitely-not-a-real-binary-ruagent", Vec::<String>::new()),
            )
            .await
            .unwrap_err();
        assert_eq!(err.kind(), std::io::ErrorKind::NotFound);
    }
}
