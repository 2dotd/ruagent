//! Port of `pkg/skills/expand.go`: `!`command`` expansion in skill content.
//!
//! Deviations from Go (see `docs/port/skills.md`):
//! - `ExpandCommandsWithError` is `async` (the Runner executes shell
//!   commands through tokio::process); Go's `context.Context` maps to the
//!   crate's `ruagent_core::Context` (CancellationToken-based). The 30s
//!   `context.WithTimeout` becomes `tokio::time::timeout` around the body;
//!   the parent-cancel vs timeout classification mirrors Go's
//!   `ctx.Err()` / `commandCtx.Err()` checks.
//! - Go's `ExpansionAbort` open interface becomes the concrete transparent
//!   wrapper [`ExpansionAbortError`]: anyhow cannot downcast to trait
//!   objects, so fatal errors are wrapped with [`abort`] and found with
//!   [`errors::find`].
//! - Go's `*exec.ExitError` becomes [`ExitError`]; the ported stderr test
//!   asserts the message (`exit status 7: failure`) instead of a typed
//!   downcast, because `errors::find` cannot reach causes nested inside a
//!   `Joined` carried through an anyhow chain.
//! - `commandOutputBuffer.String` on invalid UTF-8 is lossy here (Go hands
//!   raw bytes to `bytes.Buffer.String`).
//! - Go's stderr-goroutine "close stdout on read error" safety valve has no
//!   direct equivalent; the cancellation select covers the hang case.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use futures::future::BoxFuture;
use ruagent_core::{Context, Error};

use crate::errors;
use crate::support::shellpath;

/// Go `commandTimeout`: maximum time allowed for a single command expansion.
pub const COMMAND_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(30);

/// Go `maxOutputSize`: maximum number of bytes kept from a command's stdout.
pub const MAX_OUTPUT_SIZE: usize = 1 << 20; // 1 MB

/// Go `Runner`: executes one command embedded in skill content and returns
/// its stdout. A skill body is untrusted data, so implementations are
/// expected to get the user's consent before running anything on their
/// machine: returning an error keeps the command from running and inlines
/// the reason in the expanded content. Boxed because Rust futures cannot
/// encode input-lifetime borrows in a plain generic `Fn` bound.
pub type Runner =
    Arc<dyn Fn(&Context, String) -> BoxFuture<'static, Result<String, Error>> + Send + Sync>;

/// Go `ExpansionAbort` (marker interface) as a concrete transparent wrapper:
/// an error that must stop command expansion rather than being embedded in
/// the skill content. Wrap fatal errors with [`abort`].
#[derive(Debug, thiserror::Error)]
#[error(transparent)]
pub struct ExpansionAbortError(pub Error);

/// Mark `err` as aborting expansion (Go: an error implementing
/// `ExpansionAbort`).
pub fn abort(err: impl Into<Error>) -> Error {
    Error::from(anyhow::Error::new(ExpansionAbortError(err.into())))
}

/// Unifies the owned [`Runner`] with one-shot closures for [`expand_core`].
///
/// Go's `Runner` is always an owned func value, so `ExpandCommandsWithError`
/// never has to care where it came from. Rust closures that call a borrowed
/// tool runtime (`&dyn ToolRuntime`, as the skills toolset handlers receive)
/// cannot be `'static`, hence the lifetime-parameterized helper trait.
pub(crate) trait RunCommand<'a> {
    fn run(&self, ctx: &Context, command: String) -> BoxFuture<'a, Result<String, Error>>;
}

impl<'a, F> RunCommand<'a> for F
where
    F: Fn(&Context, String) -> BoxFuture<'a, Result<String, Error>> + ?Sized,
{
    fn run(&self, ctx: &Context, command: String) -> BoxFuture<'a, Result<String, Error>> {
        self(ctx, command)
    }
}

impl RunCommand<'static> for Runner {
    fn run(&self, ctx: &Context, command: String) -> BoxFuture<'static, Result<String, Error>> {
        (self.as_ref())(ctx, command)
    }
}

/// Go `ExpandCommandsWithError`: replaces !`command` patterns in `content`.
/// Runner errors are embedded in the result, except [`ExpansionAbortError`]
/// and cancellation/deadline errors, which stop expansion and propagate to
/// the caller.
pub(crate) async fn expand_core<'a>(
    ctx: &Context,
    content: &str,
    run: &impl RunCommand<'a>,
) -> Result<String, Error> {
    // Go: commandPattern.FindAllStringIndex(content, -1)
    let pattern = regex::Regex::new(r"!`([^`]+)`").unwrap();
    let matches: Vec<(usize, usize, String)> = pattern
        .captures_iter(content)
        .map(|cap| {
            let full = cap.get(0).expect("full match");
            let cmd = cap.get(1).expect("command group");
            (full.start(), full.end(), cmd.as_str().to_string())
        })
        .collect();
    if matches.is_empty() {
        return Ok(content.to_string());
    }

    let mut expanded = String::with_capacity(content.len());
    let mut last = 0;
    for (start, end, command) in matches {
        // Go: ctx.Err() check at the top of every iteration.
        if ctx.is_cancelled() {
            return Err(Error::Cancelled);
        }
        expanded.push_str(&content[last..start]);

        match run.run(ctx, command.clone()).await {
            Ok(output) => {
                // Go: strings.TrimRight(output, "\n")
                expanded.push_str(output.trim_end_matches('\n'));
            }
            Err(err) => {
                // Go: errors.AsType[ExpansionAbort] || errors.Is(err,
                // context.Canceled) || errors.Is(err, context.DeadlineExceeded)
                if errors::find::<ExpansionAbortError>(&err).is_some()
                    || errors::is_canceled(&err)
                    || errors::is_deadline_exceeded(&err)
                {
                    return Err(err);
                }
                tracing::warn!(command = %command, error = %err, "Skill command expansion failed");
                use std::fmt::Write as _;
                let _ = write!(expanded, "[error executing `{command}`: {err}]");
            }
        }
        last = end;
    }
    expanded.push_str(&content[last..]);
    Ok(expanded)
}

/// Go `ExpandCommandsWithError` with an owned [`Runner`].
pub async fn expand_commands_with_error(
    ctx: &Context,
    content: &str,
    run: &Runner,
) -> Result<String, Error> {
    expand_core(ctx, content, run).await
}

/// [`expand_core`] for a closure that borrows for `'a` — the skills toolset
/// builds its confirmed runner around the handler's `&dyn ToolRuntime`,
/// which cannot be `'static`.
pub(crate) async fn expand_commands_with_borrowed<'a, F>(
    ctx: &Context,
    content: &str,
    run: &'a F,
) -> Result<String, Error>
where
    F: Fn(&Context, String) -> BoxFuture<'a, Result<String, Error>>,
{
    expand_core(ctx, content, run).await
}

/// Go `ShellRunner`: a [`Runner`] that executes commands with the system
/// shell in `work_dir`. It performs no approval of its own — wrap it to
/// gate execution.
pub fn shell_runner(work_dir: impl Into<PathBuf>) -> Runner {
    let work_dir = work_dir.into();
    Arc::new(move |ctx: &Context, command: String| {
        let ctx = ctx.clone();
        let work_dir = work_dir.clone();
        Box::pin(async move { run_command(&ctx, &command, &work_dir).await })
    })
}

/// Go `runCommand`: executes a shell command and returns its stdout (up to
/// [`MAX_OUTPUT_SIZE`] bytes kept; the pipe is drained past the limit so the
/// child cannot block). The command runs in `work_dir`.
pub async fn run_command(ctx: &Context, command: &str, work_dir: &Path) -> Result<String, Error> {
    // Go's exec.CommandContext on an already-cancelled ctx fails fast; the
    // explicit check makes that deterministic.
    if ctx.is_cancelled() {
        return Err(Error::Cancelled);
    }
    // Go: commandCtx, cancel := context.WithTimeout(ctx, commandTimeout)
    match tokio::time::timeout(COMMAND_TIMEOUT, run_body(ctx, command, work_dir)).await {
        Ok(result) => result,
        Err(_elapsed) => {
            if ctx.is_cancelled() {
                return Err(Error::Cancelled);
            }
            // Go: fmt.Errorf("command timed out after %s", commandTimeout)
            Err(Error::from(anyhow::anyhow!(
                "command timed out after {}",
                format_duration(COMMAND_TIMEOUT)
            )))
        }
    }
}

/// Go `%s` formatting of a `time.Duration`.
fn format_duration(d: std::time::Duration) -> String {
    let secs = d.as_secs();
    if secs == 0 {
        format!("{}ms", d.as_millis())
    } else if secs.is_multiple_of(60) {
        format!("{}m0s", secs / 60)
    } else {
        format!("{secs}s")
    }
}

/// The body of [`run_command`]: spawn, drain stdout/stderr, reap.
async fn run_body(ctx: &Context, command: &str, work_dir: &Path) -> Result<String, Error> {
    // Go: shell, argsPrefix := shellpath.DetectShell()
    let (shell, args_prefix) = shellpath::detect_shell();
    let mut child = tokio::process::Command::new(&shell)
        .args(&args_prefix)
        .arg(command)
        .current_dir(work_dir)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        // Go's CommandContext kill + AfterFunc pipe-close: dropping the
        // future (timeout path) or the cancel branch below kills the shell
        // and releases the readers so descendants holding inherited pipes
        // cannot block the return.
        .kill_on_drop(true)
        .spawn()
        .map_err(|e| {
            if ctx.is_cancelled() {
                // Go: if ctx.Err() != nil { return "", ctx.Err() }
                Error::Cancelled
            } else {
                Error::from(anyhow::Error::new(e))
            }
        })?;

    let mut stdout = child.stdout.take().expect("stdout piped");
    let mut stderr = child.stderr.take().expect("stderr piped");

    // Go: stderr drained in a goroutine so the child cannot block on a full
    // stderr pipe; on cancellation the reader is dropped instead of waiting
    // for descendants (Go closes the pipe fds in the AfterFunc hook).
    let stderr_ctx = ctx.clone();
    let stderr_task = tokio::spawn(async move {
        let mut stderr_output = Vec::new();
        tokio::select! {
            _ = stderr_ctx.cancelled() => {}
            result = tokio::io::AsyncReadExt::read_to_end(&mut stderr, &mut stderr_output) => {
                if let Err(e) = result {
                    return (String::new(), Some(Error::from(anyhow::Error::new(e))));
                }
            }
        }
        (String::from_utf8_lossy(&stderr_output).into_owned(), None)
    });

    // Go: var output commandOutputBuffer; io.Copy(&output, stdout)
    let mut output = CommandOutputBuffer::default();
    let mut chunk = [0u8; 8192];
    let mut stdout_err: Option<Error> = None;
    loop {
        let read = tokio::select! {
            _ = ctx.cancelled() => {
                // Go: AfterFunc closes the pipes; copy ends, Wait reports
                // the kill, and the ctx.Err() branch returns Canceled.
                let _ = child.start_kill();
                return Err(Error::Cancelled);
            }
            result = tokio::io::AsyncReadExt::read(&mut stdout, &mut chunk) => result,
        };
        match read {
            Ok(0) => break,
            Ok(n) => {
                output.write(&chunk[..n]);
            }
            Err(e) => {
                // Go: stdout copy error → kill the process, then join.
                stdout_err = Some(Error::from(anyhow::Error::new(e)));
                let _ = child.start_kill();
                break;
            }
        }
    }

    let (stderr_output, stderr_err) = match stderr_task.await {
        Ok(pair) => pair,
        Err(e) => (String::new(), Some(Error::from(anyhow::Error::new(e)))),
    };

    // Go: waitErr := cmd.Wait(); non-zero exit yields *exec.ExitError.
    let wait_err = match child.wait().await {
        Ok(status) if !status.success() => Some(Error::from(anyhow::Error::new(ExitError {
            status,
        }))),
        Ok(_) => None,
        Err(e) => Some(Error::from(anyhow::Error::new(e))),
    };

    // Go: errors.Join(stdoutErr, stderrErr, waitErr)
    let mut causes: Vec<Error> = Vec::new();
    causes.extend(stdout_err);
    causes.extend(stderr_err);
    causes.extend(wait_err);
    if let Some(joined) = errors::join(causes) {
        if ctx.is_cancelled() {
            // Go: if ctx.Err() != nil { return "", ctx.Err() }
            return Err(Error::Cancelled);
        }
        // Go checks commandCtx.Err() == DeadlineExceeded here; the outer
        // tokio::time::timeout already classified that case (and the parent
        // cancel wins over it, same as Go's ctx.Err() check order).
        let stderr_msg = stderr_output.trim();
        if !stderr_msg.is_empty() {
            // Go: fmt.Errorf("%w: %s", err, stderrMsg)
            return Err(Error::from(anyhow::Error::new(WithStderr {
                cause: joined,
                stderr: stderr_msg.to_string(),
            })));
        }
        return Err(Error::from(anyhow::Error::new(joined)));
    }

    Ok(output.into_string())
}

/// Go `*exec.ExitError`: the child process exited with a non-zero status.
#[derive(Debug)]
pub struct ExitError {
    pub status: std::process::ExitStatus,
}

impl std::fmt::Display for ExitError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self.status.code() {
            // Go: "exit status N".
            Some(code) => write!(f, "exit status {code}"),
            None => write!(f, "exit status: {}", self.status),
        }
    }
}

impl std::error::Error for ExitError {}

/// Go `fmt.Errorf("%w: %s", joined, stderrMsg)`.
#[derive(Debug)]
pub struct WithStderr {
    pub cause: errors::Joined,
    pub stderr: String,
}

impl std::fmt::Display for WithStderr {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}: {}", self.cause, self.stderr)
    }
}

impl std::error::Error for WithStderr {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        Some(&self.cause)
    }
}

/// Go `commandOutputBuffer`: "Keep draining after the limit so the child
/// cannot block on a full stdout pipe."
#[derive(Debug, Default)]
pub struct CommandOutputBuffer {
    buffer: Vec<u8>,
}

impl CommandOutputBuffer {
    /// Go `Write`: discarded bytes still count as written (`len(p)` is
    /// returned even when the cap truncates the stored prefix).
    pub fn write(&mut self, p: &[u8]) -> usize {
        let n = p.len().min(MAX_OUTPUT_SIZE.saturating_sub(self.buffer.len()));
        self.buffer.extend_from_slice(&p[..n]);
        p.len()
    }

    /// Go `buffer.Len`.
    pub fn len(&self) -> usize {
        self.buffer.len()
    }

    pub fn is_empty(&self) -> bool {
        self.buffer.is_empty()
    }

    /// Go `buffer.String` (lossy on invalid UTF-8; see module docs).
    pub fn into_string(self) -> String {
        String::from_utf8_lossy(&self.buffer).into_owned()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ruagent_core::Context;
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

    /// Serialises the SHELL-mutating tests (Go uses t.Setenv; deviation 10).
    static ENV_LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

    struct ShellGuard(Option<std::ffi::OsString>);
    impl ShellGuard {
        fn set_sh() -> Self {
            let old = std::env::var_os("SHELL");
            std::env::set_var("SHELL", "/bin/sh");
            ShellGuard(old)
        }
    }
    impl Drop for ShellGuard {
        fn drop(&mut self) {
            match self.0.take() {
                Some(v) => std::env::set_var("SHELL", v),
                None => std::env::remove_var("SHELL"),
            }
        }
    }

    // Go expand_test.go TestExpandCommands (7 subcases). Go runs each with
    // ShellRunner(t.TempDir()).
    #[cfg(unix)]
    #[tokio::test]
    async fn test_expand_commands() {
        let dir = tempfile::tempdir().unwrap();
        let run = shell_runner(dir.path());
        let ctx = Context::background();
        let cases = [
            // "no patterns"
            ("# My Skill\n\nJust regular markdown content.", "# My Skill\n\nJust regular markdown content."),
            // "simple echo"
            ("Hello !`echo world`!", "Hello world!"),
            // "multiple commands"
            ("Name: !`echo alice`, Age: !`echo 30`", "Name: alice, Age: 30"),
            // "multiline output"
            ("Files:\n!`printf 'a.go\nb.go\nc.go\n'`\nEnd.", "Files:\na.go\nb.go\nc.go\nEnd."),
            // "empty output"
            ("Before !`true` after", "Before  after"),
            // "pipes"
            ("Count: !`printf 'a\nb\nc\n' | wc -l | tr -d ' '`", "Count: 3"),
            // "preserves regular backticks"
            ("Use `echo hello` to print.\n\nCode: ```go\nfmt.Println()\n```", "Use `echo hello` to print.\n\nCode: ```go\nfmt.Println()\n```"),
        ];
        for (content, want) in cases {
            let result = expand_commands_with_error(&ctx, content, &run).await.unwrap();
            assert_eq!(result, want, "case: {content:?}");
        }
    }

    // Go expand_test.go TestExpandCommands_WorkingDirectory.
    #[cfg(unix)]
    #[tokio::test]
    async fn test_expand_commands_working_directory() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("test.txt"), "hello").unwrap();
        let run = shell_runner(dir.path());
        let result = expand_commands_with_error(&Context::background(), "Content: !`cat test.txt`", &run)
            .await
            .unwrap();
        assert_eq!(result, "Content: hello");
    }

    // Go expand_test.go TestExpandCommands_ScriptExecution.
    #[cfg(unix)]
    #[tokio::test]
    async fn test_expand_commands_script_execution() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let script = dir.path().join("info.sh");
        std::fs::write(&script, "#!/bin/sh\necho from-script").unwrap();
        std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();
        let run = shell_runner(dir.path());
        let result = expand_commands_with_error(&Context::background(), "Output: !`./info.sh`", &run)
            .await
            .unwrap();
        assert_eq!(result, "Output: from-script");
    }

    // Go expand_test.go TestExpandCommands_FailedCommand.
    #[cfg(unix)]
    #[tokio::test]
    async fn test_expand_commands_failed_command() {
        let dir = tempfile::tempdir().unwrap();
        let run = shell_runner(dir.path());
        let result = expand_commands_with_error(
            &Context::background(),
            "Before !`nonexistent_command_12345` after",
            &run,
        )
        .await
        .unwrap();
        assert!(result.contains("Before "));
        assert!(result.contains("[error executing `nonexistent_command_12345`:"));
        assert!(result.contains(" after"));
    }

    // Go expand_test.go TestExpandCommands_RefusedCommand.
    #[tokio::test]
    async fn test_expand_commands_refused_command() {
        let run: Runner = Arc::new(|_ctx: &Context, _cmd: String| {
            Box::pin(async { Err(Error::from(anyhow::anyhow!("the user rejected the command"))) })
        });
        let result =
            expand_commands_with_error(&Context::background(), "Status: !`git status`", &run)
                .await
                .unwrap();
        assert_eq!(
            result,
            "Status: [error executing `git status`: the user rejected the command]"
        );
    }

    // Go expand_test.go TestExpandCommands_AbortsOnFatalError.
    #[tokio::test]
    async fn test_expand_commands_aborts_on_fatal_error() {
        let calls = Arc::new(AtomicUsize::new(0));
        let run: Runner = {
            let calls = calls.clone();
            Arc::new(move |_ctx: &Context, _cmd: String| {
                let calls = calls.clone();
                Box::pin(async move {
                    calls.fetch_add(1, Ordering::SeqCst);
                    Err(abort(anyhow::anyhow!("stop the run")))
                })
            })
        };
        let result = expand_commands_with_error(&Context::background(), "!`first` !`second`", &run).await;
        let err = result.unwrap_err();
        assert_eq!(err.to_string(), "stop the run");
        assert_eq!(calls.load(Ordering::SeqCst), 1);
    }

    // Go expand_test.go TestExpandCommands_CancelledContextStopsExpansion:
    // the runner is never called.
    #[tokio::test]
    async fn test_expand_commands_cancelled_context_stops_expansion() {
        let calls = Arc::new(AtomicUsize::new(0));
        let run: Runner = {
            let calls = calls.clone();
            Arc::new(move |_ctx: &Context, _cmd: String| {
                let calls = calls.clone();
                Box::pin(async move {
                    calls.fetch_add(1, Ordering::SeqCst);
                    Err(Error::Cancelled)
                })
            })
        };
        let ctx = Context::background();
        let child = ctx.child();
        child.cancel.cancel();

        let result = expand_commands_with_error(&child, "!`first` !`second`", &run).await;
        assert!(errors::is_canceled(&result.unwrap_err()));
        assert_eq!(calls.load(Ordering::SeqCst), 0);
    }

    // Go expand_test.go TestExpandCommands_PropagatesRunnerCancellation:
    // a wrapped context.Canceled from the runner stops expansion.
    #[tokio::test]
    async fn test_expand_commands_propagates_runner_cancellation() {
        let calls = Arc::new(AtomicUsize::new(0));
        let run: Runner = {
            let calls = calls.clone();
            Arc::new(move |_ctx: &Context, _cmd: String| {
                let calls = calls.clone();
                Box::pin(async move {
                    calls.fetch_add(1, Ordering::SeqCst);
                    // Go: fmt.Errorf("runner stopped: %w", context.Canceled)
                    Err(Error::from(
                        anyhow::Error::new(Error::Cancelled).context("runner stopped"),
                    ))
                })
            })
        };
        let result = expand_commands_with_error(&Context::background(), "!`first` !`second`", &run).await;
        let err = result.unwrap_err();
        assert!(errors::is_canceled(&err));
        assert_eq!(calls.load(Ordering::SeqCst), 1);
    }

    // Go expand_test.go TestExpandCommands_RunnerSeesCancelledContext: the
    // runner cancels the context itself, then runs the shell command with
    // the cancelled context.
    #[cfg(unix)]
    #[tokio::test]
    async fn test_expand_commands_runner_sees_cancelled_context() {
        let ctx = Context::background();
        let token = ctx.cancel.clone();
        let called = Arc::new(AtomicBool::new(false));
        let dir = tempfile::tempdir().unwrap();
        let shell = shell_runner(dir.path());
        let run: Runner = {
            let called = called.clone();
            let shell = shell.clone();
            Arc::new(move |c: &Context, cmd: String| {
                let called = called.clone();
                let shell = shell.clone();
                let token = token.clone();
                let c = c.clone();
                Box::pin(async move {
                    called.store(true, Ordering::SeqCst);
                    token.cancel();
                    shell(&c, cmd).await
                })
            })
        };
        let result = expand_commands_with_error(&ctx, "Result: !`echo hello`", &run).await;
        assert!(called.load(Ordering::SeqCst));
        assert!(errors::is_canceled(&result.unwrap_err()));
    }

    // Go expand_test.go TestCommandOutputBuffer.
    #[test]
    fn test_command_output_buffer() {
        let mut output = CommandOutputBuffer::default();
        let big = vec![b'x'; MAX_OUTPUT_SIZE - 1];
        for data in [&[][..], big.as_slice(), b"yz".as_slice(), b"ignored".as_slice()] {
            let n = output.write(data);
            // "discarded bytes must still count as written"
            assert_eq!(n, data.len());
        }
        assert_eq!(output.len(), MAX_OUTPUT_SIZE);
        assert!(output.into_string().ends_with('y'));
    }

    // Go expand_test.go TestRunCommandDrainsBeyondOutputLimit: stdout keeps
    // draining past the cap so the child finishes and writes its marker.
    #[cfg(unix)]
    #[tokio::test]
    async fn test_run_command_drains_beyond_output_limit() {
        let dir = tempfile::tempdir().unwrap();
        let cmd = format!(
            "head -c {} /dev/zero; printf done > finished",
            MAX_OUTPUT_SIZE + 10000
        );
        let output = run_command(&Context::background(), &cmd, dir.path()).await.unwrap();
        assert_eq!(output, "\x00".repeat(MAX_OUTPUT_SIZE));
        let data = std::fs::read(dir.path().join("finished")).unwrap();
        assert_eq!(data, b"done");
    }

    // Go expand_test.go TestRunCommandPreservesStderrError: exit code 7 and
    // the stderr message survive into the error. (Go asserts a typed
    // *exec.ExitError via ErrorAs; see module docs — the ported test asserts
    // the message shape "exit status 7: failure" instead.)
    #[cfg(unix)]
    #[tokio::test]
    async fn test_run_command_preserves_stderr_error() {
        let dir = tempfile::tempdir().unwrap();
        let result = run_command(
            &Context::background(),
            "printf ignored; printf failure >&2; exit 7",
            dir.path(),
        )
        .await;
        let err = result.unwrap_err();
        let msg = err.to_string();
        assert!(msg.contains("failure"), "{msg}");
        assert!(msg.contains("exit status 7"), "{msg}");
    }

    // Go expand_test.go TestRunCommandCancellationWithInheritedPipes (4
    // subcases): cancellation must return promptly even though a background
    // descendant inherits the output pipes.
    #[cfg(unix)]
    #[tokio::test]
    async fn test_run_command_cancellation_with_inherited_pipes() {
        let _guard = ENV_LOCK.lock().await;
        let _shell = ShellGuard::set_sh();
        let cases: [(&str, &str, &str); 4] = [
            ("stdout", "", "2>/dev/null"),
            ("stderr", "", ">/dev/null"),
            ("both", "", ""),
            (
                "stdout beyond limit",
                &format!("head -c {} /dev/zero; ", MAX_OUTPUT_SIZE + 1),
                "",
            ),
        ];
        for (name, prefix, redirect) in cases {
            let ctx = Context::background();
            let dir = tempfile::tempdir().unwrap();
            let cmd = format!(
                "{prefix}sleep 30 </dev/null {redirect} & child=$!; printf '%s' \"$child\" > child.pid; wait"
            );
            let run_ctx = ctx.clone();
            let dir_path = dir.path().to_path_buf();
            let handle = tokio::spawn(async move { run_command(&run_ctx, &cmd, &dir_path).await });

            let child_pid = dir.path().join("child.pid");
            // Go: require.Eventually(childProcess exists, 5s, 10ms)
            let pid = tokio::time::timeout(std::time::Duration::from_secs(5), async {
                loop {
                    if let Ok(data) = std::fs::read_to_string(&child_pid) {
                        if let Ok(pid) = data.trim().parse::<i32>() {
                            if pid > 0 {
                                return pid;
                            }
                        }
                    }
                    tokio::time::sleep(std::time::Duration::from_millis(10)).await;
                }
            })
            .await
            .expect("child.pid never appeared");

            ctx.cancel.cancel();
            // Go: select done / 3s timeout → t.Fatal("cancellation waited
            // for a descendant to close inherited output pipes")
            match tokio::time::timeout(std::time::Duration::from_secs(3), handle).await {
                Err(_elapsed) => panic!("cancellation waited for a descendant to close inherited output pipes ({name})"),
                Ok(joined) => {
                    let err = joined.unwrap().unwrap_err();
                    assert!(errors::is_canceled(&err), "{name}: {err}");
                }
            }
            // Go cleanup: kill the descendant if still around.
            let _ = tokio::process::Command::new("kill")
                .arg(pid.to_string())
                .output()
                .await;
        }
    }

    // Go expand_test.go TestRunCommandPreservesDelayedBackgroundOutput:
    // output written by a backgrounded descendant after the shell exits is
    // still captured (the read waits for pipe EOF, not process exit).
    #[cfg(unix)]
    #[tokio::test]
    async fn test_run_command_preserves_delayed_background_output() {
        let _guard = ENV_LOCK.lock().await;
        let _shell = ShellGuard::set_sh();
        let dir = tempfile::tempdir().unwrap();
        let output = run_command(
            &Context::background(),
            "printf foreground; (sleep 1; printf background) &",
            dir.path(),
        )
        .await
        .unwrap();
        assert_eq!(output, "foregroundbackground");
    }
}
