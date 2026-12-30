//! Port of `pkg/tools/builtin/shell` (`shell.go`, `types`). Tool-name
//! constants are frozen API.
//!
//! Deviations: process-group
//! termination shells out to `kill`/`taskkill` instead of syscalls.

pub mod askpass;
pub mod script_shell;
pub mod types;

use std::any::{Any, TypeId};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use ruagent_config::latest;
use ruagent_core::context::Context;
use ruagent_core::tools::{Tool, ToolAnnotations, ToolCallResult, ToolRuntime, ToolSet as CoreToolSet};
use ruagent_core::Result;
use serde_json::json;
use tokio::io::AsyncReadExt;

use crate::builtin::internal::processgroup;
use crate::capabilities::{Elicitable, Instructable, Startable};
use crate::elicitation::ElicitationHandler;
use crate::handler::new_runtime_handler;
use crate::support::shellpath::{detect_shell, shell_base_name};

pub use script_shell::ScriptToolSet;
pub use types::RunShellArgs;

/// Go `ToolNameShell`.
pub const TOOL_NAME_SHELL: &str = "shell";
/// Go `DefaultTimeout`.
pub const DEFAULT_TIMEOUT: Duration = Duration::from_secs(10 * 60);
/// Go `waitDelayAfterShellExit`: how long to wait for pipes held by a
/// backgrounded grandchild after the shell itself exited.
const WAIT_DELAY_AFTER_SHELL_EXIT: Duration = Duration::from_millis(500);
const TERMINATE_GRACE: Duration = Duration::from_secs(3);

/// Go `shell.ToolSet`.
pub struct ShellToolSet {
    shell: String,
    shell_args_prefix: Vec<String>,
    /// `KEY=VALUE`; empty inherits the host env.
    env: Vec<String>,
    timeout: Duration,
    working_dir: PathBuf,
    sudo_askpass: bool,
    elicitation: Mutex<Option<ElicitationHandler>>,
    /// Go `askpass`: started lazily by the first sudo command.
    #[cfg(unix)]
    askpass: Mutex<Option<Arc<askpass::AskpassServer>>>,
    me: std::sync::Weak<ShellToolSet>,
}

/// Go name (`shell.ToolSet`).
pub type ToolSet = ShellToolSet;

impl ShellToolSet {
    /// Go `New`.
    pub fn new(env: Vec<String>, working_dir: impl Into<PathBuf>) -> Arc<Self> {
        let (shell, prefix) = detect_shell();
        Self::with_shell(shell, prefix, env, working_dir)
    }

    pub fn with_shell(shell: String, prefix: Vec<String>, env: Vec<String>, working_dir: impl Into<PathBuf>) -> Arc<Self> {
        Self::build(shell, prefix, env, working_dir.into(), false)
    }

    fn build(shell: String, prefix: Vec<String>, env: Vec<String>, working_dir: PathBuf, sudo_askpass: bool) -> Arc<Self> {
        Arc::new_cyclic(|me| Self {
            shell,
            shell_args_prefix: prefix,
            env,
            timeout: DEFAULT_TIMEOUT,
            working_dir,
            sudo_askpass,
            elicitation: Mutex::new(None),
            #[cfg(unix)]
            askpass: Mutex::new(None),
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
        let (shell, prefix) = detect_shell();
        Ok(Self::build(shell, prefix, all, working_dir.into(), toolset.sudo_askpass == Some(true)))
    }

    pub fn shell(&self) -> &str {
        &self.shell
    }

    pub fn timeout(&self) -> Duration {
        self.timeout
    }

    pub fn sudo_askpass(&self) -> bool {
        self.sudo_askpass
    }

    /// Go `currentElicitationHandler`.
    pub fn current_elicitation_handler(&self) -> Option<ElicitationHandler> {
        self.elicitation.lock().unwrap().clone()
    }

    /// Go `askpassActive`: enabled in config, supported here, and an
    /// interactive handler can answer the prompt.
    pub fn askpass_active(&self) -> bool {
        self.sudo_askpass && askpass::askpass_supported() && self.current_elicitation_handler().is_some()
    }

    /// Go `applyAskpass`: the command to run and the bridge env to add. A
    /// no-op (no server started) unless the flow is active and the command
    /// invokes sudo.
    fn apply_askpass(&self, ctx: &Context, command: &str) -> (String, Vec<(String, String)>) {
        if !self.askpass_active() || !askpass::command_invokes_sudo(command) {
            return (command.to_string(), Vec::new());
        }
        #[cfg(unix)]
        if let Some(srv) = self.ensure_askpass(ctx) {
            return (askpass::wrap_sudo_command(command, &self.shell), srv.env());
        }
        let _ = ctx;
        (command.to_string(), Vec::new())
    }

    /// Go `ensureAskpass`: a failed start is retried by the next command.
    #[cfg(unix)]
    fn ensure_askpass(&self, ctx: &Context) -> Option<Arc<askpass::AskpassServer>> {
        let mut slot = self.askpass.lock().unwrap();
        if let Some(srv) = slot.as_ref() {
            return Some(srv.clone());
        }
        let me = self.me.clone();
        let source: askpass::HandlerSource =
            Arc::new(move || me.upgrade().and_then(|s| s.current_elicitation_handler()));
        match askpass::AskpassServer::start(ctx, source) {
            Ok(srv) => {
                *slot = Some(srv.clone());
                Some(srv)
            }
            Err(e) => {
                tracing::warn!(error = %e, "Failed to start sudo askpass helper; sudo will run without it");
                None
            }
        }
    }

    /// Go `stopAskpass`: a later command may start a fresh server.
    fn stop_askpass(&self) {
        #[cfg(unix)]
        if let Some(srv) = self.askpass.lock().unwrap().take() {
            srv.close();
        }
    }

    /// Go `resolveWorkDir`.
    pub fn resolve_work_dir(&self, cwd: &str) -> PathBuf {
        if cwd.is_empty() || cwd == "." {
            return self.working_dir.clone();
        }
        let p = Path::new(cwd);
        if p.is_absolute() {
            p.to_path_buf()
        } else {
            crate::support::ignore::lexical_abs(&self.working_dir.join(p))
        }
    }

    /// Go `RunShell`.
    pub async fn run_shell(&self, ctx: &Context, a: RunShellArgs, rt: &dyn ToolRuntime) -> Result<ToolCallResult> {
        if a.cmd.trim().is_empty() {
            return Ok(ToolCallResult::error(
                r#"Error: missing or empty "cmd" parameter. Pass the shell command as {"cmd": "..."}."#,
            ));
        }
        let timeout = if a.timeout > 0 { Duration::from_secs(a.timeout as u64) } else { self.timeout };
        let cwd = self.resolve_work_dir(&a.cwd);
        tracing::debug!(command = %a.cmd, cwd = %cwd.display(), "Executing native shell command");
        if let Some(msg) = check_work_dir(&cwd) {
            return Ok(ToolCallResult::error(msg));
        }
        Ok(ToolCallResult::success(self.run_native(ctx, rt, &a.cmd, &cwd, timeout).await))
    }

    async fn run_native(&self, ctx: &Context, rt: &dyn ToolRuntime, command: &str, cwd: &Path, timeout: Duration) -> String {
        let (command, askpass_env) = self.apply_askpass(ctx, command);
        let mut cmd = tokio::process::Command::new(&self.shell);
        cmd.args(&self.shell_args_prefix).arg(&command);
        if !self.env.is_empty() {
            cmd.env_clear();
            for kv in &self.env {
                if let Some((k, v)) = kv.split_once('=') {
                    cmd.env(k, v);
                }
            }
        }
        cmd.envs(askpass_env);
        if !cwd.as_os_str().is_empty() {
            cmd.current_dir(cwd);
        }
        cmd.stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped());
        processgroup::configure(&mut cmd);
        let mut child = match cmd.spawn() {
            Ok(c) => c,
            Err(e) => return format!("Error starting command: {e}"),
        };
        let group = match processgroup::attach(&mut child).await {
            Ok(g) => g,
            Err(e) => return format!("Error creating process group: {e}"),
        };
        let pid = child.id();
        let out = Arc::new(Mutex::new(Vec::<u8>::new()));
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel::<Vec<u8>>();
        let mut readers = Vec::new();
        for pipe in [child.stdout.take().map(Pipe::Out), child.stderr.take().map(Pipe::Err)].into_iter().flatten() {
            let (out, tx) = (out.clone(), tx.clone());
            readers.push(tokio::spawn(async move {
                let mut buf = [0u8; 8192];
                let mut r: Box<dyn tokio::io::AsyncRead + Unpin + Send> = match pipe {
                    Pipe::Out(o) => Box::new(o),
                    Pipe::Err(e) => Box::new(e),
                };
                while let Ok(n) = r.read(&mut buf).await {
                    if n == 0 {
                        break;
                    }
                    out.lock().unwrap().extend_from_slice(&buf[..n]);
                    let _ = tx.send(buf[..n].to_vec());
                }
            }));
        }
        drop(tx);

        let mut timed_out = false;
        let mut cancelled = false;
        let wait = async {
            let mut open = true;
            loop {
                tokio::select! {
                    chunk = rx.recv(), if open => match chunk {
                        Some(c) => rt.emit_output(ctx, &String::from_utf8_lossy(&c)).await,
                        None => open = false,
                    },
                    st = child.wait() => return st,
                }
            }
        };
        let status = tokio::select! {
            st = wait => Some(st),
            _ = tokio::time::sleep(timeout) => { timed_out = true; None }
            _ = ctx.cancelled() => { cancelled = true; None }
        };
        let status = match status {
            Some(s) => s.ok(),
            None => {
                // Closing the Windows job kills every member (Go `Terminate`).
                group.close();
                terminate_group(pid);
                #[cfg(windows)]
                let _ = child.start_kill();
                match tokio::time::timeout(TERMINATE_GRACE, child.wait()).await {
                    Ok(s) => s.ok(),
                    Err(_) => {
                        let _ = child.kill().await;
                        child.wait().await.ok()
                    }
                }
            }
        };
        // Go `defer pg.Release()`: detached descendants outlive a normal exit.
        group.release();
        // Pipes inherited by a backgrounded grandchild must not hold the call.
        for r in readers {
            if tokio::time::timeout(WAIT_DELAY_AFTER_SHELL_EXIT, r).await.is_err() {
                // The task is detached; its pipe closes with the grandchild.
            }
        }
        while let Ok(c) = rx.try_recv() {
            rt.emit_output(ctx, &String::from_utf8_lossy(&c)).await;
        }
        let raw = String::from_utf8_lossy(&out.lock().unwrap()).into_owned();
        format_command_output(timed_out || cancelled, cancelled, status, &raw, &self.shell, timeout)
    }
}

enum Pipe {
    Out(tokio::process::ChildStdout),
    Err(tokio::process::ChildStderr),
}

/// Best-effort termination of the shell and everything it spawned.
fn terminate_group(pid: Option<u32>) {
    let Some(pid) = pid else { return };
    #[cfg(unix)]
    let _ = std::process::Command::new("kill").args(["-TERM", &format!("-{pid}")]).status();
    // taskkill can take a long time on a loaded host; the direct child is
    // killed synchronously by the caller and the tree is reaped in background.
    #[cfg(windows)]
    std::thread::spawn(move || {
        let _ = std::process::Command::new("taskkill")
            .args(["/T", "/F", "/PID", &pid.to_string()])
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status();
    });
}

/// Go `checkWorkDir`.
pub fn check_work_dir(cwd: &Path) -> Option<String> {
    if cwd.as_os_str().is_empty() {
        return None;
    }
    match std::fs::metadata(cwd) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            Some(format!("Error: working directory does not exist: {}", cwd.display()))
        }
        Err(e) => Some(format!("Error: cannot access working directory {}: {e}", cwd.display())),
        Ok(m) if !m.is_dir() => Some(format!("Error: working directory is not a directory: {}", cwd.display())),
        Ok(_) => None,
    }
}

/// Go `time.Duration.String` for whole seconds.
fn go_duration(d: Duration) -> String {
    let s = d.as_secs();
    let (h, m, s) = (s / 3600, (s % 3600) / 60, s % 60);
    match (h, m) {
        (0, 0) => format!("{s}s"),
        (0, m) => format!("{m}m{s}s"),
        (h, m) => format!("{h}h{m}m{s}s"),
    }
}

/// Go `exec.ExitError.Error()`.
fn exit_text(status: &std::process::ExitStatus) -> String {
    match status.code() {
        Some(c) => format!("exit status {c}"),
        None => "signal: killed".into(),
    }
}

/// Go `formatCommandOutput`.
pub fn format_command_output(
    stopped: bool,
    cancelled: bool,
    status: Option<std::process::ExitStatus>,
    raw: &str,
    shell: &str,
    timeout: Duration,
) -> String {
    let output = if stopped {
        if cancelled {
            "Command cancelled".to_string()
        } else {
            format!("Command timed out after {}\nOutput: {raw}", go_duration(timeout))
        }
    } else {
        match status {
            Some(s) if !s.success() => format!("Error executing command: {}\nOutput: {raw}", exit_text(&s)),
            _ => raw.to_string(),
        }
    };
    let mut output = output.trim().to_string();
    if output.is_empty() {
        output = "<no output>".into();
    }
    match shell_dialect_hint(&shell_base_name(shell), &output) {
        Some(h) => format!("[shell-hint] {h}\n\n{output}"),
        None => output,
    }
}

const PS_POSIX: &str = "You are on PowerShell: POSIX utilities are not available. Use `Select-String` (grep), `Select-Object -First N` (head), `Get-ChildItem` (ls), `Get-Content` (cat), `Test-Path` (test -f).";
const PS_FLAGS: &str = "You are on PowerShell: cmdlets do not accept POSIX-style short flags like `-la`. Use the cmdlet's own parameter names (e.g. `Get-ChildItem -Force -Recurse`, `Select-Object -First N`).";
const WIN_NULL: &str = "You are on Windows: redirect stderr with `2>$null` (PowerShell) or `2>nul` (cmd.exe), NOT `2>/dev/null`.";

/// Go `shellDialectHint`.
pub fn shell_dialect_hint(shell: &str, out: &str) -> Option<&'static str> {
    match shell {
        "powershell" => {
            if out.contains("'&&' is not a valid statement separator") || out.contains("'||' is not a valid statement separator") {
                Some("You are on Windows PowerShell 5.1: chain commands with `;`, not `&&` or `||`. Retry with the corrected syntax.")
            } else if out.contains(r"'C:\dev\null'") {
                Some(WIN_NULL)
            } else if out.contains("is not recognized as the name of a cmdlet") {
                Some(PS_POSIX)
            } else if out.contains("A parameter cannot be found that matches parameter name") {
                Some(PS_FLAGS)
            } else {
                None
            }
        }
        "pwsh" => {
            if out.contains(r"'C:\dev\null'") {
                Some(WIN_NULL)
            } else if out.contains("is not recognized as a name of a cmdlet") {
                Some(PS_POSIX)
            } else if out.contains("A parameter cannot be found that matches parameter name") {
                Some(PS_FLAGS)
            } else {
                None
            }
        }
        "cmd" if out.contains("is not recognized as an internal or external command") => Some(
            "You are on cmd.exe: POSIX utilities are not available. Use `findstr` (grep), `type` (cat), `dir` (ls), and chain commands with `&` or `&&`.",
        ),
        _ => None,
    }
}

/// Go `displayOS`.
pub fn display_os() -> &'static str {
    match std::env::consts::OS {
        "macos" => "macOS",
        "windows" => "Windows",
        "linux" => "Linux",
        other => other,
    }
}

/// Go `shellSyntaxHint`.
pub fn shell_syntax_hint(name: &str) -> &'static str {
    match name {
        "powershell" => r#"Windows PowerShell dialect. Chain commands with ";" (not "&&"; "&&" is a parse error on 5.1). POSIX utilities are not available — use Select-String (not grep), Select-Object -First N (not head), -Last N (not tail), Measure-Object -Line (not wc -l), Get-Content (not cat), Expand-Archive (not gunzip/tar). "ls -la" fails — use "ls" or "Get-ChildItem"."#,
        "pwsh" => r#"PowerShell 7+ dialect. POSIX utilities are not available as cmdlets — use Select-String (not grep), Select-Object -First N (not head), -Last N (not tail), Measure-Object -Line (not wc -l), Get-Content (not cat), Expand-Archive (not gunzip/tar). "ls -la" fails — use "ls" or "Get-ChildItem"."#,
        "cmd" => "cmd.exe syntax, not POSIX. No POSIX utilities (grep, head, tail, wc, cat), no POSIX flags on built-ins, and variable expansion uses %VAR% (not $VAR).",
        _ => "",
    }
}

/// Go `shellToolDescription`.
pub fn shell_tool_description(shell: &str) -> String {
    let name = shell_base_name(shell);
    let mut d = format!("Executes the given shell command with {name} on {}.", display_os());
    let hint = shell_syntax_hint(&name);
    if !hint.is_empty() {
        d.push(' ');
        d.push_str(hint);
    }
    d.push_str(" If unsure which shell syntax to use, call get_environment_info first.");
    d
}

impl Instructable for ShellToolSet {
    fn instructions(&self) -> String {
        format!(
            "## Shell Tools

- Commands are executed by {} on {} — write them in that shell's syntax
- Each call runs in a fresh shell session — no state persists between calls
- Default timeout: {}. Set \"timeout\" to override it (in seconds)
- Use \"cwd\" parameter instead of cd within commands
- Combine operations with pipes, redirections, and heredocs
- Non-zero exit codes return error info with output; timed-out commands are terminated",
            shell_base_name(&self.shell),
            display_os(),
            go_duration(DEFAULT_TIMEOUT)
        )
    }
}

impl Elicitable for ShellToolSet {
    /// Feeds the sudo askpass prompt; idempotent.
    fn set_elicitation_handler(&self, h: Option<ElicitationHandler>) {
        *self.elicitation.lock().unwrap() = h;
    }
}

#[async_trait]
impl Startable for ShellToolSet {
    async fn start(&self, _: &Context) -> Result<()> {
        Ok(())
    }
    async fn stop(&self, _: &Context) -> Result<()> {
        self.stop_askpass();
        Ok(())
    }
}

/// Go `RunShellArgs` schema (the `command` alias is accepted, not advertised).
pub fn run_shell_schema() -> serde_json::Value {
    json!({
        "type": "object",
        "properties": {
            "cmd": {"type": "string", "description": "Shell command"},
            "cwd": {"type": "string", "description": "Working directory (default \".\")"},
            "timeout": {"type": "integer", "description": "Timeout in seconds (default 600)"}
        },
        "required": ["cmd"]
    })
}

#[async_trait]
impl CoreToolSet for ShellToolSet {
    async fn tools(&self, _: &Context) -> Result<Vec<Tool>> {
        let me = self.me.upgrade().expect("ShellToolSet is always held in an Arc");
        let handler = new_runtime_handler(run_shell_schema(), move |ctx, a: RunShellArgs, rt| {
            let me = me.clone();
            Box::pin(async move { me.run_shell(ctx, a, rt).await })
        });
        Ok(vec![Tool {
            name: TOOL_NAME_SHELL.into(),
            category: "shell".into(),
            description: shell_tool_description(&self.shell),
            parameters: run_shell_schema(),
            output_schema: json!({"type": "string"}),
            handler: Some(handler),
            annotations: ToolAnnotations { title: "Shell".into(), ..Default::default() },
            add_description_parameter: true,
            ..Default::default()
        }])
    }

    fn provide(self: Arc<Self>, cap: TypeId) -> Option<Box<dyn Any + Send + Sync>> {
        crate::provide_caps!(self, cap, dyn Instructable, dyn Elicitable, dyn Startable, Self)
    }
}

#[cfg(test)]
#[path = "shell_tests.rs"]
mod tests;
