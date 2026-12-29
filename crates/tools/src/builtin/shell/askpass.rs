//! Port of `pkg/tools/builtin/shell/askpass.go`: the sudo askpass bridge.
//! sudo runs a generated `SUDO_ASKPASS` wrapper, which calls this binary's
//! hidden `__askpass` subcommand; that helper dials a private unix socket
//! and the agent answers by asking the user through the toolset's
//! elicitation handler.
//!
//! Deviations from Go:
//! - [`run_askpass_client`] is synchronous (std unix socket with timeouts):
//!   the helper is a short-lived process sudo blocks on, and the CLI command
//!   runs outside the async runtime.
//! - The env names keep Go's `CAGENT_ASKPASS_*` spelling; helper and agent are
//!   always the same binary, so only consistency matters.

use std::time::Duration;

/// Go `AskpassCommandName`: the hidden CLI subcommand sudo runs.
pub const ASKPASS_COMMAND_NAME: &str = "__askpass";

/// Go `envAskpassSocket`.
pub const ENV_ASKPASS_SOCKET: &str = "CAGENT_ASKPASS_SOCKET";
/// Go `envAskpassToken`.
pub const ENV_ASKPASS_TOKEN: &str = "CAGENT_ASKPASS_TOKEN";

/// Go `askpassPromptTimeout`.
pub const ASKPASS_PROMPT_TIMEOUT: Duration = Duration::from_secs(2 * 60);
const IO_TIMEOUT: Duration = Duration::from_secs(10);

/// Go `askpassRequest`.
#[derive(serde::Serialize, serde::Deserialize)]
struct AskpassRequest {
    token: String,
    prompt: String,
}

/// Go `askpassResponse`.
#[derive(serde::Serialize, serde::Deserialize, Default)]
struct AskpassResponse {
    ok: bool,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    password: String,
}

/// Go `askpassSupported`: Unix only (sudo, a unix socket, a /bin/sh wrapper).
pub fn askpass_supported() -> bool {
    cfg!(unix)
}

/// Go `commandInvokesSudo`: sudo as a whole word, so "pseudo", "sudoku" and
/// "sudoers" do not trigger the wiring.
pub fn command_invokes_sudo(command: &str) -> bool {
    static RE: std::sync::OnceLock<regex::Regex> = std::sync::OnceLock::new();
    RE.get_or_init(|| regex::Regex::new(r"\bsudo\b").unwrap())
        .is_match(command)
}

/// Go `shQuote`: POSIX single quotes, embedded quotes escaped.
pub fn sh_quote(s: &str) -> String {
    format!("'{}'", s.replace('\'', r"'\''"))
}

/// Go `posixShellForFunc`.
fn posix_shell_for_func(shell: &str) -> bool {
    let base = std::path::Path::new(shell)
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or(shell);
    matches!(
        base,
        "sh" | "bash" | "zsh" | "dash" | "ash" | "ksh" | "mksh"
    )
}

/// Go `wrapSudoCommand`: prepends a function forcing `sudo -A`, only for
/// commands that invoke sudo under a POSIX shell.
pub fn wrap_sudo_command(command: &str, shell: &str) -> String {
    if !command_invokes_sudo(command) || !posix_shell_for_func(shell) {
        return command.to_string();
    }
    format!("sudo() {{ command sudo -A \"$@\"; }}\n{command}")
}

/// Go `RunAskpassClient`: reads the bridge env and prints the password to
/// `out`. An error (non-zero exit) makes sudo abort.
pub fn run_askpass_client(prompt: &str, out: &mut dyn std::io::Write) -> Result<(), String> {
    let socket = std::env::var(ENV_ASKPASS_SOCKET).unwrap_or_default();
    let token = std::env::var(ENV_ASKPASS_TOKEN).unwrap_or_default();
    run_askpass_client_with(&socket, &token, prompt, out)
}

/// [`run_askpass_client`] with the bridge values passed in.
pub fn run_askpass_client_with(
    socket: &str,
    token: &str,
    prompt: &str,
    out: &mut dyn std::io::Write,
) -> Result<(), String> {
    if socket.is_empty() || token.is_empty() {
        return Err("askpass: not running under a docker-agent shell (missing socket env)".into());
    }
    #[cfg(unix)]
    {
        let resp = client::exchange(socket, token, prompt)?;
        if !resp.ok {
            return Err("askpass: password request was declined".into());
        }
        writeln!(out, "{}", resp.password).map_err(|e| e.to_string())
    }
    #[cfg(not(unix))]
    {
        let _ = (prompt, out);
        Err("sudo askpass is not supported on this platform".into())
    }
}

#[cfg(unix)]
mod client {
    use std::io::{BufRead, BufReader, Write};
    use std::os::unix::net::UnixStream;

    use super::*;

    pub(super) fn exchange(
        socket: &str,
        token: &str,
        prompt: &str,
    ) -> Result<AskpassResponse, String> {
        let mut conn = UnixStream::connect(socket).map_err(|e| format!("askpass: dial: {e}"))?;
        let mut req = serde_json::to_vec(&AskpassRequest {
            token: token.into(),
            prompt: prompt.into(),
        })
        .map_err(|e| e.to_string())?;
        req.push(b'\n');
        let _ = conn.set_write_timeout(Some(IO_TIMEOUT));
        conn.write_all(&req)
            .map_err(|e| format!("askpass: send: {e}"))?;
        // The user may take a while to type; allow a little more than the
        // server's own prompt timeout.
        let _ = conn.set_read_timeout(Some(ASKPASS_PROMPT_TIMEOUT + Duration::from_secs(30)));
        let mut line = Vec::new();
        let read = BufReader::new(&conn).read_until(b'\n', &mut line);
        if let Err(e) = read {
            if line.is_empty() {
                return Err(format!("askpass: read: {e}"));
            }
        }
        if line.is_empty() {
            return Err("askpass: read: EOF".into());
        }
        serde_json::from_slice(&line).map_err(|e| format!("askpass: decode: {e}"))
    }
}

#[cfg(unix)]
pub use server::{AskpassServer, HandlerSource};

#[cfg(unix)]
mod server {
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicI32, Ordering};
    use std::sync::{Arc, Mutex};

    use rand::RngCore;
    use ruagent_core::context::Context;
    use serde_json::json;
    use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
    use tokio::net::{UnixListener, UnixStream};
    use tokio::sync::Semaphore;
    use tokio_util::sync::CancellationToken;

    use super::*;
    use crate::elicitation::{ElicitParams, ElicitationAction, ElicitationHandler};

    /// Returns the current elicitation handler (re-applied each turn).
    pub type HandlerSource = Arc<dyn Fn() -> Option<ElicitationHandler> + Send + Sync>;

    /// Go `askpassServer`.
    pub struct AskpassServer {
        dir: PathBuf,
        pub(crate) socket: String,
        pub(crate) script: String,
        pub(crate) token: String,
        // Read by the test-only `prompt_arrivals` accessor.
        #[cfg_attr(not(test), allow(dead_code))]
        inner: Arc<Inner>,
        closed: CancellationToken,
        close_once: Mutex<bool>,
    }

    struct Inner {
        base: Context,
        token: String,
        handler: HandlerSource,
        /// One prompt at a time: the runtime elicitation pipe carries a
        /// single request.
        prompt_sem: Semaphore,
        /// Requests that reached `ask_user`; tests sync on it.
        prompt_arrivals: AtomicI32,
        closed: CancellationToken,
    }

    /// Go `resolveSelfExecutable`.
    fn resolve_self_executable() -> std::io::Result<PathBuf> {
        let exe = std::env::current_exe()?;
        let exe = std::fs::canonicalize(&exe).unwrap_or(exe);
        std::path::absolute(exe)
    }

    /// Go `randomToken`: 32 random bytes, hex.
    fn random_token() -> String {
        let mut b = [0u8; 32];
        rand::rngs::OsRng.fill_bytes(&mut b);
        hex::encode(b)
    }

    fn private_dir() -> std::io::Result<PathBuf> {
        use std::os::unix::fs::DirBuilderExt;
        let base = std::env::temp_dir();
        for _ in 0..8 {
            let mut b = [0u8; 8];
            rand::rngs::OsRng.fill_bytes(&mut b);
            let dir = base.join(format!("cagent-askpass-{}", hex::encode(b)));
            match std::fs::DirBuilder::new().mode(0o700).create(&dir) {
                Ok(()) => return Ok(dir),
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
                Err(e) => return Err(e),
            }
        }
        Err(std::io::Error::other("could not create askpass directory"))
    }

    impl AskpassServer {
        /// Go `startAskpassServer`: private socket + wrapper script, then
        /// accepts connections. Must run inside a tokio runtime.
        pub fn start(ctx: &Context, handler: HandlerSource) -> Result<Arc<Self>, String> {
            let exe = resolve_self_executable()
                .map_err(|e| format!("resolving executable for askpass: {e}"))?;
            let dir = private_dir().map_err(|e| e.to_string())?;
            let cleanup = |e: std::io::Error| {
                let _ = std::fs::remove_dir_all(&dir);
                e.to_string()
            };
            let socket = dir.join("sock");
            let listener = UnixListener::bind(&socket).map_err(cleanup)?;
            // sudo runs SUDO_ASKPASS as one program with the prompt as its
            // only argument, hence the wrapper; `--` keeps a flag-like prompt
            // from being parsed as a flag.
            let script = dir.join("askpass.sh");
            let content = format!(
                "#!/bin/sh\nexec {} {ASKPASS_COMMAND_NAME} -- \"$@\"\n",
                sh_quote(&exe.to_string_lossy())
            );
            write_executable(&script, &content).map_err(cleanup)?;

            let token = random_token();
            let closed = CancellationToken::new();
            let inner = Arc::new(Inner {
                base: ctx.without_cancel(),
                token: token.clone(),
                handler,
                prompt_sem: Semaphore::new(1),
                prompt_arrivals: AtomicI32::new(0),
                closed: closed.clone(),
            });
            let srv = Arc::new(Self {
                dir,
                socket: socket.to_string_lossy().into_owned(),
                script: script.to_string_lossy().into_owned(),
                token,
                inner: inner.clone(),
                closed: closed.clone(),
                close_once: Mutex::new(false),
            });
            tokio::spawn(async move {
                loop {
                    tokio::select! {
                        _ = closed.cancelled() => return,
                        conn = listener.accept() => match conn {
                            Ok((conn, _)) => { tokio::spawn(inner.clone().handle_conn(conn)); }
                            Err(_) => return,
                        },
                    }
                }
            });
            Ok(srv)
        }

        /// Go `env`: entries that let `sudo -A` reach this server.
        pub fn env(&self) -> Vec<(String, String)> {
            vec![
                ("SUDO_ASKPASS".into(), self.script.clone()),
                (ENV_ASKPASS_SOCKET.into(), self.socket.clone()),
                (ENV_ASKPASS_TOKEN.into(), self.token.clone()),
            ]
        }

        #[cfg(test)]
        pub(crate) fn prompt_arrivals(&self) -> i32 {
            self.inner.prompt_arrivals.load(Ordering::SeqCst)
        }

        /// Go `close`: idempotent; cancels in-flight prompts.
        pub fn close(&self) {
            let mut done = self.close_once.lock().unwrap();
            if *done {
                return;
            }
            *done = true;
            self.closed.cancel();
            let _ = std::fs::remove_dir_all(&self.dir);
        }
    }

    impl Drop for AskpassServer {
        fn drop(&mut self) {
            self.close();
        }
    }

    fn write_executable(path: &std::path::Path, content: &str) -> std::io::Result<()> {
        use std::io::Write;
        use std::os::unix::fs::OpenOptionsExt;
        let mut f = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o700)
            .open(path)?;
        f.write_all(content.as_bytes())
    }

    /// Go `subtle.ConstantTimeCompare`.
    fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
        a.len() == b.len() && a.iter().zip(b).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0
    }

    impl Inner {
        /// Go `handleConn`.
        async fn handle_conn(self: Arc<Self>, conn: UnixStream) {
            let (read, mut write) = conn.into_split();
            let mut reader = BufReader::new(read);
            let mut line = Vec::new();
            match tokio::time::timeout(IO_TIMEOUT, reader.read_until(b'\n', &mut line)).await {
                Ok(_) if !line.is_empty() => {}
                _ => return,
            }
            let Ok(req) = serde_json::from_slice::<AskpassRequest>(&line) else {
                let _ = write_response(&mut write, AskpassResponse::default()).await;
                return;
            };
            if !constant_time_eq(req.token.as_bytes(), self.token.as_bytes()) {
                tracing::warn!("Rejected sudo askpass request with invalid token");
                let _ = write_response(&mut write, AskpassResponse::default()).await;
                return;
            }

            // Go `watchConn`: the prompt is cancelled when the helper goes
            // away (its command was killed), the server closes, or it times out.
            let ctx = self.base.child();
            let ask = self.ask_user(&ctx, &req.prompt);
            tokio::pin!(ask);
            let mut probe = [0u8; 1];
            let answer = tokio::select! {
                a = &mut ask => a,
                _ = reader.read(&mut probe) => { ctx.cancel.cancel(); ask.await }
                _ = self.closed.cancelled() => { ctx.cancel.cancel(); ask.await }
                _ = tokio::time::sleep(ASKPASS_PROMPT_TIMEOUT) => { ctx.cancel.cancel(); ask.await }
            };
            let resp = match answer {
                Some(password) => AskpassResponse { ok: true, password },
                None => AskpassResponse::default(),
            };
            let _ = write_response(&mut write, resp).await;
        }

        /// Go `askUser`: `None` when no handler is available or the user
        /// declines/cancels (or the helper died).
        async fn ask_user(&self, ctx: &Context, prompt: &str) -> Option<String> {
            let handler = (self.handler)()?;
            self.prompt_arrivals.fetch_add(1, Ordering::SeqCst);
            let _permit = tokio::select! {
                p = self.prompt_sem.acquire() => p.ok()?,
                _ = ctx.cancelled() => return None,
            };
            let message = match prompt.trim() {
                "" => "sudo is requesting your password.".to_string(),
                m => m.to_string(),
            };
            let params = ElicitParams {
                message,
                requested_schema: Some(json!({
                    "type": "object",
                    "properties": {
                        "password": {"type": "string", "title": "Password", "format": "password"}
                    },
                    "required": ["password"]
                })),
                meta: Some(json!({"cagent/title": "sudo password"})),
                ..Default::default()
            };
            let result = handler(ctx.clone(), params).await.ok()?;
            if result.action != ElicitationAction::Accept {
                return None;
            }
            match result.content.get("password").and_then(|v| v.as_str()) {
                Some(pw) if !pw.is_empty() => Some(pw.to_string()),
                _ => None,
            }
        }
    }

    /// Go `writeAskpassResponse`. The password is the intended payload,
    /// sent over the private local socket.
    async fn write_response(
        w: &mut tokio::net::unix::OwnedWriteHalf,
        resp: AskpassResponse,
    ) -> std::io::Result<()> {
        let mut data = serde_json::to_vec(&resp)?;
        data.push(b'\n');
        tokio::time::timeout(IO_TIMEOUT, w.write_all(&data))
            .await
            .map_err(|_| std::io::Error::from(std::io::ErrorKind::TimedOut))?
    }
}

#[cfg(test)]
#[path = "askpass_tests.rs"]
mod tests;
