//! Port of `cmd/root/program_resume.go`: the per-invocation resume reporter
//! that persists the open tabs of an interactive run as a
//! `programresume::Instance` and advertises it to the terminal via OSC 7577,
//! so the terminal can later re-run `run --resume-instance <id>`.
//!
//! UI callbacks only snapshot state; persistence and stdout writes happen on
//! a worker thread. Go's goroutines/`time.AfterFunc` map to std threads and
//! condvar timers; async session-store reads block on the captured Tokio
//! handle from those threads.
//!
//! Deviations: the session store has no metadata-only read
//! (`ResumeMetadataStore`), so whole sessions are loaded; the TUI has no
//! suspend/resume (`tea.ResumeMsg`), so `resumed` is only wired, never fired.

use std::collections::HashMap;
use std::io::{IsTerminal, Write};
use std::path::Path;
use std::sync::{Arc, Condvar, Mutex, Weak};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use ruagent_core::Context;
use ruagent_runtime::session::store::is_not_found;
use ruagent_support::programresume::{self as pr, Instance, InstanceStore, Tab};
use ruagent_tui::tui::{ProgramResumeSnapshot, ResumeHookFn, ResumeUpdateFn, TuiOption};

use super::flags::{
    session_db_path, RuntimeConfig, CAGENT_ENV_DEFAULT_MODEL, CAGENT_ENV_MODELS_GATEWAY,
    ENV_DEFAULT_MODEL, ENV_MODELS_GATEWAY,
};
use super::resume_preflight::{
    resolve_resume_workspace, session_permissions_hash, verify_resume_agent_file,
};
use super::run::RunExecFlags;
use super::sandbox::RunFlagSet;
use super::{Changed, ENV_DATA_DIR};

const DEFAULT_RESUME_THROTTLE: Duration = Duration::from_secs(1);
const DEFAULT_RESUME_REFRESH: Duration = Duration::from_secs(12 * 60 * 60);
const DEFAULT_RESUME_DELETE_TIMEOUT: Duration = Duration::from_millis(100);
const DEFAULT_RESUME_CLOSE_TIMEOUT: Duration = Duration::from_secs(2);

/// Go `resumeTokenKey`: the validated OSC 7577 token handed over by the
/// terminal (root `Execute`).
#[derive(Clone)]
pub(crate) struct ResumeToken(pub String);

/// Go `resumeTTYCheck`.
pub(super) fn resume_tty_check() -> bool {
    std::io::stdin().is_terminal() && std::io::stdout().is_terminal()
}

/// Go `buildResumeCommand`.
pub(super) fn build_resume_command(
    executable: &str,
    abs_data_dir: &str,
    explicit_data_dir: bool,
    instance_id: &str,
) -> Vec<String> {
    let mut cmd = vec![executable.to_string()];
    if explicit_data_dir {
        cmd.extend(["--data-dir".to_string(), abs_data_dir.to_string()]);
    }
    cmd.extend([
        "run".to_string(),
        "--resume-instance".to_string(),
        instance_id.to_string(),
    ]);
    cmd
}

/// Go `dataDirExplicitlyConfigured`.
pub(super) fn data_dir_explicitly_configured(changed: &Changed<'_>) -> bool {
    changed.get("data_dir") || !super::env(ENV_DATA_DIR).is_empty()
}

/// Go `changedFlagsAllowed`: every changed flag (local or inherited) is in
/// `allowed` (long names).
fn changed_flags_allowed(changed: &Changed<'_>, allowed: &[&str]) -> bool {
    RunFlagSet::new(changed.0)
        .changed_longs()
        .iter()
        .all(|name| allowed.contains(&name.as_str()))
}

/// Go `resumeFlagsSupported`.
pub(super) fn resume_flags_supported(changed: &Changed<'_>) -> bool {
    changed_flags_allowed(
        changed,
        &[
            "config-dir",
            "data-dir",
            "session",
            "session-db",
            "resume-instance",
        ],
    )
}

/// Go `resumeInstanceFlagsSupported`.
pub(super) fn resume_instance_flags_supported(changed: &Changed<'_>) -> bool {
    changed_flags_allowed(changed, &["resume-instance", "data-dir"])
}

/// Go `resumeEnvironmentChangesTarget`: a model or gateway env override
/// changes what a re-run would talk to, so it cannot be reproduced.
pub(super) fn resume_environment_changes_target(rc: &RuntimeConfig) -> bool {
    let Ok(env) = rc.env_provider() else {
        return true;
    };
    [
        ENV_MODELS_GATEWAY,
        CAGENT_ENV_MODELS_GATEWAY,
        ENV_DEFAULT_MODEL,
        CAGENT_ENV_DEFAULT_MODEL,
    ]
    .iter()
    .any(|name| env.get(name).is_some_and(|v| !v.is_empty()))
}

/// Go `sameResumeDirectory`: both exist, are directories, and are the same file.
pub(super) fn same_resume_directory(a: &str, b: &str) -> bool {
    use std::os::unix::fs::MetadataExt;
    match (std::fs::metadata(a), std::fs::metadata(b)) {
        (Ok(l), Ok(r)) => l.is_dir() && r.is_dir() && l.dev() == r.dev() && l.ino() == r.ino(),
        _ => false,
    }
}

/// Go `resolveResumeAgent`: only a plain local regular file (not a builtin,
/// OCI/URL reference or alias) can be re-run; returns its absolute and
/// canonical paths.
pub(super) fn resolve_resume_agent(arg: &str) -> Option<(String, String)> {
    use ruagent_configload::config::{references::is_oci_reference, source::is_url_reference};
    if arg.is_empty()
        || ruagent_configload::config::sources::builtin_agent_names()
            .iter()
            .any(|n| n == arg)
        || is_oci_reference(arg)
        || is_url_reference(arg)
    {
        return None;
    }
    let user_cfg = crate::userconfig::load().ok()?;
    if user_cfg.get_alias(arg).is_some() {
        return None;
    }
    let abs = std::path::absolute(arg).ok()?;
    if !std::fs::metadata(&abs).ok()?.is_file() {
        return None;
    }
    let canonical = std::fs::canonicalize(&abs).ok()?;
    if !canonical.is_absolute() {
        return None;
    }
    Some((
        abs.to_string_lossy().into_owned(),
        canonical.to_string_lossy().into_owned(),
    ))
}

/// Go `ensureResumeConfigDir`.
fn ensure_resume_config_dir(config_dir: &str) -> Result<(), String> {
    if config_dir.is_empty() {
        return Err("resume config directory is empty".into());
    }
    match std::fs::metadata(config_dir) {
        Ok(m) if m.is_dir() => return Ok(()),
        Ok(_) => return Err("resume config directory is not a directory".into()),
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => return Err(e.to_string()),
        Err(_) => {}
    }
    match std::fs::symlink_metadata(config_dir) {
        Ok(_) => return Err("resume config directory is unavailable".into()),
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => return Err(e.to_string()),
        Err(_) => {}
    }
    create_private_dir(config_dir).map_err(|e| e.to_string())?;
    match std::fs::metadata(config_dir) {
        Ok(m) if m.is_dir() => Ok(()),
        _ => Err("resume config directory is unavailable".into()),
    }
}

fn create_private_dir(dir: &str) -> std::io::Result<()> {
    use std::os::unix::fs::DirBuilderExt;
    std::fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(dir)
}

fn unix_now() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs() as i64)
}

fn pid() -> i32 {
    std::process::id() as i32
}

/// Go `snapshotKey`.
fn snapshot_key(command: &[String], instance_id: &str, snapshot: &ProgramResumeSnapshot) -> String {
    let mut b = String::new();
    b.push_str(&command.join("\x00"));
    b.push('\x00');
    b.push_str(instance_id);
    b.push('\x00');
    b.push_str(&snapshot.active_index.to_string());
    for tab in &snapshot.tabs {
        b.push('\x01');
        b.push_str(&tab.session_id);
        b.push('\x00');
        b.push_str(&tab.working_dir);
        b.push('\x00');
        b.push_str(tab.safety.as_str());
        b.push('\x00');
        // Go writePermissionsKey.
        if let Some(p) = &tab.permissions {
            for list in [&p.allow, &p.ask, &p.deny] {
                b.push('\x02');
                for item in list {
                    b.push_str(item);
                    b.push('\x03');
                }
            }
        }
        b.push('\x00');
        b.push(if tab.pending { '1' } else { '0' });
    }
    b
}

/// Go `time.AfterFunc` with an early `Stop`.
struct Timer(Arc<(Mutex<bool>, Condvar)>);

impl Timer {
    fn after(delay: Duration, f: impl FnOnce() + Send + 'static) -> Self {
        let pair = Arc::new((Mutex::new(false), Condvar::new()));
        let thread_pair = Arc::clone(&pair);
        std::thread::spawn(move || {
            let (lock, cv) = &*thread_pair;
            let guard = lock.lock().unwrap();
            let (guard, _) = cv
                .wait_timeout_while(guard, delay, |stopped| !*stopped)
                .unwrap();
            if !*guard {
                drop(guard);
                f();
            }
        });
        Self(pair)
    }

    fn stop(&self) {
        let (lock, cv) = &*self.0;
        *lock.lock().unwrap() = true;
        cv.notify_all();
    }
}

/// Go `sync.WaitGroup` with a bounded wait.
#[derive(Default)]
struct WaitGroup {
    count: Mutex<usize>,
    cv: Condvar,
}

impl WaitGroup {
    fn add(&self) {
        *self.count.lock().unwrap() += 1;
    }
    fn done(&self) {
        let mut c = self.count.lock().unwrap();
        *c = c.saturating_sub(1);
        if *c == 0 {
            self.cv.notify_all();
        }
    }
    /// True when the count reached zero within `timeout`.
    fn wait_timeout(&self, timeout: Duration) -> bool {
        let c = self.count.lock().unwrap();
        let (c, _) = self.cv.wait_timeout_while(c, timeout, |c| *c > 0).unwrap();
        *c == 0
    }
}

/// Go `resumeLookup`.
#[derive(Clone, Default)]
struct ResumeLookup {
    key: String,
    snapshot: ProgramResumeSnapshot,
    generation: u64,
    force: bool,
    refresh: bool,
    invalidate: bool,
    final_clear: bool,
}

/// In-memory coordination fields (Go `mu`); never held across I/O.
#[derive(Default)]
struct State {
    store: Option<Arc<InstanceStore>>,
    last: String,
    last_state_json: String,
    last_saved_at: Option<Instant>,
    last_snapshot: Option<ProgramResumeSnapshot>,
    has_persisted_state: bool,
    has_terminal_report: bool,
    pinned_cwds: HashMap<String, String>,
    last_check: Option<Instant>,
    last_checked_key: String,
    force: bool,
    current: String,
    generation: u64,
    checking: bool,
    cleared: bool,
    closing: bool,
    closed: bool,
    wanted: Option<ResumeLookup>,
    retry_timer: Option<Timer>,
    refresh_timer: Option<Timer>,
    stop_ctx_cancel: Option<tokio::task::AbortHandle>,
}

impl State {
    fn stop_retry_timer(&mut self) {
        if let Some(t) = self.retry_timer.take() {
            t.stop();
        }
    }
    fn stop_refresh_timer(&mut self) {
        if let Some(t) = self.refresh_timer.take() {
            t.stop();
        }
    }
}

/// Persistence/stdout serialization (Go `ioMu` + the fields it guards).
struct IoState {
    out: Box<dyn Write + Send>,
    pruned: bool,
}

/// Go `resumeReporter`.
pub(crate) struct ResumeReporter {
    ctx: Context,
    handle: tokio::runtime::Handle,
    me: Weak<ResumeReporter>,
    token: String,
    instance_id: String,
    command: Vec<String>,
    agent: String,
    agent_canonical: String,
    config_dir: String,
    data_dir: String,
    session_db: String,
    throttle_window: Duration,
    delete_timeout: Duration,
    close_timeout: Duration,
    // Lock order: io before mu, never the reverse.
    io: Mutex<IoState>,
    wg: WaitGroup,
    mu: Mutex<State>,
}

/// Construction parameters of a [`ResumeReporter`].
pub(super) struct ReporterParams {
    pub ctx: Context,
    pub handle: tokio::runtime::Handle,
    pub token: String,
    pub instance_id: String,
    pub command: Vec<String>,
    pub agent: String,
    pub agent_canonical: String,
    pub config_dir: String,
    pub data_dir: String,
    pub session_db: String,
    pub store: Option<Arc<InstanceStore>>,
    pub has_persisted_state: bool,
    pub has_terminal_report: bool,
    pub pinned_cwds: HashMap<String, String>,
}

impl ResumeReporter {
    pub(super) fn new(p: ReporterParams) -> Arc<Self> {
        Arc::new_cyclic(|me| Self {
            ctx: p.ctx,
            handle: p.handle,
            me: me.clone(),
            token: p.token,
            instance_id: p.instance_id,
            command: p.command,
            agent: p.agent,
            agent_canonical: p.agent_canonical,
            config_dir: p.config_dir,
            data_dir: p.data_dir,
            session_db: p.session_db,
            throttle_window: DEFAULT_RESUME_THROTTLE,
            delete_timeout: DEFAULT_RESUME_DELETE_TIMEOUT,
            close_timeout: DEFAULT_RESUME_CLOSE_TIMEOUT,
            io: Mutex::new(IoState {
                out: Box::new(std::io::stdout()),
                pruned: false,
            }),
            wg: WaitGroup::default(),
            mu: Mutex::new(State {
                store: p.store,
                has_persisted_state: p.has_persisted_state,
                has_terminal_report: p.has_terminal_report,
                pinned_cwds: p.pinned_cwds,
                ..Default::default()
            }),
        })
    }

    fn arc(&self) -> Arc<Self> {
        self.me.upgrade().expect("reporter alive while in use")
    }

    /// The TUI option wiring this reporter (Go `tui.WithProgramResume`).
    /// `report` false keeps only intentional-exit cleanup.
    pub(super) fn tui_option(&self, report: bool) -> TuiOption {
        let clear: ResumeHookFn = {
            let r = self.arc();
            Arc::new(move || r.clear())
        };
        if !report {
            return ruagent_tui::tui::with_program_resume(None, Some(clear), None);
        }
        let update: ResumeUpdateFn = {
            let r = self.arc();
            Arc::new(move |s| r.update(s))
        };
        let resumed: ResumeHookFn = {
            let r = self.arc();
            Arc::new(move || r.resumed())
        };
        ruagent_tui::tui::with_program_resume(Some(update), Some(clear), Some(resumed))
    }

    /// Go `openStore`.
    pub(super) fn open_store(&self) -> Result<(), String> {
        let _io = self.io.lock().unwrap();
        if self.mu.lock().unwrap().store.is_some() {
            return Ok(());
        }
        if std::fs::symlink_metadata(&self.data_dir)
            .is_err_and(|e| e.kind() == std::io::ErrorKind::NotFound)
        {
            let _ = create_private_dir(&self.data_dir);
        }
        let store = InstanceStore::open(&self.data_dir).map_err(|e| format!("{e:#}"))?;
        ensure_resume_config_dir(&self.config_dir)?;
        self.mu.lock().unwrap().store = Some(Arc::new(store));
        Ok(())
    }

    /// Go `closeStore`.
    pub(super) fn close_store(&self) {
        let (store, cleared, timeout) = {
            let mut st = self.mu.lock().unwrap();
            if st.closing || st.closed {
                return;
            }
            st.closing = true;
            st.stop_retry_timer();
            st.stop_refresh_timer();
            if let Some(h) = st.stop_ctx_cancel.take() {
                h.abort();
            }
            (st.store.clone(), st.cleared, self.close_timeout)
        };

        let timed_out = !self.wg.wait_timeout(timeout);

        {
            let mut st = self.mu.lock().unwrap();
            st.closed = true;
            st.generation += 1;
            st.wanted = None;
        }

        if timed_out {
            // Stalled I/O: don't block shutdown; delete asynchronously on an
            // intentional exit and leave the store open so in-flight I/O
            // never races its close.
            if cleared {
                if let Some(store) = store {
                    let id = self.instance_id.clone();
                    std::thread::spawn(move || {
                        let _ = store.delete(&id);
                    });
                }
            }
            return;
        }

        let _io = self.io.lock().unwrap();
        self.mu.lock().unwrap().store = None;
    }

    /// Go `update`: snapshots UI-owned state and hands persistence to the worker.
    fn update(&self, snapshot: ProgramResumeSnapshot) {
        let mut st = self.mu.lock().unwrap();
        if self.ctx.is_cancelled() || st.closing || st.closed || st.cleared {
            return;
        }
        let n = snapshot.tabs.len() as isize;
        if n == 0 || snapshot.active_index < 0 || snapshot.active_index >= n {
            self.queue_invalidation_locked(&mut st);
            return;
        }
        let active = &snapshot.tabs[snapshot.active_index as usize];
        if active.pending || active.session_id.is_empty() || active.store.is_none() {
            self.queue_invalidation_locked(&mut st);
            return;
        }
        let key = snapshot_key(&self.command, &self.instance_id, &snapshot);
        st.last_snapshot = Some(snapshot.clone());
        if key != st.current {
            st.current = key.clone();
            st.generation += 1;
            st.wanted = None;
        }
        let mut job = ResumeLookup {
            key,
            snapshot,
            generation: st.generation,
            force: st.force,
            ..Default::default()
        };
        st.force = false;
        if st.checking {
            // Coalesce into one trailing recheck.
            if let Some(w) = &st.wanted {
                if !w.invalidate && w.key == job.key && w.generation == job.generation {
                    job.force = job.force || w.force;
                }
            }
            st.wanted = Some(job);
            return;
        }
        self.start_worker_locked(&mut st, job);
    }

    fn queue_invalidation_locked(&self, st: &mut State) {
        st.stop_retry_timer();
        st.stop_refresh_timer();
        st.last_snapshot = None;
        st.current.clear();
        st.last_checked_key.clear();
        st.generation += 1;
        st.wanted = None;
        if !st.has_persisted_state && !st.has_terminal_report && !st.checking {
            return;
        }
        let job = ResumeLookup {
            generation: st.generation,
            invalidate: true,
            ..Default::default()
        };
        if st.checking {
            st.wanted = Some(job);
            return;
        }
        self.start_worker_locked(st, job);
    }

    fn stop_timers(&self) {
        let mut st = self.mu.lock().unwrap();
        st.stop_retry_timer();
        st.stop_refresh_timer();
    }

    /// Go `ensureCtxCancelStopLocked` (`context.AfterFunc(ctx, stopTimers)`).
    fn ensure_ctx_cancel_stop_locked(&self, st: &mut State) {
        if st.stop_ctx_cancel.is_some() {
            return;
        }
        let ctx = self.ctx.clone();
        let me = self.me.clone();
        let task = self.handle.spawn(async move {
            ctx.cancelled().await;
            if let Some(r) = me.upgrade() {
                r.stop_timers();
            }
        });
        st.stop_ctx_cancel = Some(task.abort_handle());
    }

    fn schedule_refresh_locked(&self, st: &mut State) {
        st.stop_refresh_timer();
        if self.ctx.is_cancelled()
            || st.closing
            || st.closed
            || st.cleared
            || !st.has_persisted_state
            || st.last_snapshot.is_none()
            || st.current.is_empty()
        {
            return;
        }
        self.ensure_ctx_cancel_stop_locked(st);
        let delay = st.last_saved_at.map_or(DEFAULT_RESUME_REFRESH, |saved| {
            DEFAULT_RESUME_REFRESH
                .saturating_sub(saved.elapsed())
                .max(Duration::from_millis(1))
        });
        let gen = st.generation;
        let r = self.arc();
        st.refresh_timer = Some(Timer::after(delay, move || {
            let mut st = r.mu.lock().unwrap();
            st.refresh_timer = None;
            if r.ctx.is_cancelled()
                || st.closing
                || st.closed
                || st.cleared
                || !st.has_persisted_state
                || st.generation != gen
            {
                return;
            }
            let Some(snapshot) = st.last_snapshot.clone() else {
                return;
            };
            let job = ResumeLookup {
                key: st.current.clone(),
                snapshot,
                generation: st.generation,
                refresh: true,
                ..Default::default()
            };
            if st.checking {
                if st.wanted.is_none() {
                    st.wanted = Some(job);
                }
                return;
            }
            r.start_worker_locked(&mut st, job);
        }));
    }

    fn rearm_refresh_for_generation(&self, generation: u64) {
        let mut st = self.mu.lock().unwrap();
        if !self.ctx.is_cancelled()
            && !st.closing
            && !st.closed
            && !st.cleared
            && st.has_persisted_state
            && st.generation == generation
        {
            self.schedule_refresh_locked(&mut st);
        }
    }

    fn schedule_throttle_retry_locked(&self, st: &mut State, job: ResumeLookup, delay: Duration) {
        if st.closing || st.closed {
            return;
        }
        let gen = job.generation;
        st.wanted = Some(job);
        self.ensure_ctx_cancel_stop_locked(st);
        st.stop_retry_timer();
        let r = self.arc();
        st.retry_timer = Some(Timer::after(delay, move || {
            let mut st = r.mu.lock().unwrap();
            st.retry_timer = None;
            if r.ctx.is_cancelled()
                || st.closing
                || st.closed
                || st.cleared
                || st.checking
                || st.wanted.as_ref().is_none_or(|w| w.generation != gen)
            {
                return;
            }
            let next = st.wanted.take().expect("checked above");
            r.start_worker_locked(&mut st, next);
        }));
    }

    /// Shared throttle gate of Go `startWorkerLocked` / `runWorker`: `Err`
    /// hands back a job that must wait `delay`.
    fn admit_locked(
        &self,
        st: &mut State,
        job: ResumeLookup,
    ) -> Result<ResumeLookup, (ResumeLookup, Duration)> {
        if job.invalidate {
            st.stop_retry_timer();
            return Ok(job);
        }
        if job.key == st.last_checked_key && !job.force && !job.refresh {
            let elapsed = st.last_check.map_or(Duration::MAX, |t| t.elapsed());
            if elapsed < self.throttle_window {
                return Err((job, self.throttle_window - elapsed));
            }
        }
        st.stop_retry_timer();
        st.last_check = Some(Instant::now());
        st.last_checked_key = job.key.clone();
        Ok(job)
    }

    fn start_worker_locked(&self, st: &mut State, job: ResumeLookup) {
        if st.closing || st.closed {
            return;
        }
        let job = match self.admit_locked(st, job) {
            Ok(job) => job,
            Err((job, delay)) => {
                self.schedule_throttle_retry_locked(st, job, delay);
                return;
            }
        };
        st.checking = true;
        self.wg.add();
        let r = self.arc();
        std::thread::spawn(move || r.run_worker(job));
    }

    fn run_worker(&self, mut job: ResumeLookup) {
        loop {
            self.execute_job(&job);

            let mut st = self.mu.lock().unwrap();
            let stop = match &st.wanted {
                None => true,
                Some(w) => {
                    st.closed
                        || (!w.final_clear && (self.ctx.is_cancelled() || st.closing || st.cleared))
                }
            };
            if stop {
                st.checking = false;
                break;
            }
            let next = st.wanted.take().expect("checked above");
            match self.admit_locked(&mut st, next) {
                Ok(next) => job = next,
                Err((next, delay)) => {
                    st.checking = false;
                    self.schedule_throttle_retry_locked(&mut st, next, delay);
                    break;
                }
            }
        }
        self.wg.done();
    }

    fn execute_job(&self, job: &ResumeLookup) {
        if job.invalidate {
            self.execute_invalidation(job);
        } else {
            self.execute_report(job);
        }
    }

    fn execute_invalidation(&self, job: &ResumeLookup) {
        let mut io = self.io.lock().unwrap();
        let (store, need_delete, need_clear) = {
            let st = self.mu.lock().unwrap();
            if st.closed
                || (!job.final_clear
                    && (self.ctx.is_cancelled() || st.cleared || st.generation != job.generation))
            {
                return;
            }
            (
                st.store.clone(),
                st.has_persisted_state || job.final_clear,
                !self.ctx.is_cancelled() && st.has_terminal_report,
            )
        };
        self.perform_clear_io(&mut io, store.as_deref(), need_delete, need_clear);
    }

    /// Go `resolveSnapshotTabs`: the persisted identity of every tab, checked
    /// against the UI snapshot; returns tabs, active ID and its canonical dir.
    fn resolve_snapshot_tabs(
        &self,
        snapshot: &ProgramResumeSnapshot,
    ) -> Result<(Vec<Tab>, String, String), String> {
        verify_resume_agent_file(&self.agent, &self.agent_canonical)?;
        let invalid = || "invalid argument".to_string();
        let mut tabs = Vec::new();
        let mut active_id = String::new();
        let mut active_canonical = String::new();
        let mut seen = std::collections::HashSet::new();
        for (i, tab) in snapshot.tabs.iter().enumerate() {
            let is_active = i as isize == snapshot.active_index;
            let Some(store) = tab.store.as_ref().filter(|_| !tab.session_id.is_empty()) else {
                if is_active {
                    return Err(invalid());
                }
                continue;
            };
            let stored = match self.handle.block_on(store.get_session(&tab.session_id)) {
                Ok(s) => s,
                // Fresh, unpersisted background tab: omit until persisted.
                Err(e) if is_not_found(&e) && !is_active => continue,
                Err(e) => return Err(e.to_string()),
            };
            if stored.id != tab.session_id {
                return Err(invalid());
            }
            let stored_perm_hash = session_permissions_hash(stored.permissions.as_ref());
            if !tab.pending
                && (stored.working_dir != tab.working_dir
                    || stored.get_safety_policy() != tab.safety
                    || stored_perm_hash != session_permissions_hash(tab.permissions.as_ref()))
            {
                return Err(invalid());
            }
            let (dir, canonical) = self.handle.block_on(resolve_resume_workspace(&stored))?;
            if !seen.insert(stored.id.clone()) {
                return Err(invalid());
            }
            if is_active {
                active_id = stored.id.clone();
                active_canonical = canonical.clone();
            }
            tabs.push(Tab {
                session_id: stored.id.clone(),
                working_dir: dir,
                canonical,
                safety: stored.get_safety_policy().as_str().to_string(),
                permissions_hash: stored_perm_hash,
            });
        }
        if active_id.is_empty() || active_canonical.is_empty() {
            return Err(invalid());
        }
        Ok((tabs, active_id, active_canonical))
    }

    fn execute_report(&self, job: &ResumeLookup) {
        let resolved = self.resolve_snapshot_tabs(&job.snapshot);

        let mut io = self.io.lock().unwrap();

        let st = self.mu.lock().unwrap();
        if self.ctx.is_cancelled()
            || st.closed
            || st.cleared
            || st.current != job.key
            || st.generation != job.generation
        {
            return;
        }
        let resolved = resolved.and_then(|(tabs, active_id, active_canonical)| {
            let repinned = tabs.iter().any(|tab| {
                let pin_key = format!("{}\x00{}", tab.session_id, tab.working_dir);
                st.pinned_cwds
                    .get(&pin_key)
                    .is_some_and(|pinned| &tab.canonical != pinned)
            });
            if repinned {
                Err("invalid argument".to_string())
            } else {
                Ok((tabs, active_id, active_canonical))
            }
        });
        let store = st.store.clone();
        let need_delete = st.has_persisted_state;
        let need_clear = st.has_terminal_report;
        let Ok((tabs, active_id, active_canonical)) = resolved else {
            drop(st);
            self.perform_clear_io(&mut io, store.as_deref(), need_delete, need_clear);
            return;
        };
        let state = Instance {
            version: pr::version(),
            agent: self.agent.clone(),
            agent_canonical: self.agent_canonical.clone(),
            config_dir: self.config_dir.clone(),
            data_dir: self.data_dir.clone(),
            session_db: self.session_db.clone(),
            tabs: tabs.clone(),
            active: active_id,
        };
        let Ok(state_json) = serde_json::to_string(&state) else {
            drop(st);
            self.perform_clear_io(&mut io, store.as_deref(), need_delete, need_clear);
            return;
        };
        let unchanged = state_json == st.last_state_json && !job.force && !st.last.is_empty();
        let last_saved_at = st.last_saved_at;
        drop(st);

        let Some(store) = store else {
            self.perform_clear_io(&mut io, None, false, need_clear);
            return;
        };
        if !job.refresh
            && unchanged
            && last_saved_at.is_some_and(|t| t.elapsed() < DEFAULT_RESUME_REFRESH)
            && store.exists(&self.instance_id)
        {
            self.rearm_refresh_for_generation(job.generation);
            return;
        }
        if !io.pruned {
            io.pruned = true;
            store.prune(
                SystemTime::now(),
                pr::STALE_INSTANCE_MAX_AGE,
                &self.instance_id,
            );
        }
        {
            let st = self.mu.lock().unwrap();
            if self.ctx.is_cancelled() || st.closed || st.cleared || st.generation != job.generation
            {
                return;
            }
        }
        if store.save(&self.instance_id, &state).is_err() {
            if !self.ctx.is_cancelled() {
                self.perform_clear_io(&mut io, Some(&store), need_delete, need_clear);
            }
            return;
        }

        {
            let mut st = self.mu.lock().unwrap();
            if st.cleared {
                st.has_persisted_state = false;
                st.last_state_json.clear();
                st.last_saved_at = None;
                drop(st);
                let _ = store.delete(&self.instance_id);
                return;
            }
            st.has_persisted_state = true;
            st.last_state_json = state_json;
            st.last_saved_at = Some(Instant::now());
            if self.ctx.is_cancelled() || st.closed || st.generation != job.generation {
                return;
            }
            if unchanged {
                self.schedule_refresh_locked(&mut st);
                return;
            }
        }

        let report = pr::report(
            &self.token,
            pid(),
            unix_now(),
            &self.command,
            &active_canonical,
        );
        let written = !report.is_empty()
            && io.out.write_all(report.as_bytes()).is_ok()
            && io.out.flush().is_ok();
        if !written {
            if !self.ctx.is_cancelled() {
                self.perform_clear_io(&mut io, Some(&store), true, need_clear);
            }
            return;
        }

        let mut st = self.mu.lock().unwrap();
        st.has_terminal_report = true;
        st.last = job.key.clone();
        for tab in &tabs {
            st.pinned_cwds.insert(
                format!("{}\x00{}", tab.session_id, tab.working_dir),
                tab.canonical.clone(),
            );
        }
        self.schedule_refresh_locked(&mut st);
    }

    /// Go `resumed`: the program continued after a suspend; force a report.
    fn resumed(&self) {
        let mut st = self.mu.lock().unwrap();
        st.force = true;
        st.generation += 1;
    }

    /// Go `clear`: intentional exit. Deletes the saved instance within a
    /// short bound independent of stdout, and hands the OSC clear to the worker.
    fn clear(&self) {
        let mut st = self.mu.lock().unwrap();
        if self.ctx.is_cancelled() || st.closing || st.closed || st.cleared {
            return;
        }
        st.cleared = true;
        st.generation += 1;
        st.current.clear();
        st.last_snapshot = None;
        st.wanted = None;
        st.stop_retry_timer();
        st.stop_refresh_timer();
        let store = st.store.clone();
        let need_immediate_delete = store.is_some() && (st.has_persisted_state || st.checking);
        if st.has_persisted_state || st.has_terminal_report || st.checking {
            let job = ResumeLookup {
                generation: st.generation,
                invalidate: true,
                final_clear: true,
                ..Default::default()
            };
            if st.checking {
                st.wanted = Some(job);
            } else {
                self.start_worker_locked(&mut st, job);
            }
        }
        let Some(store) = store.filter(|_| need_immediate_delete) else {
            return;
        };
        self.wg.add();
        drop(st);

        let (tx, rx) = std::sync::mpsc::channel::<()>();
        let r = self.arc();
        std::thread::spawn(move || {
            r.delete_instance(&store);
            r.wg.done();
            let _ = tx.send(());
        });
        let _ = rx.recv_timeout(self.delete_timeout);
    }

    /// Go `deleteInstanceAsync` body.
    fn delete_instance(&self, store: &InstanceStore) {
        let ok = match store.delete(&self.instance_id) {
            Ok(()) => true,
            Err(e) => e
                .downcast_ref::<std::io::Error>()
                .is_some_and(|e| e.kind() == std::io::ErrorKind::NotFound),
        };
        if ok {
            let mut st = self.mu.lock().unwrap();
            st.has_persisted_state = false;
            st.last_state_json.clear();
            st.last_saved_at = None;
        }
    }

    /// Go `performClearIO`; caller holds the io lock.
    fn perform_clear_io(
        &self,
        io: &mut IoState,
        store: Option<&InstanceStore>,
        need_delete: bool,
        need_clear: bool,
    ) {
        if need_delete {
            if let Some(store) = store {
                let _ = store.delete(&self.instance_id);
            }
        }
        if need_clear {
            let _ = io
                .out
                .write_all(pr::clear(&self.token, pid(), unix_now()).as_bytes());
            let _ = io.out.flush();
        }
        let mut st = self.mu.lock().unwrap();
        if need_delete && store.is_some() {
            st.stop_refresh_timer();
            st.has_persisted_state = false;
            st.last_state_json.clear();
            st.last_saved_at = None;
        }
        if need_clear {
            st.has_terminal_report = false;
            st.last.clear();
        }
    }
}

/// Go `(*runExecFlags).withProgramResume`: a reporter when this invocation
/// can be reproduced by `--resume-instance`. Prompts, attachments, env
/// overrides and unsupported flags deliberately disable reporting.
pub(super) fn with_program_resume(
    ctx: &Context,
    handle: &tokio::runtime::Handle,
    f: &RunExecFlags,
    changed: &Changed<'_>,
    rc: &RuntimeConfig,
    args: &[String],
    use_tui: bool,
) -> Option<Arc<ResumeReporter>> {
    let token = ctx.value::<ResumeToken>()?.0.clone();
    if !pr::valid_token(&token) || !use_tui || !resume_tty_check() || args.len() != 1 {
        return None;
    }
    let worktree = changed.get("worktree") || !f.worktree.is_empty();
    if f.lean
        || f.sandbox
        || f.cloud
        || !f.remote.is_empty()
        || !f.record.is_empty()
        || !f.fake.is_empty()
        || f.dry_run
        || f.tour
        || f.exit_after_response
        || f.session_read_only
        || worktree
        || !f.worktree_pr.is_empty()
    {
        return None;
    }
    if !resume_flags_supported(changed) || resume_environment_changes_target(rc) {
        return None;
    }
    let (agent, agent_canonical) = resolve_resume_agent(&args[0])?;
    let executable = std::env::current_exe().ok()?;
    if !executable.is_absolute() {
        return None;
    }
    let db =
        ruagent_support::path::expand_home_dir(&session_db_path(&f.session_db).to_string_lossy())
            .ok()?;
    let abs = |p: &Path| {
        std::path::absolute(p)
            .ok()
            .map(|p| p.to_string_lossy().into_owned())
    };
    let session_db = abs(Path::new(&db))?;
    let config_dir = abs(&ruagent_support::paths::get_config_dir())?;
    let data_dir = abs(&ruagent_support::paths::get_data_dir())?;
    let instance_id = pr::new_instance_id().ok()?;
    let command = build_resume_command(
        &executable.to_string_lossy(),
        &data_dir,
        data_dir_explicitly_configured(changed),
        &instance_id,
    );
    Some(ResumeReporter::new(ReporterParams {
        ctx: ctx.clone(),
        handle: handle.clone(),
        token,
        instance_id,
        command,
        agent,
        agent_canonical,
        config_dir,
        data_dir,
        session_db,
        store: None,
        has_persisted_state: false,
        has_terminal_report: false,
        pinned_cwds: HashMap::new(),
    }))
}
