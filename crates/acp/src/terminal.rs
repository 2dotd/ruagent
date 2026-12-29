//! Port of docker-agent `pkg/acp/terminal.go`, `terminal_tool.go`,
//! `terminal_unix.go`, `terminal_windows.go`: the client-terminal shell.
//! When the client advertises `terminal`, the `shell` tool runs commands
//! through `terminal/create` → `terminal/wait_for_exit` →
//! `terminal/output` → `terminal/release` (never locally), and
//! `get_environment_info` reports the client shell.
//!
//! The per-session [`TerminalManager`] owns every terminal ID the client
//! returned until it is released; an unknown create outcome or a failed
//! release makes the session refuse new work until it is closed.
//!
//! Deviations:
//! - Go's `terminalOwnerKey` context value is [`TerminalOwner`], set on the
//!   run context by `runAgent`.
//! - Go `errors.Join` of create uncertainties keeps every message; Rust
//!   keeps them joined with "; ".

use std::any::{Any, TypeId};
use std::collections::HashMap;
use std::sync::{Arc, Mutex, Weak};
use std::time::Duration;

use async_trait::async_trait;
use ruagent_config::latest::Toolset;
use ruagent_configload::config::RuntimeConfig;
use ruagent_core::tools::{Tool, ToolCall, ToolCallResult, ToolHandler, ToolRuntime, ToolSet};
use ruagent_core::{Context, Error, Result};
use ruagent_tools::builtin::environment::{EnvironmentToolSet, Info};
use ruagent_tools::builtin::shell::{RunShellArgs, ShellToolSet, DEFAULT_TIMEOUT, TOOL_NAME_SHELL};
use ruagent_tools::capabilities::Instructable;
use tokio_util::sync::CancellationToken;

use crate::sdk::agent::AgentSideConnection;
use crate::sdk::types_gen::*;

/// Go `terminalOutputLimit` (terminal.go:14).
pub const TERMINAL_OUTPUT_LIMIT: usize = 64 << 10;
const TERMINAL_CREATE_BUDGET: Duration = Duration::from_secs(10);
const TERMINAL_CLEANUP_BUDGET: Duration = Duration::from_secs(5);

/// Go `terminalInterpreter` (terminal_unix.go / terminal_windows.go): a
/// trusted absolute interpreter, never resolved through PATH. Windows uses
/// `%SystemRoot%\System32\cmd.exe` (Go `GetSystemDirectory`); an
/// unresolvable system directory yields `""`, which `run` refuses.
pub fn terminal_interpreter() -> (String, Vec<String>) {
    if cfg!(windows) {
        match std::env::var("SystemRoot") {
            Ok(root) if std::path::Path::new(&root).is_absolute() => (
                format!("{root}\\System32\\cmd.exe"),
                vec!["/D".into(), "/C".into()],
            ),
            _ => (String::new(), Vec::new()),
        }
    } else {
        ("/bin/sh".into(), vec!["-c".into()])
    }
}

/// Go `terminalOwnerKey{}` context value.
#[derive(Clone)]
pub struct TerminalOwner(pub Arc<TerminalManager>);

#[derive(Default)]
struct ManagerState {
    active: HashMap<u64, CancellationToken>,
    next: u64,
    /// Terminal ID → the last release error (`None` = not yet released).
    unreleased: HashMap<String, Option<String>>,
    uncertain: Option<String>,
    closing: bool,
}

/// Go `terminalManager` (terminal.go:20-30).
pub struct TerminalManager {
    conn: Option<Weak<AgentSideConnection>>,
    sid: String,
    state: Mutex<ManagerState>,
    idle: tokio::sync::Notify,
}

/// Go `terminalOperation` (terminal.go:32-36).
pub struct TerminalOperation {
    manager: Arc<TerminalManager>,
    key: u64,
    id: String,
}

fn session_closed() -> String {
    "ACP session closed".to_string()
}

impl TerminalManager {
    /// Go `newTerminalManager` (terminal.go:38).
    pub fn new(conn: Option<Weak<AgentSideConnection>>, sid: &str) -> Arc<Self> {
        Arc::new(Self {
            conn,
            sid: sid.to_string(),
            state: Mutex::new(ManagerState::default()),
            idle: tokio::sync::Notify::new(),
        })
    }

    fn conn(&self) -> std::result::Result<Arc<AgentSideConnection>, String> {
        self.conn
            .as_ref()
            .and_then(Weak::upgrade)
            .ok_or_else(|| "ACP terminal connection unavailable".to_string())
    }

    /// Go `acquire` (terminal.go:42-61): admit one tool call.
    pub fn acquire(
        self: &Arc<Self>,
        ctx: &Context,
    ) -> std::result::Result<(Context, TerminalOperation), String> {
        let mut state = self.state.lock().unwrap();
        if state.closing {
            return Err(session_closed());
        }
        self.conn()?;
        if let Some(err) = failure_locked(&state) {
            return Err(err);
        }
        if ctx.is_cancelled() {
            return Err("context canceled".into());
        }
        let op_ctx = ctx.child();
        state.next += 1;
        let key = state.next;
        state.active.insert(key, op_ctx.cancel.clone());
        Ok((
            op_ctx,
            TerminalOperation {
                manager: Arc::clone(self),
                key,
                id: String::new(),
            },
        ))
    }

    /// Go `failure` (terminal.go:71): the sticky error that blocks the
    /// session's turns and reconnects.
    pub fn failure(&self) -> Option<String> {
        failure_locked(&self.state.lock().unwrap())
    }

    async fn release_id(&self, id: &str) -> std::result::Result<(), String> {
        let result = match self.conn() {
            Ok(conn) => {
                let ctx = Context::background();
                let req = ReleaseTerminalRequest {
                    meta: None,
                    session_id: self.sid.clone(),
                    terminal_id: id.to_string(),
                };
                match tokio::time::timeout(
                    TERMINAL_CLEANUP_BUDGET,
                    conn.release_terminal(&ctx, req),
                )
                .await
                {
                    Ok(Ok(_)) => Ok(()),
                    Ok(Err(err)) => Err(err.to_string()),
                    Err(_) => Err("context deadline exceeded".into()),
                }
            }
            Err(err) => Err(err),
        };
        let mut state = self.state.lock().unwrap();
        match &result {
            Ok(()) => {
                state.unreleased.remove(id);
            }
            Err(err) => {
                state.unreleased.insert(id.to_string(), Some(err.clone()));
            }
        }
        result
    }

    /// Go `retire` (terminal.go:146-157): close admission and cancel the
    /// in-flight commands.
    pub fn retire(&self) {
        let mut state = self.state.lock().unwrap();
        if state.closing {
            return;
        }
        state.closing = true;
        for token in state.active.values() {
            token.cancel();
        }
    }

    /// Go `cleanup` (terminal.go:160-175): retire, join the operations,
    /// release whatever they left, and report the remaining failure.
    pub async fn cleanup(&self) -> std::result::Result<(), String> {
        self.retire();
        loop {
            let idle = self.idle.notified();
            tokio::pin!(idle);
            idle.as_mut().enable();
            if self.state.lock().unwrap().active.is_empty() {
                break;
            }
            idle.await;
        }
        let ids: Vec<String> = self
            .state
            .lock()
            .unwrap()
            .unreleased
            .keys()
            .cloned()
            .collect();
        for id in ids {
            let _ = self.release_id(&id).await;
        }
        match self.failure() {
            Some(err) => Err(err),
            None => Ok(()),
        }
    }
}

fn failure_locked(state: &ManagerState) -> Option<String> {
    if let Some(err) = &state.uncertain {
        return Some(err.clone());
    }
    state
        .unreleased
        .values()
        .any(Option::is_some)
        .then(|| "ACP terminal cleanup is unresolved; close the session before continuing".into())
}

impl TerminalOperation {
    /// Go `create` (terminal.go:84-112): a create that fails in a way the
    /// client may still have started a terminal poisons the session.
    async fn create(
        &mut self,
        ctx: &Context,
        req: CreateTerminalRequest,
    ) -> std::result::Result<(), String> {
        if ctx.is_cancelled() {
            return Err("context canceled".into());
        }
        let m = &self.manager;
        let conn = m.conn()?;
        // Join create even after cancellation so a late ID can be released.
        let create_ctx = ctx.without_cancel();
        let result = match tokio::time::timeout(
            TERMINAL_CREATE_BUDGET,
            conn.create_terminal(&create_ctx, req),
        )
        .await
        {
            Ok(Ok(resp)) if resp.terminal_id.is_empty() => {
                Err(("client returned an empty terminal ID".to_string(), false))
            }
            Ok(Ok(resp)) => Ok(resp.terminal_id),
            Ok(Err(err)) => {
                let rejected = (-32602..=-32600).contains(&err.code);
                Err((err.to_string(), rejected))
            }
            Err(_) => Err(("context deadline exceeded".to_string(), false)),
        };
        let mut state = m.state.lock().unwrap();
        match result {
            Err((err, true)) => Err(format!("terminal creation rejected: {err}")),
            Err((err, false)) => {
                let msg =
                    format!("terminal creation outcome is unknown; client cleanup required: {err}");
                join_uncertain(&mut state, msg);
                Err(state.uncertain.clone().unwrap())
            }
            Ok(id) => {
                if state.unreleased.contains_key(&id) {
                    join_uncertain(&mut state, "client reused an owned terminal ID".into());
                    return Err(state.uncertain.clone().unwrap());
                }
                state.unreleased.insert(id.clone(), None);
                self.id = id;
                Ok(())
            }
        }
    }

    async fn release(&self) -> std::result::Result<(), String> {
        if self.id.is_empty() {
            return Ok(());
        }
        self.manager.release_id(&self.id).await
    }

    async fn kill(&self) -> std::result::Result<(), String> {
        let conn = self.manager.conn()?;
        let req = KillTerminalRequest {
            meta: None,
            session_id: self.manager.sid.clone(),
            terminal_id: self.id.clone(),
        };
        match tokio::time::timeout(
            TERMINAL_CLEANUP_BUDGET,
            conn.kill_terminal(&Context::background(), req),
        )
        .await
        {
            Ok(Ok(_)) => Ok(()),
            Ok(Err(err)) => Err(err.to_string()),
            Err(_) => Err("context deadline exceeded".into()),
        }
    }
}

fn join_uncertain(state: &mut ManagerState, msg: String) {
    state.uncertain = Some(match state.uncertain.take() {
        Some(prev) => format!("{prev}; {msg}"),
        None => msg,
    });
}

/// Go `finish` (terminal.go:63-69), as the operation's drop.
impl Drop for TerminalOperation {
    fn drop(&mut self) {
        let mut state = self.manager.state.lock().unwrap();
        if let Some(token) = state.active.remove(&self.key) {
            token.cancel();
        }
        if state.active.is_empty() {
            self.manager.idle.notify_waiters();
        }
    }
}

/// Go `terminalOutputTail` (terminal_tool.go:186-199): keep the last
/// 64 KiB on a char boundary and flag truncation.
pub fn terminal_output_tail(text: &str, truncated: bool) -> String {
    let mut text = text;
    let mut truncated = truncated;
    if text.len() > TERMINAL_OUTPUT_LIMIT {
        let mut start = text.len() - TERMINAL_OUTPUT_LIMIT;
        while start < text.len() && !text.is_char_boundary(start) {
            start += 1;
        }
        text = &text[start..];
        truncated = true;
    }
    if truncated {
        format!("[Terminal output truncated; showing retained tail.]\n{text}")
    } else {
        text.to_string()
    }
}

/// Go `terminalToolset` (terminal_tool.go:25-30).
pub struct TerminalToolset {
    base: Arc<ShellToolSet>,
    working_dir: String,
    env: Vec<EnvVariable>,
    sudo_askpass: bool,
    me: Weak<TerminalToolset>,
}

/// Go `newTerminalToolset` (terminal_tool.go:32-55).
pub async fn new_terminal_toolset(
    ctx: &Context,
    cfg: &Toolset,
    rc: &RuntimeConfig,
) -> Result<Arc<dyn ToolSet>> {
    let invalid = |msg: &str| Error::Tool {
        name: "shell".into(),
        message: msg.into(),
    };
    if cfg
        .env
        .keys()
        .any(|name| name.is_empty() || name.contains(['=', '\0']))
    {
        return Err(invalid("invalid terminal environment variable name"));
    }
    let values = ruagent_platform::environment::to_values(&cfg.env);
    let expanded =
        ruagent_platform::environment::expand_all(ctx, &values, rc.env_provider().as_ref())
            .await
            .map_err(|e| invalid(&format!("expanding terminal environment: {e}")))?;
    let mut env = Vec::with_capacity(expanded.len());
    for entry in expanded {
        match entry.split_once('=') {
            Some((name, value)) if !name.is_empty() && !entry.contains('\0') => {
                env.push(EnvVariable {
                    meta: None,
                    name: name.to_string(),
                    value: value.to_string(),
                })
            }
            _ => return Err(invalid("invalid terminal environment variable")),
        }
    }
    let working_dir =
        crate::filesystem::abs_path(&rc.working_dir).map_err(|e| Error::Other(e.into()))?;
    let base = ShellToolSet::new(Vec::new(), &rc.working_dir);
    let sudo_askpass = cfg.sudo_askpass == Some(true);
    Ok(Arc::new_cyclic(|me| TerminalToolset {
        base,
        working_dir,
        env,
        sudo_askpass,
        me: me.clone(),
    }))
}

impl Instructable for TerminalToolset {
    /// Go `Instructions` (terminal_tool.go:57-66).
    fn instructions(&self) -> String {
        let (program, _) = terminal_interpreter();
        format!(
            "## ACP Client Shell\n\n\
- shell runs in the ACP client's terminal using {program}, not the agent host's detected shell.\n\
- Client and agent must use the same platform and workspace paths. Host environment-info and hooks describe the agent host, not the client shell.\n\
- Each call uses a fresh shell. Only configured environment overrides are sent; the client owns its inherited environment.\n\
- Default timeout is {}; set timeout to override it (in seconds). Output retains at most the last 64 KiB.\n\
- Client failures never run the command locally. Script, Git, and post-edit hooks still execute locally.",
            go_duration(DEFAULT_TIMEOUT)
        )
    }
}

/// Go's `time.Duration` String for whole minutes/seconds (`10m0s`).
fn go_duration(d: Duration) -> String {
    let secs = d.as_secs();
    if secs >= 60 {
        format!("{}m{}s", secs / 60, secs % 60)
    } else {
        format!("{secs}s")
    }
}

struct ShellHandler(Arc<TerminalToolset>);

#[async_trait]
impl ToolHandler for ShellHandler {
    async fn call(
        &self,
        ctx: &Context,
        call: &ToolCall,
        _: &dyn ToolRuntime,
    ) -> Result<ToolCallResult> {
        let args: RunShellArgs = call
            .parse_arguments()
            .map_err(|e| Error::Other(anyhow::anyhow!("failed to parse arguments: {e}")))?;
        Ok(self.0.run(ctx, args).await)
    }
}

#[async_trait]
impl ToolSet for TerminalToolset {
    /// Go `Tools` (terminal_tool.go:68-81).
    async fn tools(&self, ctx: &Context) -> Result<Vec<Tool>> {
        let mut definitions = self.base.tools(ctx).await?;
        let (program, _) = terminal_interpreter();
        for tool in &mut definitions {
            if tool.name == TOOL_NAME_SHELL {
                tool.description = format!("Execute a shell command in the ACP client's terminal using {program}. Client and agent must have matching platforms and workspace paths; no local fallback.");
                if let Some(me) = self.me.upgrade() {
                    tool.handler = Some(Arc::new(ShellHandler(me)));
                }
            }
        }
        Ok(definitions)
    }

    fn provide(self: Arc<Self>, cap: TypeId) -> Option<Box<dyn Any + Send + Sync>> {
        ruagent_tools::provide_caps!(self, cap, dyn Instructable, Self)
    }
}

impl TerminalToolset {
    /// Go `run` (terminal_tool.go:83-184).
    async fn run(&self, ctx: &Context, args: RunShellArgs) -> ToolCallResult {
        if args.cmd.trim().is_empty() {
            return ToolCallResult::error(r#"Error: missing or empty "cmd" parameter."#);
        }
        if self.sudo_askpass {
            return ToolCallResult::error("sudo_askpass is not supported by ACP client terminals");
        }
        let Some(TerminalOwner(owner)) = ctx.value::<TerminalOwner>().cloned() else {
            return ToolCallResult::error("ACP terminal session owner not available");
        };
        let timeout = if args.timeout > 0 {
            match u64::try_from(args.timeout)
                .ok()
                .filter(|t| *t <= i64::MAX as u64 / 1_000_000_000)
            {
                Some(secs) => Duration::from_secs(secs),
                None => return ToolCallResult::error("invalid terminal timeout"),
            }
        } else {
            DEFAULT_TIMEOUT
        };
        let cwd = if args.cwd.is_empty() || args.cwd == "." {
            self.working_dir.clone()
        } else if !crate::filesystem::is_abs(&args.cwd) {
            crate::filesystem::join_paths(&[&self.working_dir, &args.cwd])
        } else {
            args.cwd.clone()
        };
        if !crate::filesystem::is_abs(&cwd) || cwd.contains('\0') {
            return ToolCallResult::error("terminal cwd must be an absolute path");
        }
        let (op_ctx, mut op) = match owner.acquire(ctx) {
            Ok(acquired) => acquired,
            Err(err) => return ToolCallResult::error(err),
        };
        let result = self
            .run_acquired(ctx, &op_ctx, &owner, &mut op, &args.cmd, cwd, timeout)
            .await;
        // Go's deferred release decides the final result.
        if op.release().await.is_err() {
            return ToolCallResult::error(
                "ACP terminal release failed; command may have run and cleanup remains unresolved",
            );
        }
        if ctx.is_cancelled() || op_ctx.is_cancelled() {
            // Never return raw partial output on cancellation.
            return ToolCallResult::success("Command cancelled");
        }
        result
    }

    #[allow(clippy::too_many_arguments)]
    async fn run_acquired(
        &self,
        ctx: &Context,
        op_ctx: &Context,
        owner: &Arc<TerminalManager>,
        op: &mut TerminalOperation,
        cmd: &str,
        cwd: String,
        timeout: Duration,
    ) -> ToolCallResult {
        let (command, prefix) = terminal_interpreter();
        if command.is_empty() {
            return ToolCallResult::error("trusted client terminal interpreter is unavailable");
        }
        let run_ctx = op_ctx.child();
        let deadline = tokio::time::Instant::now() + timeout;
        let mut cmd_args = prefix;
        cmd_args.push(cmd.to_string());
        let req = CreateTerminalRequest {
            meta: crate::trace_context::trace_meta(&run_ctx, None),
            args: cmd_args,
            command,
            cwd: Some(cwd),
            env: self.env.clone(),
            output_byte_limit: Some(TERMINAL_OUTPUT_LIMIT as i64),
            session_id: owner.sid.clone(),
        };
        if let Err(err) = op.create(&run_ctx, req).await {
            return ToolCallResult::error(err);
        }
        let conn = match owner.conn() {
            Ok(conn) => conn,
            Err(err) => return ToolCallResult::error(err),
        };
        let mut timed_out = false;
        let wait = if run_ctx.is_cancelled() {
            Err("context canceled".to_string())
        } else {
            let req = WaitForTerminalExitRequest {
                meta: crate::trace_context::trace_meta(&run_ctx, None),
                session_id: owner.sid.clone(),
                terminal_id: op.id.clone(),
            };
            tokio::select! {
                resp = conn.wait_for_terminal_exit(&run_ctx, req) => resp.map_err(|e| e.to_string()),
                _ = tokio::time::sleep_until(deadline) => {
                    timed_out = true;
                    run_ctx.cancel.cancel();
                    Err("context deadline exceeded".to_string())
                }
                _ = run_ctx.cancelled() => Err("context canceled".to_string()),
            }
        };
        let execution_failed = timed_out || run_ctx.is_cancelled();
        run_ctx.cancel.cancel();
        let kill_err = match &wait {
            Err(_) => op.kill().await.err(),
            Ok(_) => None,
        };
        let output_req = TerminalOutputRequest {
            meta: crate::trace_context::trace_meta(ctx, None),
            session_id: owner.sid.clone(),
            terminal_id: op.id.clone(),
        };
        let output = match tokio::time::timeout(
            TERMINAL_CLEANUP_BUDGET,
            conn.terminal_output(&ctx.without_cancel(), output_req),
        )
        .await
        {
            Ok(Ok(output)) => output,
            Ok(Err(err)) => {
                return ToolCallResult::error(format!("Error reading ACP terminal output: {err}"))
            }
            Err(_) => {
                return ToolCallResult::error(
                    "Error reading ACP terminal output: context deadline exceeded",
                )
            }
        };
        let mut text = terminal_output_tail(&output.output, output.truncated);
        if execution_failed {
            text = if ctx.is_cancelled() || op_ctx.is_cancelled() {
                "Command cancelled".to_string()
            } else {
                format!(
                    "Command timed out after {}\nOutput: {text}",
                    go_duration(timeout)
                )
            };
        } else {
            match wait {
                Err(err) => {
                    return ToolCallResult::error(format!(
                        "Error waiting for ACP terminal: {err}\nOutput: {text}"
                    ))
                }
                Ok(exit) => match (exit.signal, exit.exit_code) {
                    (Some(signal), _) => {
                        text = format!("Error executing command: signal {signal}\nOutput: {text}")
                    }
                    (None, None) => {
                        return ToolCallResult::error(format!(
                            "ACP terminal returned no exit status\nOutput: {text}"
                        ))
                    }
                    (None, Some(code)) if code != 0 => {
                        text =
                            format!("Error executing command: exit status {code}\nOutput: {text}")
                    }
                    _ => {}
                },
            }
        }
        if kill_err.is_some() {
            text.push_str("\nTerminal kill failed; release will also terminate the command.");
        }
        let text = text.trim();
        ToolCallResult::success(if text.is_empty() { "<no output>" } else { text })
    }
}

/// Go `terminalEnvironment` (terminal_tool.go:201-222).
pub struct TerminalEnvironment {
    base: Arc<EnvironmentToolSet>,
}

impl TerminalEnvironment {
    pub fn new() -> Arc<Self> {
        Arc::new(Self {
            base: EnvironmentToolSet::new(),
        })
    }
}

impl Instructable for TerminalEnvironment {
    fn instructions(&self) -> String {
        "get_environment_info reports the expected ACP client terminal shell, not the host's detected shell. Client and agent must use matching platforms.".into()
    }
}

/// Go `runtime.GOOS` naming.
fn go_os() -> &'static str {
    match std::env::consts::OS {
        "macos" => "darwin",
        other => other,
    }
}

struct EnvironmentHandler;

#[async_trait]
impl ToolHandler for EnvironmentHandler {
    async fn call(&self, _: &Context, _: &ToolCall, _: &dyn ToolRuntime) -> Result<ToolCallResult> {
        let (command, _) = terminal_interpreter();
        let shell = crate::filesystem::base(&command);
        let info = Info {
            os: go_os().to_string(),
            shell,
        };
        Ok(ToolCallResult::success(
            serde_json::to_string(&info).map_err(|e| Error::Other(e.into()))?,
        ))
    }
}

#[async_trait]
impl ToolSet for TerminalEnvironment {
    async fn tools(&self, ctx: &Context) -> Result<Vec<Tool>> {
        let mut definitions = self.base.tools(ctx).await?;
        for tool in &mut definitions {
            tool.description = "Returns the expected ACP client terminal platform and shell; requires the same platform as the agent host.".into();
            tool.handler = Some(Arc::new(EnvironmentHandler));
        }
        Ok(definitions)
    }

    fn provide(self: Arc<Self>, cap: TypeId) -> Option<Box<dyn Any + Send + Sync>> {
        ruagent_tools::provide_caps!(self, cap, dyn Instructable, Self)
    }
}
