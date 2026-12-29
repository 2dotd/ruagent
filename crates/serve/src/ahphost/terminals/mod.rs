//! Port of `pkg/ahphost/terminals/terminals.go`: shells the host runs for
//! its clients, each behind a terminal channel, listed on the root channel.
//!
//! Deviations (ledger in `docs/port/serve-ahphost.md`):
//! - Go type-asserts hub channels (`ch.(*terminal)`); the hub's `Channel`
//!   trait has no downcast, so [`Registry`] maps a channel's address back
//!   to its terminal.
//! - Go's `exec.CommandContext` ties a shell to the server's context; the
//!   port's command context carries no cancellation (protocol seam S-3),
//!   so shells end through `OnClose` (`close_terminals`) instead.
//! - Go's `kill` also closes the shell's output so the pump ends even when
//!   something the shell left running holds the pty. A blocked read can
//!   not be interrupted from another thread here; `kill` stops the shell's
//!   whole process group instead (the pty shell leads its own session).
//! - The pty is `ruagent_support::pty` (creack/pty's subset); the reducer
//!   is [`reduce`] until the `reduce/` slice lands.

mod actions;
pub mod reduce;

#[cfg(test)]
mod terminals_test;

use std::collections::HashMap;
use std::io::{self, Read, Write};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicI64, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, SyncSender};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, Weak};
use std::time::Duration;

use ruagent_support::{pty, shellpath};

use crate::ahphost::protocol::{
    errorf, invalid_params, Channel, Error, Follower, Hub, HubError, ReduceOutcome, Server, Tx,
};
use crate::ahphost::types::{
    ActionType, CreateTerminalParams, DisposeTerminalParams, RootTerminalsChangedAction,
    SnapshotState, StateAction, TerminalClaim, TerminalClearedAction, TerminalDataAction,
    TerminalExitedAction, TerminalInfo, TerminalLifecycleState, TerminalLifecycleStatus,
    TerminalRunningLifecycleState, TerminalState, ERROR_CODE_ALREADY_EXISTS,
    ERROR_CODE_INTERNAL_ERROR, ERROR_CODE_NOT_FOUND, ROOT_RESOURCE_URI, URI,
};
use crate::ahphost::wire;

use actions::valid_size;

const TERMINAL_SCHEME: &str = "ahp-terminal:";

/// Bounds the output a terminal keeps. Past it, the terminal is cleared
/// down to its latest `KEPT_OUTPUT` bytes: its state stays small and adding
/// output to it cheap.
const MAX_OUTPUT: usize = 1 << 20;
const KEPT_OUTPUT: usize = 64 << 10;

/// Bounds input waiting for a shell; past it input is dropped.
const MAX_TYPED_BYTES: i64 = 1 << 20;

/// Go `FolderPolicy`: says where shells may start.
pub trait FolderPolicy: Send + Sync {
    fn check(&self, dir: &str) -> Result<(), Error>;
}

/// Go `Sessions`: the sessions terminals may be claimed for.
pub trait Sessions: Send + Sync {
    /// The session a chat belongs to.
    fn chat_session(&self, chat: &URI) -> Option<URI>;
    /// Runs `f` with each session disposed of.
    fn on_session_disposed(&self, f: Box<dyn Fn(URI) + Send + Sync>);
}

/// Go `Terminals`.
pub struct Terminals {
    hub: Arc<Hub>,
    working_dir: String,
    trust: Arc<dyn FolderPolicy>,
    sessions: Arc<dyn Sessions>,
    registry: Arc<Registry>,
    terminals: Mutex<HashMap<URI, Arc<Terminal>>>,
}

impl Terminals {
    /// Go `New`: starts shells in `working_dir` unless told otherwise. A
    /// session's terminals go with it.
    pub fn new(
        hub: Arc<Hub>,
        working_dir: impl Into<String>,
        trust: Arc<dyn FolderPolicy>,
        sessions: Arc<dyn Sessions>,
    ) -> Arc<Self> {
        let m = Arc::new(Self {
            hub,
            working_dir: working_dir.into(),
            trust,
            sessions: sessions.clone(),
            registry: Arc::default(),
            terminals: Mutex::default(),
        });
        let weak = Arc::downgrade(&m);
        sessions.on_session_disposed(Box::new(move |session| {
            if let Some(m) = weak.upgrade() {
                m.dispose_session_terminals(&session);
            }
        }));
        m
    }

    /// Go `Register`.
    pub fn register(self: &Arc<Self>, s: &Server) {
        let m = self.clone();
        s.handle_command("createTerminal", move |ctx, p: CreateTerminalParams| {
            let m = m.clone();
            async move { m.create_terminal(ctx.client_id(), p) }
        });
        let m = self.clone();
        s.handle_command("disposeTerminal", move |_ctx, p: DisposeTerminalParams| {
            let m = m.clone();
            async move { m.dispose_terminal(&p.channel) }
        });
        self.register_actions(s);
        let m = Arc::downgrade(self);
        s.on_close(move || {
            if let Some(m) = m.upgrade() {
                m.close_terminals();
            }
        });
    }

    /// Go `createTerminal`: starts a shell. Like a session, it runs only in
    /// a trusted folder once workspace trust is enabled.
    fn create_terminal(&self, caller: &str, p: CreateTerminalParams) -> Result<(), Error> {
        if !p.channel.starts_with(TERMINAL_SCHEME) || p.channel.len() == TERMINAL_SCHEME.len() {
            return Err(invalid_params(format!(
                "terminal URIs use the {TERMINAL_SCHEME} scheme"
            )));
        }
        self.check_claim(caller, &p.claim)?;
        let dir = match &p.cwd {
            Some(cwd) => wire::local_dir(cwd)
                .map_err(|e| invalid_params(format!("cwd: {e}")))?
                .to_string_lossy()
                .into_owned(),
            None => self.working_dir.clone(),
        };
        self.trust.check(&dir)?;
        // Each dimension the client leaves out is the usual one.
        let cols = p.cols.filter(|&n| n != 0).unwrap_or(80);
        let rows = p.rows.filter(|&n| n != 0).unwrap_or(24);
        if !valid_size(cols) || !valid_size(rows) {
            return Err(invalid_params("invalid size"));
        }
        let title = p
            .name
            .filter(|n| !n.is_empty())
            .unwrap_or_else(|| "Terminal".to_string());
        let mut state = TerminalState {
            title,
            cwd: Some(wire::file_uri(&dir)),
            cols: Some(cols),
            rows: Some(rows),
            content: Vec::new(),
            lifecycle: TerminalLifecycleState::Running(TerminalRunningLifecycleState {
                status: TerminalLifecycleStatus::Running,
            }),
            claim: p.claim,
            ..Default::default()
        };

        let shell = start(&dir, cols, rows)
            .map_err(|e| errorf(ERROR_CODE_INTERNAL_ERROR, format!("start shell: {e}")))?;
        state.is_pty = Some(shell.resize.is_some());
        let t = Terminal::new(p.channel, state, shell, self.registry.clone());

        // Registered before the catalogue lists it: clients may type at once.
        let added = self.hub.r#do(|tx| {
            tx.add(t.uri.clone(), t.clone() as Arc<dyn Channel>)?;
            self.lock_terminals().insert(t.uri.clone(), t.clone());
            publish_catalogue(tx, &self.registry);
            Ok::<(), HubError>(())
        });
        if let Err(err) = added {
            t.abandon();
            return Err(match err {
                HubError::ChannelExists => errorf(
                    ERROR_CODE_ALREADY_EXISTS,
                    format!("{} already exists", t.uri),
                ),
                other => errorf(ERROR_CODE_INTERNAL_ERROR, other.to_string()),
            });
        }
        let hub = self.hub.clone();
        let pumped = t.clone();
        std::thread::spawn(move || pump(&hub, &pumped));
        let fed = t.clone();
        std::thread::spawn(move || fed.feed());
        Ok(())
    }

    /// Go `disposeTerminal`.
    fn dispose_terminal(&self, uri: &URI) -> Result<(), Error> {
        let Some(t) = self.lock_terminals().remove(uri) else {
            return Err(errorf(ERROR_CODE_NOT_FOUND, format!("no terminal {uri}")));
        };
        t.kill();
        self.hub.r#do(|tx| {
            tx.remove(uri);
            publish_catalogue(tx, &self.registry);
        });
        Ok(())
    }

    /// Go `disposeSessionTerminals`: disposes the terminals a session holds.
    fn dispose_session_terminals(&self, session: &URI) {
        let claimed: Vec<URI> = self.hub.r#do(|tx| {
            tx.channels()
                .into_iter()
                .filter(|(_, ch)| {
                    self.registry.terminal_of(ch.as_ref()).is_some_and(|t| {
                        matches!(&t.lock_state().claim, TerminalClaim::Session(c) if &c.session == session)
                    })
                })
                .map(|(uri, _)| uri)
                .collect()
        });
        for uri in claimed {
            let _ = self.dispose_terminal(&uri);
        }
    }

    /// Go `checkClaim`: accepts a claim for the client itself, or for a chat
    /// of an existing session.
    fn check_claim(&self, client_id: &str, claim: &TerminalClaim) -> Result<(), Error> {
        match claim {
            TerminalClaim::Client(c) => {
                if c.client_id != client_id {
                    return Err(invalid_params("a client claims terminals only for itself"));
                }
            }
            TerminalClaim::Session(c) => {
                if self.sessions.chat_session(&c.chat).as_ref() != Some(&c.session) {
                    return Err(invalid_params(format!(
                        "no chat {} in session {}",
                        c.chat, c.session
                    )));
                }
            }
            TerminalClaim::Null => return Err(invalid_params("unknown claim")),
        }
        Ok(())
    }

    fn terminal(&self, uri: &URI) -> Option<Arc<Terminal>> {
        self.lock_terminals().get(uri).cloned()
    }

    /// Go `closeTerminals`: kills every shell, at shutdown.
    fn close_terminals(&self) {
        let terminals = std::mem::take(&mut *self.lock_terminals());
        for t in terminals.into_values() {
            t.kill();
            t.wait_exited();
        }
    }

    fn lock_terminals(&self) -> MutexGuard<'_, HashMap<URI, Arc<Terminal>>> {
        self.terminals.lock().unwrap_or_else(|e| e.into_inner())
    }
}

type Resize = Box<dyn Fn(i64, i64) -> io::Result<()> + Send + Sync>;

/// A started shell: its input reaches the shell, its output comes from
/// it; they are the same pty where there is one. `resize` is None without
/// a pty.
struct Shell {
    child: Child,
    /// The child leads its own process group (pty session).
    group: bool,
    input: Box<dyn Write + Send>,
    output: Box<dyn Read + Send>,
    resize: Option<Resize>,
}

/// Go `terminal`: a shell the host runs for its clients.
pub(super) struct Terminal {
    uri: URI,
    state: Mutex<TerminalState>,
    child: Mutex<Child>,
    pid: u32,
    group: bool,
    input: Mutex<Option<Box<dyn Write + Send>>>,
    output: Mutex<Option<Box<dyn Read + Send>>>,
    resize: Option<Resize>,
    exited: (Mutex<bool>, Condvar),
    /// Input waiting for the shell, written in order by `feed` so a shell
    /// that does not read never blocks the client's connection.
    typed_tx: SyncSender<Vec<u8>>,
    typed_rx: Mutex<Option<Receiver<Vec<u8>>>>,
    typed_bytes: AtomicI64,
    /// The output the terminal's state holds (Go: guarded by the hub lock,
    /// which every access here also holds).
    kept: Mutex<Retention>,
    registry: Arc<Registry>,
}

impl Terminal {
    fn new(uri: URI, state: TerminalState, shell: Shell, registry: Arc<Registry>) -> Arc<Self> {
        let (typed_tx, typed_rx) = mpsc::sync_channel(256);
        let t = Arc::new(Self {
            uri,
            state: Mutex::new(state),
            pid: shell.child.id(),
            child: Mutex::new(shell.child),
            group: shell.group,
            input: Mutex::new(Some(shell.input)),
            output: Mutex::new(Some(shell.output)),
            resize: shell.resize,
            exited: (Mutex::new(false), Condvar::new()),
            typed_tx,
            typed_rx: Mutex::new(Some(typed_rx)),
            typed_bytes: AtomicI64::new(0),
            kept: Mutex::default(),
            registry: registry.clone(),
        });
        registry.insert(&t);
        t
    }

    fn lock_state(&self) -> MutexGuard<'_, TerminalState> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn lock_kept(&self) -> MutexGuard<'_, Retention> {
        self.kept.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Go `typeIn`: queues data for the shell, unless too much already waits.
    fn type_in(&self, data: Vec<u8>) -> bool {
        let n = data.len() as i64;
        if self.typed_bytes.fetch_add(n, Ordering::AcqRel) + n > MAX_TYPED_BYTES {
            self.typed_bytes.fetch_sub(n, Ordering::AcqRel);
            return false;
        }
        if self.typed_tx.try_send(data).is_err() {
            self.typed_bytes.fetch_sub(n, Ordering::AcqRel);
            return false;
        }
        true
    }

    /// Go `feed`: writes the typed input to the shell until it exits.
    fn feed(&self) {
        let rx = self
            .typed_rx
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take();
        let input = self.input.lock().unwrap_or_else(|e| e.into_inner()).take();
        let (Some(rx), Some(mut input)) = (rx, input) else {
            return;
        };
        loop {
            match rx.recv_timeout(Duration::from_millis(20)) {
                Ok(data) => {
                    if let Err(e) = input.write_all(&data).and_then(|()| input.flush()) {
                        tracing::debug!(terminal = %self.uri, error = %e, "Terminal input lost");
                    }
                    self.typed_bytes
                        .fetch_sub(data.len() as i64, Ordering::AcqRel);
                }
                Err(RecvTimeoutError::Timeout) if !self.has_exited() => {}
                Err(_) => return,
            }
        }
    }

    fn has_exited(&self) -> bool {
        *self.exited.0.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn set_exited(&self) {
        *self.exited.0.lock().unwrap_or_else(|e| e.into_inner()) = true;
        self.exited.1.notify_all();
    }

    fn wait_exited(&self) {
        let mut done = self.exited.0.lock().unwrap_or_else(|e| e.into_inner());
        while !*done {
            done = self.exited.1.wait(done).unwrap_or_else(|e| e.into_inner());
        }
    }

    /// Go `abandon`: stops a shell no channel shows, and reaps it.
    fn abandon(&self) {
        self.kill();
        let _ = self.child.lock().unwrap_or_else(|e| e.into_inner()).wait();
    }

    /// Go `kill`: stops the shell, and what it left running in its group.
    fn kill(&self) {
        if self.group {
            let _ = pty::kill_group(self.pid);
        }
        let _ = self.child.lock().unwrap_or_else(|e| e.into_inner()).kill();
        // Go closes the input: a shell between reads sees end of input.
        drop(self.input.lock().unwrap_or_else(|e| e.into_inner()).take());
    }

    /// Reaps the shell once its output ended: Go `cmd.Wait` +
    /// `ProcessState.ExitCode` (-1 when a signal ended it).
    fn wait_exit_code(&self) -> Option<i64> {
        loop {
            let status = self
                .child
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .try_wait();
            match status {
                Ok(Some(status)) => return Some(status.code().map_or(-1, i64::from)),
                Ok(None) => std::thread::sleep(Duration::from_millis(10)),
                Err(_) => return None,
            }
        }
    }
}

impl Drop for Terminal {
    fn drop(&mut self) {
        self.registry.remove(self as *const Terminal as usize);
    }
}

impl Channel for Terminal {
    fn snapshot(&self) -> SnapshotState {
        SnapshotState::TerminalState(self.lock_state().clone())
    }

    fn reduce(&self, action: &StateAction) -> ReduceOutcome {
        reduce::apply_action_to_terminal(&mut self.lock_state(), action)
    }

    fn follower(&self) -> Option<&dyn Follower> {
        Some(self)
    }
}

impl Follower for Terminal {
    /// Go `Applied`: keeps the root's catalogue in step with what it lists.
    fn applied(&self, tx: &mut Tx<'_>, action: &StateAction) {
        match action {
            StateAction::TerminalTitleChanged(_)
            | StateAction::TerminalClaimed(_)
            | StateAction::TerminalExited(_) => publish_catalogue(tx, &self.registry),
            StateAction::TerminalData(a) => self.lock_kept().record(&a.data),
            StateAction::TerminalCleared(_) => *self.lock_kept() = Retention::default(),
            _ => {}
        }
    }
}

/// Maps a hub channel back to its terminal (Go's `ch.(*terminal)`), by
/// the address of the channel's state.
#[derive(Default)]
pub(super) struct Registry {
    all: Mutex<HashMap<usize, Weak<Terminal>>>,
}

impl Registry {
    fn lock(&self) -> MutexGuard<'_, HashMap<usize, Weak<Terminal>>> {
        self.all.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn insert(&self, t: &Arc<Terminal>) {
        self.lock()
            .insert(Arc::as_ptr(t) as usize, Arc::downgrade(t));
    }

    fn remove(&self, addr: usize) {
        self.lock().remove(&addr);
    }

    pub(super) fn terminal_of(&self, ch: &dyn Channel) -> Option<Arc<Terminal>> {
        let addr = ch as *const dyn Channel as *const () as usize;
        let weak = self.lock().get(&addr).cloned();
        // Upgraded outside the lock: dropping the last reference re-enters
        // the registry.
        weak.and_then(|w| w.upgrade())
    }
}

/// Whether `ch` is `t`'s channel: once disposed of, a terminal's URI may
/// name another terminal.
fn is_channel_of(ch: Option<Arc<dyn Channel>>, t: &Arc<Terminal>) -> bool {
    ch.is_some_and(|ch| Arc::as_ptr(&ch) as *const () == Arc::as_ptr(t) as *const ())
}

/// Go `start`: runs the user's shell in dir, on a pty where the platform
/// has one.
fn start(dir: &str, cols: i64, rows: i64) -> io::Result<Shell> {
    let (program, args) = shell_command();
    let mut cmd = Command::new(&program);
    cmd.args(&args)
        .current_dir(dir)
        .env("TERM", "xterm-256color");
    // Validated sizes fit a u16.
    match pty::start_with_size(&mut cmd, cols as u16, rows as u16) {
        Ok((child, master)) => {
            let input = master.try_clone()?;
            let resizer = master.try_clone()?;
            return Ok(Shell {
                child,
                group: true,
                input: Box::new(input),
                output: Box::new(master),
                resize: Some(Box::new(move |cols, rows| {
                    pty::set_size(&resizer, cols as u16, rows as u16)
                })),
            });
        }
        Err(e) if e.kind() != io::ErrorKind::Unsupported => return Err(e),
        Err(_) => {}
    }
    // No pty: plain pipes, output and errors interleaved. The reader ends
    // once the shell, and whatever it left running, closes its ends.
    let mut child = Command::new(&program)
        .args(&args)
        .current_dir(dir)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()?;
    let (Some(input), Some(stdout), Some(stderr)) =
        (child.stdin.take(), child.stdout.take(), child.stderr.take())
    else {
        let _ = child.kill();
        return Err(io::Error::other("shell stdio not piped"));
    };
    Ok(Shell {
        child,
        group: false,
        input: Box::new(input),
        output: Box::new(Interleaved::new(vec![
            Box::new(stdout) as Box<dyn Read + Send>,
            Box::new(stderr),
        ])),
        resize: None,
    })
}

/// Output and errors read as one stream (Go: one pipe for both). Ends once
/// every source ended.
struct Interleaved {
    rx: Receiver<Vec<u8>>,
    pending: Vec<u8>,
}

impl Interleaved {
    fn new(sources: Vec<Box<dyn Read + Send>>) -> Self {
        let (tx, rx) = mpsc::channel();
        for mut source in sources {
            let tx = tx.clone();
            std::thread::spawn(move || {
                let mut buf = [0u8; 32 << 10];
                while let Ok(n) = source.read(&mut buf) {
                    if n == 0 || tx.send(buf[..n].to_vec()).is_err() {
                        return;
                    }
                }
            });
        }
        Self {
            rx,
            pending: Vec::new(),
        }
    }
}

impl Read for Interleaved {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if self.pending.is_empty() {
            match self.rx.recv() {
                Ok(chunk) => self.pending = chunk,
                Err(_) => return Ok(0),
            }
        }
        let n = buf.len().min(self.pending.len());
        buf[..n].copy_from_slice(&self.pending[..n]);
        self.pending.drain(..n);
        Ok(n)
    }
}

/// Go `pump`: publishes the shell's output, then its exit.
fn pump(hub: &Hub, t: &Arc<Terminal>) {
    if let Some(mut output) = t.output.lock().unwrap_or_else(|e| e.into_inner()).take() {
        let mut buf = vec![0u8; 32 << 10];
        let mut carry: Vec<u8> = Vec::new();
        loop {
            let n = match output.read(&mut buf) {
                Ok(0) => break,
                Ok(n) => n,
                Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                Err(_) => break,
            };
            carry.extend_from_slice(&buf[..n]);
            // A chunk may end inside a UTF-8 sequence: keep it for the next.
            let whole = wire::trim_partial_rune(&carry).len();
            if whole > 0 {
                let text = to_valid_utf8(&carry[..whole]);
                carry.drain(..whole);
                publish_output(hub, t, &text);
            }
        }
    }
    let exit_code = t.wait_exit_code();
    t.set_exited();
    let exited = StateAction::TerminalExited(TerminalExitedAction {
        r#type: ActionType::TerminalExited,
        exit_code,
    });
    hub.r#do(|tx| {
        if is_channel_of(tx.channel(&t.uri), t) {
            tx.dispatch(t.uri.clone(), exited);
        }
    });
}

/// Go `strings.ToValidUTF8(s, "\uFFFD")`: each run of invalid bytes
/// becomes one replacement character.
fn to_valid_utf8(data: &[u8]) -> String {
    let mut out = String::with_capacity(data.len());
    let mut in_invalid = false;
    for chunk in data.utf8_chunks() {
        if !chunk.valid().is_empty() {
            out.push_str(chunk.valid());
            in_invalid = false;
        }
        if !chunk.invalid().is_empty() && !in_invalid {
            out.push(char::REPLACEMENT_CHARACTER);
            in_invalid = true;
        }
    }
    out
}

/// Go `retention`: tracks the output a terminal's state holds since it
/// was last cleared, by whichever client or the host.
#[derive(Default)]
struct Retention {
    retained: usize,
    /// The latest output, at most 2*KEPT_OUTPUT bytes.
    recent: Vec<u8>,
}

impl Retention {
    fn record(&mut self, data: &str) {
        self.recent.extend_from_slice(data.as_bytes());
        if self.recent.len() > 2 * KEPT_OUTPUT {
            self.recent = self.recent[self.recent.len() - KEPT_OUTPUT..].to_vec();
        }
        self.retained += data.len();
    }

    /// Go `output`: the actions that publish data — the data, or, once the
    /// terminal would keep too much, a clear and the latest lines.
    fn output(&self, data: &str) -> Vec<StateAction> {
        if self.retained + data.len() <= MAX_OUTPUT {
            return vec![output_action(data.to_string())];
        }
        let mut all = self.recent.clone();
        all.extend_from_slice(data.as_bytes());
        let latest = latest_lines(&all, KEPT_OUTPUT);
        vec![
            StateAction::TerminalCleared(TerminalClearedAction {
                r#type: ActionType::TerminalCleared,
            }),
            // Cut at a character start, so the bytes stay valid UTF-8.
            output_action(String::from_utf8_lossy(latest).into_owned()),
        ]
    }
}

/// Go `publishOutput`: publishes what the shell printed, bounded by what
/// the terminal keeps.
fn publish_output(hub: &Hub, t: &Arc<Terminal>, data: &str) {
    hub.r#do(|tx| {
        if !is_channel_of(tx.channel(&t.uri), t) {
            return;
        }
        let actions = t.lock_kept().output(data);
        for action in actions {
            tx.dispatch(t.uri.clone(), action);
        }
    });
}

fn output_action(data: String) -> StateAction {
    StateAction::TerminalData(TerminalDataAction {
        r#type: ActionType::TerminalData,
        data,
    })
}

/// Go `latestLines`: the end of out, at most n bytes, from a line start,
/// or at least a character start.
fn latest_lines(out: &[u8], n: usize) -> &[u8] {
    let mut out = if out.len() > n {
        &out[out.len() - n..]
    } else {
        out
    };
    if let Some(i) = out.iter().position(|&b| b == b'\n') {
        return &out[i + 1..];
    }
    while let Some(&b) = out.first() {
        if b & 0xC0 != 0x80 {
            break;
        }
        out = &out[1..];
    }
    out
}

/// Go `publishCatalogue`: lists the terminals, as they are, on the root
/// channel.
fn publish_catalogue(tx: &mut Tx<'_>, registry: &Registry) {
    let mut infos: Vec<TerminalInfo> = tx
        .channels()
        .into_iter()
        .filter_map(|(uri, ch)| {
            let t = registry.terminal_of(ch.as_ref())?;
            let state = t.lock_state();
            Some(TerminalInfo {
                resource: uri,
                title: state.title.clone(),
                claim: state.claim.clone(),
                lifecycle: state.lifecycle.clone(),
            })
        })
        .collect();
    infos.sort_by(|a, b| a.resource.cmp(&b.resource));
    tx.dispatch(
        ROOT_RESOURCE_URI.to_string(),
        StateAction::RootTerminalsChanged(RootTerminalsChangedAction {
            r#type: ActionType::RootTerminalsChanged,
            terminals: infos,
        }),
    );
}

/// Go `shellCommand`: the user's interactive shell.
fn shell_command() -> (String, Vec<String>) {
    if cfg!(windows) {
        let (shell, _) = shellpath::detect_windows_shell();
        return (shell, Vec::new());
    }
    (shellpath::detect_unix_shell(), vec!["-l".to_string()])
}
