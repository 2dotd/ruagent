//! Port of `cmd/root/run_event_hooks.go`: the execution half of the
//! `--on-event` shell hooks. The parsing half (`OnEventHook`,
//! `parse_on_event_flags`) lives in [`super::run`] beside the flag surface it
//! validates (docs/port/cli.md).
//!
//! Go installs the hooks as an `app.Opt` on the interactive App's fan-out
//! (`withEventHooks` → `a.SubscribeWith`). The TUI is not ported, so the
//! runner's event loop is this port's fan-out stand-in: `runner::run` takes
//! an observer that calls [`EventHooks::dispatch`] for every event it sees.

use std::io::Write;
use std::process::{Command, Stdio};
use std::sync::Arc;

use ruagent_runtime::runtime::Event;
use ruagent_support::concurrent::Buffer;
use ruagent_support::shellpath::detect_shell;

use super::run::OnEventHook;

/// Go `maxHookOutput`: caps the diagnostic output kept for a failed hook.
/// Large enough to be useful, small enough that a chatty or runaway command
/// can't push unbounded data into the agent's heap.
pub const MAX_HOOK_OUTPUT: usize = 4 * 1024;

/// The configured `--on-event` hooks (the slice Go `withEventHooks`
/// captures). [`EventHooks::new`] mirrors Go's nil-for-empty `app.Opt`.
#[derive(Debug, Clone, Default)]
pub struct EventHooks {
    hooks: Vec<OnEventHook>,
}

impl EventHooks {
    /// Go `withEventHooks`: nil when no hooks are configured.
    pub fn new(hooks: Vec<OnEventHook>) -> Option<Self> {
        (!hooks.is_empty()).then_some(Self { hooks })
    }

    /// Go's match rule: `*` matches every event type, anything else must
    /// equal the event's wire `type` tag.
    pub fn matching<'a>(&'a self, kind: &'a str) -> impl Iterator<Item = &'a OnEventHook> + 'a {
        self.hooks
            .iter()
            .filter(move |h| h.event_type == "*" || h.event_type == kind)
    }

    /// Go `withEventHooks`'s subscriber body: serialize the event, then run
    /// each matching hook's command with the event JSON on stdin. Commands
    /// run asynchronously and their failures are logged but never block the
    /// event bus.
    pub fn dispatch(&self, event: &Event) {
        // Go: json.Marshal(ev); a marshal failure drops the event silently.
        let Ok(data) = serde_json::to_vec(event) else {
            return;
        };
        // Go unmarshals the JSON into `struct{ Type string }` to read the
        // tag; `Event::kind` is that tag directly.
        let payload = Arc::new(data);
        for hook in self.matching(event.kind()) {
            let command = hook.command.clone();
            let payload = Arc::clone(&payload);
            // Go: `go runEventHook(h.command, data)` — detached from the
            // run; the process may exit without waiting for it.
            std::thread::spawn(move || run_event_hook(&command, &payload));
        }
    }
}

/// Go `runEventHook`: runs one hook command with the event JSON on stdin.
pub fn run_event_hook(command: &str, payload: &[u8]) {
    // Hooks are detached from the app context on purpose: a hook still
    // flushing the last event when the user exits should be allowed to
    // finish. Each invocation receives a single event on stdin, processes
    // it, and exits; the spawning thread ends with the subprocess.
    let (shell, args_prefix) = detect_shell();
    let mut cmd = Command::new(&shell);
    cmd.args(&args_prefix);
    cmd.arg(command);
    cmd.stdin(Stdio::piped());
    cmd.stdout(Stdio::piped());
    cmd.stderr(Stdio::piped());
    let mut child = match cmd.spawn() {
        Ok(child) => child,
        Err(err) => {
            warn_failure(command, &err, "");
            return;
        }
    };

    // Go's exec.Cmd copies Stdin/Stdout/Stderr on separate goroutines while
    // Run waits; helper threads mirror that so a full pipe cannot deadlock
    // the child (or the run that spawned the hook).
    let out = Arc::new(BoundedWriter::default());
    let payload = payload.to_vec();
    let stdin = child.stdin.take();
    let stdin_task = std::thread::spawn(move || {
        if let Some(mut pipe) = stdin {
            let _ = pipe.write_all(&payload);
            let _ = pipe.flush();
        }
    });
    let mut drains = Vec::new();
    if let Some(pipe) = child.stdout.take() {
        drains.push(drain_pipe(pipe, Arc::clone(&out)));
    }
    if let Some(pipe) = child.stderr.take() {
        drains.push(drain_pipe(pipe, Arc::clone(&out)));
    }

    // Go's Run reports the first error among the copies and the exit status.
    let mut failure = match child.wait() {
        Ok(status) if !status.success() => Some(std::io::Error::other(format!(
            "exit status {}",
            status
                .code()
                .map(|c| c.to_string())
                .unwrap_or_else(|| "signal".to_string())
        ))),
        Ok(_) => None,
        Err(err) => Some(err),
    };
    let _ = stdin_task.join();
    for drain in drains {
        if failure.is_none() {
            failure = drain.join().ok().and_then(|r| r.err());
        }
    }
    if let Some(err) = failure {
        warn_failure(command, &err, out.string().trim());
    }
}

/// Go `slog.Warn("on-event hook failed", ...)`.
fn warn_failure(command: &str, err: &std::io::Error, output: &str) {
    tracing::warn!(command, error = %err, output, "on-event hook failed");
}

/// Copies a pipe into the bounded writer until EOF, like `exec.Cmd`'s copy
/// goroutines. Returns the read error, if any (Go surfaces it via `Run`).
fn drain_pipe<R: std::io::Read + Send + 'static>(
    mut pipe: R,
    out: Arc<BoundedWriter>,
) -> std::thread::JoinHandle<std::io::Result<()>> {
    std::thread::spawn(move || {
        let mut chunk = [0u8; 4096];
        loop {
            match pipe.read(&mut chunk) {
                Ok(0) => return Ok(()),
                Ok(n) => {
                    out.write(&chunk[..n]);
                }
                Err(err) => return Err(err),
            }
        }
    })
}

/// Go `boundedWriter` (with [`concurrent::Buffer`] underneath): captures up
/// to [`MAX_HOOK_OUTPUT`] bytes and silently discards the rest.
///
/// `exec.Cmd` writes Stdout and Stderr from separate goroutines, so the
/// underlying buffer's lock is what makes this safe. The cap is enforced
/// softly, as in Go: between `len()` and the truncating write another
/// goroutine may slip in a chunk, so the buffer may overshoot the cap by at
/// most one write per concurrent stream (a few KB) — acceptable for
/// diagnostic output.
#[derive(Debug, Default)]
pub struct BoundedWriter {
    buf: Buffer,
}

impl BoundedWriter {
    /// Go `Write`: reports the full length (so a copy loop never errors)
    /// but retains at most [`MAX_HOOK_OUTPUT`] bytes in total.
    pub fn write(&self, p: &[u8]) -> usize {
        let remaining = MAX_HOOK_OUTPUT.saturating_sub(self.buf.len());
        if remaining > 0 {
            let end = p.len().min(remaining);
            self.buf.write(&p[..end]);
        }
        p.len()
    }

    /// Go `String`.
    pub fn string(&self) -> String {
        self.buf.string()
    }
}

#[cfg(test)]
mod tests;
