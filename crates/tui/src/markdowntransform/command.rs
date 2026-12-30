//! Port of `pkg/markdowntransform/{markdowntransform.go (Start, Config),
//! command.go, rpc.go, transformer.go, process_unix.go}`: long-lived
//! transformer processes speaking newline-delimited JSON-RPC 2.0.

use std::io::{BufRead, BufReader, Write};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};

use super::{Display, Input, Transformer};

const MAX_LINE_BYTES: usize = 16 << 20;
const TRANSFORM_METHOD: &str = "markdown/transform";
const DEFAULT_TIMEOUT: Duration = Duration::from_secs(1);
const RESTART_DELAY: Duration = Duration::from_secs(1);

/// Go `Config`: one long-lived transformer process.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Config {
    pub command: String,
    #[serde(default, skip_serializing_if = "is_zero")]
    pub timeout_ms: i64,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub working_dir: String,
    #[serde(default, skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    pub env: std::collections::BTreeMap<String, String>,
}

fn is_zero(v: &i64) -> bool {
    *v == 0
}

/// Decodes the `markdown_transformers` user setting; malformed entries are
/// dropped as Go's YAML decoder would reject them.
pub fn configs_from_value(value: Option<&serde_json::Value>) -> Vec<Config> {
    let Some(value) = value else {
        return Vec::new();
    };
    serde_json::from_value::<Vec<Config>>(value.clone()).unwrap_or_else(|err| {
        tracing::warn!(error = %err, "Ignoring invalid markdown_transformers setting");
        Vec::new()
    })
}

/// Go `Start`: a started display backed by the configured processes, or
/// `None` when none are configured. Processes start on first use and stop
/// with [`Display::stop`].
pub fn start(configs: &[Config]) -> Option<Arc<Display>> {
    let mut transformers: Vec<Transformer> = Vec::with_capacity(configs.len());
    for config in configs {
        if config.command.trim().is_empty() {
            tracing::warn!("Ignoring Markdown transformer without a command");
            continue;
        }
        let t = Mutex::new(CommandTransformer::new(config.clone()));
        transformers.push(Arc::new(move |input: &Input| {
            t.lock().expect("transformer lock").transform(input)
        }));
    }
    if transformers.is_empty() {
        return None;
    }
    let display = Display::new(transformers);
    display.start();
    Some(display)
}

/// Go `rpcError`: a well-formed JSON-RPC error reply; the stream stays usable.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
struct RpcError {
    code: i64,
    message: String,
}

#[derive(Debug)]
enum CallError {
    Reply(RpcError),
    Timeout,
    StreamClosed,
    Other(String),
}

impl std::fmt::Display for CallError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            CallError::Reply(e) => write!(f, "JSON-RPC error {}: {}", e.code, e.message),
            CallError::Timeout => f.write_str("context deadline exceeded"),
            CallError::StreamClosed => f.write_str("stream closed"),
            CallError::Other(s) => f.write_str(s),
        }
    }
}

/// Go `command`: a running process exposed as a line stream.
struct RunningCommand {
    child: Child,
    stdin: Option<ChildStdin>,
    lines: Receiver<Vec<u8>>,
}

impl RunningCommand {
    /// Go `startCommand`: runs the command under the user's shell; stderr goes
    /// to the debug log, never the terminal.
    fn start(config: &Config) -> Result<Self, String> {
        let (shell, args) = ruagent_support::shellpath::detect_shell();
        let mut cmd = Command::new(shell);
        cmd.args(args).arg(&config.command);
        let dir = ruagent_support::path::expand_working_dir(
            "markdown_transformers.working_dir",
            &config.working_dir,
        );
        if !dir.is_empty() {
            cmd.current_dir(dir);
        }
        for (name, value) in &config.env {
            cmd.env(name, value);
        }
        #[cfg(unix)]
        {
            use std::os::unix::process::CommandExt;
            cmd.process_group(0);
        }
        cmd.stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        let mut child = cmd
            .spawn()
            .map_err(|e| format!("start {:?}: {e}", config.command))?;
        let stdout = child.stdout.take();
        let stderr = child.stderr.take();
        let (tx, lines) = mpsc::channel();
        if let Some(stdout) = stdout {
            std::thread::spawn(move || {
                let mut reader = BufReader::new(stdout);
                let mut line = Vec::new();
                loop {
                    line.clear();
                    match reader.read_until(b'\n', &mut line) {
                        Ok(0) | Err(_) => return,
                        Ok(_) => {}
                    }
                    if line.len() > MAX_LINE_BYTES {
                        return;
                    }
                    while line.last().is_some_and(|b| *b == b'\n' || *b == b'\r') {
                        line.pop();
                    }
                    if tx.send(line.clone()).is_err() {
                        return;
                    }
                }
            });
        }
        if let Some(stderr) = stderr {
            let command = config.command.clone();
            std::thread::spawn(move || {
                for line in BufReader::new(stderr).lines().map_while(Result::ok) {
                    tracing::debug!(command = %command, output = %line.trim(), "Markdown transformer stderr");
                }
            });
        }
        let stdin = child.stdin.take();
        Ok(Self {
            child,
            stdin,
            lines,
        })
    }

    /// Go `Close`: kills the shell and its process group.
    fn close(&mut self) {
        self.stdin.take();
        #[cfg(unix)]
        {
            let pgid = self.child.id() as libc::pid_t;
            // SAFETY: kill(2) with a negative pid signals the process group.
            unsafe {
                libc::kill(-pgid, libc::SIGKILL);
            }
        }
        let _ = self.child.kill();
        let _ = self.child.wait();
    }

    /// Go `rpcClient.call`: replies to other IDs are skipped.
    fn call(
        &mut self,
        id: u64,
        params: &Input,
        timeout: Duration,
    ) -> Result<serde_json::Value, CallError> {
        #[derive(Serialize)]
        struct Request<'a> {
            jsonrpc: &'static str,
            id: u64,
            method: &'static str,
            params: &'a Input,
        }
        let mut request = serde_json::to_vec(&Request {
            jsonrpc: "2.0",
            id,
            method: TRANSFORM_METHOD,
            params,
        })
        .map_err(|e| CallError::Other(e.to_string()))?;
        request.push(b'\n');
        let Some(stdin) = self.stdin.as_mut() else {
            return Err(CallError::StreamClosed);
        };
        stdin
            .write_all(&request)
            .and_then(|()| stdin.flush())
            .map_err(|e| CallError::Other(format!("write request: {e}")))?;
        let deadline = Instant::now() + timeout;
        let want_id = id.to_string();
        loop {
            let left = deadline.saturating_duration_since(Instant::now());
            let line = match self.lines.recv_timeout(left) {
                Ok(line) => line,
                Err(RecvTimeoutError::Timeout) => return Err(CallError::Timeout),
                Err(RecvTimeoutError::Disconnected) => return Err(CallError::StreamClosed),
            };
            #[derive(Deserialize)]
            struct Response {
                #[serde(default)]
                id: Option<serde_json::Value>,
                #[serde(default)]
                result: Option<serde_json::Value>,
                #[serde(default)]
                error: Option<RpcError>,
            }
            let response: Response = serde_json::from_slice(&line)
                .map_err(|e| CallError::Other(format!("invalid response: {e}")))?;
            // IDs may be strings or null; only our numeric ID matches.
            let matches = matches!(&response.id, Some(serde_json::Value::Number(n)) if n.to_string() == want_id);
            if !matches {
                continue;
            }
            if let Some(err) = response.error {
                return Err(CallError::Reply(err));
            }
            return Ok(response.result.unwrap_or(serde_json::Value::Null));
        }
    }
}

/// Go `commandTransformer`: serves `markdown/transform` from a lazily
/// started command.
struct CommandTransformer {
    config: Config,
    timeout: Duration,
    cmd: Option<RunningCommand>,
    next_id: u64,
    retry_at: Option<Instant>,
    failing: bool,
}

impl CommandTransformer {
    fn new(config: Config) -> Self {
        let timeout = if config.timeout_ms > 0 {
            Duration::from_millis(config.timeout_ms as u64)
        } else {
            DEFAULT_TIMEOUT
        };
        Self {
            config,
            timeout,
            cmd: None,
            next_id: 0,
            retry_at: None,
            failing: false,
        }
    }

    fn transform(&mut self, input: &Input) -> Result<String, String> {
        match self.request(input) {
            Ok(out) => {
                self.failing = false;
                Ok(out)
            }
            Err(err) => {
                if !matches!(err, CallError::Reply(_)) {
                    // Timeouts and broken streams may leave a late reply; restart instead.
                    self.restart();
                }
                if !self.failing {
                    tracing::warn!(command = %self.config.command, error = %err, "Markdown transformer failed");
                }
                self.failing = true;
                Err(err.to_string())
            }
        }
    }

    fn request(&mut self, input: &Input) -> Result<String, CallError> {
        if self.cmd.is_none() {
            if self.retry_at.is_some_and(|t| Instant::now() < t) {
                return Err(CallError::Other("transformer is restarting".into()));
            }
            match RunningCommand::start(&self.config) {
                Ok(cmd) => self.cmd = Some(cmd),
                Err(err) => {
                    self.retry_at = Some(Instant::now() + RESTART_DELAY);
                    return Err(CallError::Other(err));
                }
            }
        }
        self.next_id += 1;
        let id = self.next_id;
        let timeout = self.timeout;
        let cmd = self.cmd.as_mut().expect("started");
        let result = cmd.call(id, input, timeout)?;
        match result.get("markdown").and_then(serde_json::Value::as_str) {
            Some(md) => Ok(md.to_string()),
            None => Err(CallError::Reply(RpcError {
                code: -32603,
                message: "result requires a markdown string".into(),
            })),
        }
    }

    fn restart(&mut self) {
        let Some(mut cmd) = self.cmd.take() else {
            return;
        };
        cmd.close();
        self.retry_at = Some(Instant::now() + RESTART_DELAY);
    }
}

impl Drop for CommandTransformer {
    fn drop(&mut self) {
        if let Some(mut cmd) = self.cmd.take() {
            cmd.close();
        }
    }
}
