//! Port of `pkg/server/session_manager.go` — slice 1: the manager core,
//! event-log lifecycle, attach/detach, the delete chain and recall.
//! Slice 2a landed [`SessionManager::create_session`] and the working-dir
//! containment helpers; slice 2b lands [`SessionManager::fork_session`] and
//! the ordinal-translation helper; slice 2d-4 lands the title job
//! ([`SessionManager::start_auto_title`]). `RunSession` and the remaining
//! model/safety mutators land in later slices. The seams they need are
//! declared in [`crate::seams`].
//!
//! Deviations (docs/port/server.md §5):
//! - Go's unbuffered `streamChan` is approximated by a capacity-1 mpsc
//!   paired with a 0-permit semaphore (a rendezvous — a send completes
//!   only when a receiver is ready); see the event-plumbing line in §5 and
//!   [`send_stream_event`].
//! - Go's synchronous `sync.Mutex` guards split by usage: `sm.mux` and
//!   `modelSwitch` are held across async store I/O (Tokio mutexes), the
//!   short critical sections (`eventLogsMu`, `snapshotBoundary`, `titleMu`)
//!   stay std mutexes, and the `streaming` guard — which Go only ever
//!   acquires through TryLock — is an atomic flag ([`TryMutex`]) whose
//!   blocking `Lock` (external attachment holders only) yield-spins.
//! - `WaitReady` reports Go `ctx.Err()` as [`ruagent_core::Error::Cancelled`]
//!   (ruagent has no per-context error text).
//! - The recall pump's session Store calls clone the session for the update
//!   snapshot: std lock guards are not `Send`, and Go passes the live
//!   pointer only to read it.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex as StdMutex, Once, RwLock};
use std::time::Duration;

use ruagent_configload::config::{RuntimeConfig, Sources};
use ruagent_core::chat::MessageRole;
use ruagent_core::{Context, Error, Result};
use ruagent_runtime::runtime::event::AgentContext;
use ruagent_runtime::runtime::{Event, QueuedMessage};
use ruagent_runtime::session::branch;
use ruagent_runtime::session::store::Store;
use ruagent_runtime::session::title::{merge_title_state, normalize_title_source};
use ruagent_runtime::session::{
    Message, PermissionsConfig, SafetyPolicy, Session, SharedSession, TitleSource, TitleState,
};
use ruagent_runtime::sessiontitle::Generator;
use ruagent_runtime::team::Team;
use ruagent_support::paths;
use tokio::sync::Mutex as TokioMutex;
use tokio::sync::{mpsc, oneshot, Semaphore};
use tokio_util::sync::CancellationToken;
use tracing::warn;

use crate::api::{Message as ApiMessage, SessionsResponse};
use crate::eventlog::{EventLog, SeqEvent, DEFAULT_EVENT_LOG_CAPACITY};
use crate::idempotency::IdempotencyCache;
use crate::seams::{
    self, DEFAULT_COALESCE_WINDOW, CommandResolver, EventMerger, IdentityEventMerger,
    NoCommandResolver, NoTitlePlanner, RuntimeFactory, ServerRuntime, TeamLoader, TitleAttempt,
    TitlePlanner,
};
use crate::session_release::{RELEASE_STREAM_WAIT, await_stream_idle, release_runtime};
use crate::source_loader::SourceLoader;

/// Go sentinel errors (session_manager.go:1003-1008, 1252-1257, 955, 2469
/// and 2475). `ErrModelSwitchingNotSupported` rides here as
/// [`SessionError::ModelSwitchingNotSupported`].
#[derive(Debug, Clone, Eq, thiserror::Error)]
pub enum SessionError {
    /// Go `ErrSessionBusy`.
    #[error("session is already processing a request")]
    SessionBusy,
    /// Go `ErrAgentNotFound`.
    #[error("agent source not found")]
    AgentNotFound,
    /// Go `ErrAgentSourceUnavailable`.
    #[error("agent source unavailable")]
    AgentSourceUnavailable,
    /// Go `ErrSessionNotRunning`.
    #[error("session not found or not running")]
    SessionNotRunning,
    /// Go `ErrInvalidWorkingDir` (session_manager.go:955). The payload is
    /// the detail Go appends after the `invalid working directory: ` prefix.
    #[error("invalid working directory: {0}")]
    InvalidWorkingDir(String),
    /// Go `ErrForkOutOfRange` (session_manager.go:1007). The payload is the
    /// offending ordinal Go appends after the `: ` separator.
    #[error("fork user-message index out of range: {0}")]
    ForkOutOfRange(i64),
    /// Go `ErrForkInSubSession` (session_manager.go:1008). The payload is
    /// the ordinal Go appends via ` at ordinal %d`.
    #[error("fork user-message index falls inside a sub-session at ordinal {0}")]
    ForkInSubSession(i64),
    /// Go `ErrModelSwitchingNotSupported` (session_manager.go:2469).
    #[error("model switching not supported by this runtime")]
    ModelSwitchingNotSupported,
}

impl PartialEq for SessionError {
    fn eq(&self, other: &Self) -> bool {
        // Go `errors.Is` semantics: sentinel identity only, payload ignored.
        std::mem::discriminant(self) == std::mem::discriminant(other)
    }
}

fn err_session_not_running() -> Error {
    Error::Other(SessionError::SessionNotRunning.into())
}

/// Go `fmt.Errorf("%w: ...", ErrInvalidWorkingDir, detail)`: the detail
/// after Go's prefix rides as the [`SessionError::InvalidWorkingDir`]
/// payload, so `is_session_error` matches any invalid-working-dir failure.
fn err_invalid_working_dir(detail: impl Into<String>) -> Error {
    Error::Other(SessionError::InvalidWorkingDir(detail.into()).into())
}

/// Go `fmt.Errorf("%w: %d", ErrForkOutOfRange, ordinal)`
/// (session_manager.go:1068, 1090).
fn err_fork_out_of_range(ordinal: i64) -> Error {
    Error::Other(SessionError::ForkOutOfRange(ordinal).into())
}

/// Go `fmt.Errorf("%w at ordinal %d", ErrForkInSubSession, ordinal)`
/// (session_manager.go:1085).
fn err_fork_in_sub_session(ordinal: i64) -> Error {
    Error::Other(SessionError::ForkInSubSession(ordinal).into())
}

/// Go `filepath.Abs` (session_manager.go:884): an already-absolute path is
/// cleaned lexically and returned as-is; a relative path resolves against
/// the process cwd. Deviation: Go's `getwd` failure surfaces verbatim in the
/// wrapped error; ruagent wraps the `io::Error` at the call sites instead
/// (docs/port/server.md §5).
fn abs_path(path: &str) -> std::result::Result<PathBuf, std::io::Error> {
    let p = Path::new(path);
    if p.is_absolute() {
        Ok(paths::clean(p))
    } else {
        let cwd = std::env::current_dir()?;
        Ok(paths::clean(cwd.join(p)))
    }
}

/// Go `errors.Is(err, ErrSessionBusy/ErrAgentNotFound/…)` for the sentinels
/// above.
pub fn is_session_error(err: &Error, kind: SessionError) -> bool {
    match err {
        Error::Other(e) => e.downcast_ref::<SessionError>() == Some(&kind),
        _ => false,
    }
}

/// Go `concurrent.Map` (pkg/concurrent): a mutex-guarded map with
/// Load/Store/Delete/LoadOrStore/Range. `Range` iterates a snapshot so a
/// callback may re-enter the same map (Go's Range body does).
pub(crate) struct SyncMap<K, V> {
    map: StdMutex<HashMap<K, V>>,
}

impl<K, V> Default for SyncMap<K, V> {
    fn default() -> Self {
        Self {
            map: StdMutex::new(HashMap::new()),
        }
    }
}

impl<K: Send + Eq + std::hash::Hash + Clone, V: Send + Clone> SyncMap<K, V> {
    /// Go `Map.Load`. Lookups take any `Q` the key borrows as (Go's map is
    /// `map[string]V`, so callers pass `&str` against `String` keys).
    pub(crate) fn load<Q>(&self, k: &Q) -> Option<V>
    where
        K: std::borrow::Borrow<Q>,
        Q: ?Sized + std::hash::Hash + Eq,
    {
        self.map
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(k)
            .cloned()
    }
    /// Go `Map.Store`.
    pub(crate) fn store(&self, k: K, v: V) {
        self.map.lock().unwrap_or_else(|e| e.into_inner()).insert(k, v);
    }
    /// Go `Map.Delete`.
    pub(crate) fn delete<Q>(&self, k: &Q)
    where
        K: std::borrow::Borrow<Q>,
        Q: ?Sized + std::hash::Hash + Eq,
    {
        self.map.lock().unwrap_or_else(|e| e.into_inner()).remove(k);
    }
    /// Go `Map.LoadOrStore`: the existing value when present (`true`), else
    /// the stored one (`false`).
    #[allow(dead_code)] // consumed by slice 2 (RunSession / model switch)
    pub(crate) fn load_or_store(&self, k: K, v: V) -> (V, bool) {
        let mut map = self.map.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(existing) = map.get(&k) {
            return (existing.clone(), true);
        }
        map.insert(k.clone(), v.clone());
        (v, false)
    }
    /// Go `Map.Range`: stop when `f` returns false.
    pub(crate) fn range(&self, mut f: impl FnMut(&K, &V) -> bool) {
        let snapshot: Vec<(K, V)> = self
            .map
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .iter()
            .map(|(k, v)| (k.clone(), v.clone()))
            .collect();
        for (k, v) in snapshot {
            if !f(&k, &v) {
                break;
            }
        }
    }
}

/// Go `sync.Mutex` used exclusively through TryLock/Unlock for the streaming
/// guard: an atomic flag reproduces that exactly. Go's blocking `Lock` on
/// this mutex is only used by external stream holders
/// ([`RuntimeAttachment::lock`]), which yield-spin here instead of parking an
/// OS thread (documented deviation).
pub(crate) struct TryMutex {
    held: AtomicBool,
}

impl TryMutex {
    fn new() -> Self {
        Self {
            held: AtomicBool::new(false),
        }
    }
    /// Go `sync.Mutex.TryLock`.
    pub(crate) fn try_lock(&self) -> bool {
        !self.held.swap(true, Ordering::AcqRel)
    }
    /// Go `sync.Mutex.Lock` (yield-spin; see type docs).
    pub(crate) async fn lock(&self) {
        loop {
            if self.try_lock() {
                return;
            }
            tokio::task::yield_now().await;
        }
    }
    /// Go `sync.Mutex.Unlock`.
    pub(crate) fn unlock(&self) {
        self.held.store(false, Ordering::Release);
    }
}

/// Go `activeRuntimes` title-job state (`titleMu` + titleJobID/titleJobCancel/
/// titleJobInitial).
#[derive(Default)]
struct TitleJob {
    id: u64,
    cancel: Option<CancellationToken>,
    initial: bool,
}

/// Go `activeRuntimes` (session_manager.go:39).
pub(crate) struct ActiveRuntimes {
    /// Go `mcpApps`.
    #[allow(dead_code)] // consumed by RunSession (slice 2)
    pub(crate) mcp_apps: bool,
    pub(crate) runtime: Arc<dyn ServerRuntime>,
    /// Go `team`: the team the server built for this runtime (RunSession),
    /// stopped on deletion. None for attached runtimes: their embedder owns
    /// the team. `Arc` so the server-built team can be shared with the
    /// runtime and disposed by pointer on deletion (Go holds `*team.Team`).
    pub(crate) team: Option<Arc<Team>>,
    /// Go `done`: closed when the session is deleted/detached. None for
    /// sessions without lifetime tracking (server-owned).
    pub(crate) done: Option<CancellationToken>,
    /// Go `cancel`. StdMutex: Go mutates the bare field under modelSwitch;
    /// entries are Arc-shared, so the slot is guarded instead (critical
    /// sections never await — leaf in the lock order).
    pub(crate) cancel: StdMutex<Option<CancellationToken>>,
    /// Go `session`: the actual session object used by the runtime.
    /// StdMutex for the same reason as `cancel`.
    pub(crate) session: StdMutex<Option<SharedSession>>,
    /// Go `titleGen`: title generator (includes fallback models).
    pub(crate) title_gen: Option<Generator>,

    /// Go `snapshotBoundary`: separates idle snapshot ownership from live
    /// turn state.
    pub(crate) snapshot_boundary: StdMutex<()>,
    /// Go `streaming`: held while a RunStream is in progress; serialises
    /// concurrent requests.
    pub(crate) streaming: TryMutex,
    /// Go `modelSwitch`: serialises model changes with manager-owned session
    /// persistence. Held across async store I/O, hence a Tokio mutex.
    pub(crate) model_switch: TokioMutex<()>,
    /// Go `titleMu` + titleJobID/titleJobCancel/titleJobInitial.
    title_state: StdMutex<TitleJob>,
    /// Go `deleting`: set before deletion waits for an in-flight model
    /// transaction.
    pub(crate) deleting: AtomicBool,
    /// Go `closing`: set when the owning view detached; the entry stays
    /// registered until the stream releases streaming (see
    /// [`RuntimeAttachment::detach`]).
    pub(crate) closing: AtomicBool,
}

impl ActiveRuntimes {
    /// Go builds these as struct literals with zero values for the omitted
    /// fields; the constructor keeps the manager and test literals short.
    pub(crate) fn new(
        runtime: Arc<dyn ServerRuntime>,
        team: Option<Arc<Team>>,
        done: Option<CancellationToken>,
        cancel: Option<CancellationToken>,
        session: Option<SharedSession>,
    ) -> Arc<Self> {
        Arc::new(Self {
            mcp_apps: false,
            runtime,
            team,
            done,
            cancel: StdMutex::new(cancel),
            session: StdMutex::new(session),
            title_gen: None,
            snapshot_boundary: StdMutex::new(()),
            streaming: TryMutex::new(),
            model_switch: TokioMutex::new(()),
            title_state: StdMutex::new(TitleJob::default()),
            deleting: AtomicBool::new(false),
            closing: AtomicBool::new(false),
        })
    }

    /// Go reads/writes `rt.session` and `rt.cancel` as bare fields under
    /// modelSwitch; the Arc-shared entry keeps them in StdMutex slots.
    /// Go `rt.session` read: the live session handle once the runtime has
    /// one (set before the first persist; Go reuses it across requests).
    pub(crate) fn session_handle(&self) -> Option<SharedSession> {
        self.session
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    /// Go `rt.session = sess` (recall pump; RunSession in slice 2).
    pub(crate) fn set_session(&self, sess: SharedSession) {
        *self.session.lock().unwrap_or_else(|e| e.into_inner()) = Some(sess);
    }

    /// Go pointer identity `rt.session != sess` (updateActiveSession).
    pub(crate) fn session_is(&self, other: &SharedSession) -> bool {
        self.session
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .as_ref()
            .is_some_and(|s| Arc::ptr_eq(s, other))
    }

    /// Go `rt.cancel` read: the runtime's cancellation signal.
    pub(crate) fn cancel_token(&self) -> Option<CancellationToken> {
        self.cancel
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    /// Go `rt.cancel = cancel` (recall pump; RunSession in slice 2).
    pub(crate) fn set_cancel(&self, cancel: CancellationToken) {
        *self.cancel.lock().unwrap_or_else(|e| e.into_inner()) = Some(cancel);
    }

    /// Go `activeRuntimes.startTitleJob`.
    fn start_title_job(&self, parent_ctx: &Context, is_initial: bool) -> Option<(Context, u64)> {
        let mut st = self.title_state.lock().unwrap_or_else(|e| e.into_inner());
        if st.cancel.is_some() {
            return None;
        }
        st.id += 1;
        // Go: jobCtx, cancel := context.WithCancel(parentCtx)
        let job_ctx = parent_ctx.child();
        let cancel = job_ctx.cancel.clone();
        st.cancel = Some(cancel);
        st.initial = is_initial;
        Some((job_ctx, st.id))
    }

    /// Go `activeRuntimes.finishTitleJob`.
    fn finish_title_job(&self, job_id: u64) {
        let mut st = self.title_state.lock().unwrap_or_else(|e| e.into_inner());
        if st.id == job_id {
            st.cancel = None;
            st.initial = false;
        }
    }

    /// Go `activeRuntimes.cancelTitleJob`: the cancel fires outside the
    /// lock, like Go.
    fn cancel_title_job(&self) {
        let cancel = {
            let mut st = self.title_state.lock().unwrap_or_else(|e| e.into_inner());
            st.initial = false;
            st.cancel.take()
        };
        if let Some(cancel) = cancel {
            cancel.cancel();
        }
    }

    /// Go `activeRuntimes.hasInitialTitleJob`.
    #[allow(dead_code)] // RunSession (slice 2)
    fn has_initial_title_job(&self) -> bool {
        let st = self.title_state.lock().unwrap_or_else(|e| e.into_inner());
        st.cancel.is_some() && st.initial
    }
}

/// Go `EventSource` (session_manager.go:193): pushes session events to
/// `send` for the lifetime of `ctx`. The callback is invoked from request
/// tasks (e.g. an SSE handler), so it must be safe to call concurrently
/// across requests.
///
/// Deviation: Go's source is a blocking func run on its own goroutine; the
/// Rust source returns a future the pump task awaits (a blocking fn would
/// park a Tokio worker for the session's lifetime).
pub type EventSource =
    Arc<dyn Fn(Context, SendFn) -> futures::future::BoxFuture<'static, ()> + Send + Sync>;

/// Go's `send func(any)` argument (the event log's append).
pub type SendFn = Arc<dyn Fn(Event) + Send + Sync>;

/// Go `FollowUpInjector` (session_manager.go:199): delivers a follow-up or
/// idle recall message to the session's owner as if a user had submitted it,
/// starting a real turn.
pub type FollowUpInjector = Arc<dyn Fn(Context, String) + Send + Sync>;

/// Go `SessionManagerOpt` (session_manager.go:202).
pub type SessionManagerOpt = Box<dyn FnOnce(&mut SessionManager) + Send>;

/// Go `WithSessionWorkingDirRoot` (session_manager.go:211): confines the
/// working_dir accepted by CreateSession (POST /api/sessions) to `root`.
/// Empty (the default) keeps the API unrestricted. Consumed in slice 2.
pub fn with_session_working_dir_root(root: impl Into<String>) -> SessionManagerOpt {
    // Own the root before boxing: the opt must be 'static + Send.
    let root = root.into();
    Box::new(move |sm: &mut SessionManager| {
        sm.session_working_dir_root = root;
    })
}

/// Go `WithStreamCoalesceWindow` (session_manager.go:222): how long
/// streaming deltas are held back so consecutive ones can be sent as a
/// single SSE event. Zero or negative sends one event per delta. Defaults
/// to [`DEFAULT_COALESCE_WINDOW`] (Go `eventmerge.DefaultWindow`).
pub fn with_stream_coalesce_window(window: Duration) -> SessionManagerOpt {
    Box::new(move |sm: &mut SessionManager| {
        sm.stream_coalesce_window = window;
    })
}

/// Inject the [`CommandResolver`] used by `apply_agent_switch_commands`.
/// Go has no equivalent opt — it type-asserts the runtime for session
/// commands (not landed in ruagent) — so tests inject the fake through
/// this seam (docs/port/server.md §5).
pub fn with_command_resolver(resolver: Arc<dyn CommandResolver>) -> SessionManagerOpt {
    Box::new(move |sm: &mut SessionManager| {
        sm.command_resolver = Some(resolver);
    })
}

/// Inject the [`TitlePlanner`] behind Go's package-level
/// `sessiontitle.Prepare`. Go has no equivalent opt — the manager calls the
/// package function directly — so tests (and the future RunSession slice's
/// real generator wiring) inject through this seam (docs/port/server.md §5).
pub fn with_title_planner(planner: Arc<dyn TitlePlanner>) -> SessionManagerOpt {
    Box::new(move |sm: &mut SessionManager| {
        sm.title_planner = planner;
    })
}

/// Injects the team loader `runtimeForSession` uses (Go calls
/// `teamloader.LoadWithConfig` directly).
pub fn with_team_loader(loader: Arc<dyn TeamLoader>) -> SessionManagerOpt {
    Box::new(move |sm: &mut SessionManager| {
        sm.team_loader = Some(loader);
    })
}

/// Go `SessionManager.newRuntime` (test seam; nil → `runtime.New`).
pub fn with_runtime_factory(factory: Arc<dyn RuntimeFactory>) -> SessionManagerOpt {
    Box::new(move |sm: &mut SessionManager| {
        sm.new_runtime = Some(factory);
    })
}

/// Go `pumpedEventLog` (session_manager.go:278): couples an event log with
/// the pump that feeds it from a registered [`EventSource`]. `cancel` stops
/// the pump (registered sources) or closes the log (lazy logs); the log keeps
/// buffering events for the session's lifetime so reconnecting clients can
/// replay.
pub(crate) struct PumpedEventLog {
    pub(crate) log: Arc<EventLog<Event>>,
    pub(crate) cancel: Arc<dyn Fn() + Send + Sync>,
    /// Go `lazy`: marks a log created on demand by `ensure_event_log` — ring
    /// buffer only, no pump. [`SessionManager::register_event_source`] adopts
    /// such a log instead of clobbering it.
    pub(crate) lazy: bool,
}

/// SessionManager manages sessions for the HTTP API server and the --listen
/// control plane.
///
/// Go `SessionManager` (session_manager.go:102).
pub struct SessionManager {
    /// Go `SessionManager.mcpApps` (session_manager.go:103). Set by
    /// [`with_mcp_apps`](crate::mcp_apps::with_mcp_apps); read by `runAgent`
    /// (server.go:545, slice 2) to decide whether the first run opts in.
    #[allow(dead_code)] // consumed by runAgent (slice 2)
    pub(crate) mcp_apps: bool,
    pub(crate) runtime_sessions: SyncMap<String, Arc<ActiveRuntimes>>,
    pub(crate) deleted_sessions: SyncMap<String, Arc<ActiveRuntimes>>,
    pub(crate) event_logs: SyncMap<String, Arc<PumpedEventLog>>,
    session_store: Arc<dyn Store>,
    /// Go `Sources`: the wrapped (refreshing) sources. Consumed by
    /// runtimeForSession (slice 2).
    pub(crate) sources: Sources,

    run_config: RuntimeConfig,

    /// Go `sessionWorkingDirRoot` (see `with_session_working_dir_root`).
    session_working_dir_root: String,

    /// Go `newRuntime` (test seam): replaces the runtime constructor in
    /// runtimeForSession. Consumed in slice 2.
    pub(crate) new_runtime: Option<Arc<dyn RuntimeFactory>>,

    /// Go's package-level `teamloader.LoadWithConfig` behind
    /// `loadTeamWithConfig`; None fails the cold-path build closed.
    pub(crate) team_loader: Option<Arc<dyn TeamLoader>>,

    /// Go reaches `runtime.LookupSessionCommand` / `ResolveSessionCommand`
    /// through package functions that type-assert the runtime (the commands
    /// package is not landed in ruagent); this seam injects the resolver
    /// instead. Consumed by `apply_agent_switch_commands` (slice 2).
    #[allow(dead_code)]
    command_resolver: Option<Arc<dyn CommandResolver>>,

    /// Go `beforeRunModelSwitch`: test seam for the RunSession lock
    /// boundary (slice 2).
    #[allow(dead_code)]
    before_run_model_switch: Option<Arc<dyn Fn() + Send + Sync>>,

    /// Go `beforePersistActiveSession`: test seam for the persistence lock
    /// boundary.
    before_persist_active_session: Option<Arc<dyn Fn() + Send + Sync>>,

    #[allow(dead_code)] // refresh loop (slice 2+)
    refresh_interval: Duration,

    /// Go `streamCoalesceWindow`: merges streaming deltas served over HTTP;
    /// zero disables merging.
    pub(crate) stream_coalesce_window: Duration,

    /// Seam for Go's package-level `eventmerge.Coalesce` (not landed);
    /// identity passthrough until it is (see [`crate::seams`]).
    pub(crate) event_merger: Arc<dyn EventMerger>,

    /// Seam for Go's package-level `sessiontitle.Prepare` (not landed in
    /// ruagent's server-facing surface yet): the auto-title eligibility +
    /// generation decision point. Default reports no eligible title, exactly
    /// like Go's `Prepare` returning nil.
    title_planner: Arc<dyn TitlePlanner>,

    mux: TokioMutex<()>,

    /// Go `eventLogsMu`: serialises event-log lifecycle transitions
    /// (ensureEventLog, RegisterEventSource, dropEventLog) together with
    /// `deletedEventLogs`. Reads of `eventLogs` stay lock-free. Leaf lock:
    /// `mux` may be held when acquiring it, never the reverse.
    event_logs_mu: StdMutex<()>,

    /// Go `deletedEventLogs`: tombstones deleted session IDs so a stale
    /// elicitation-sink closure cannot lazily recreate an event log
    /// (#3584 review). Permanent: session IDs are never reused.
    deleted_event_logs: StdMutex<HashSet<String>>,

    /// Go `eventLogLastSeq`: remembers the last sequence number each
    /// session's detached event log reached, so a same-ID reattachment
    /// continues the numbering (#4909 review). Dropped with the session
    /// (dropEventLog).
    event_log_last_seq: StdMutex<HashMap<String, u64>>,

    /// Go `sessionReady` + `sessionReadyOnce`.
    session_ready: CancellationToken,
    session_ready_once: Once,

    /// Go `pendingSafetyDefaults` (see session_manager.go:176). Seeded by
    /// [`SessionManager::create_session`]; consumed by
    /// applyAuthorSafetyDefault (later slice); deletion clears it (slice 1).
    pending_safety_defaults: SyncMap<String, ()>,

    /// Go `followUpInjectors` (session_manager.go:178).
    pub(crate) follow_up_injectors: SyncMap<String, FollowUpInjector>,

    /// Go `followUpKeys` (session_manager.go:184): deduplicates follow-up
    /// requests per session by Idempotency-Key. Consumed by
    /// FollowUpSession (slice 2); deletion/detach clear it (slice 1).
    #[allow(dead_code)]
    follow_up_keys: SyncMap<String, Arc<IdempotencyCache>>,
}

/// Go `NewSessionManager` (session_manager.go:229).
///
/// Deviation: async — Go's `newSourceLoader` starts a goroutine, ruagent's
/// [`SourceLoader::new`] performs the initial load inline.
pub async fn new_session_manager(
    ctx: &Context,
    sources: Sources,
    session_store: Arc<dyn Store>,
    refresh_interval: Duration,
    run_config: RuntimeConfig,
    opts: Vec<SessionManagerOpt>,
) -> Arc<SessionManager> {
    // Go: loaders[name] = newSourceLoader(ctx, source, refreshInterval)
    let mut loaders: Sources = Sources::new();
    for (name, source) in sources {
        let loader = SourceLoader::new(ctx, source, refresh_interval).await;
        loaders.insert(name, loader);
    }

    let mut sm = SessionManager {
        mcp_apps: false,
        runtime_sessions: SyncMap::default(),
        deleted_sessions: SyncMap::default(),
        event_logs: SyncMap::default(),
        session_store,
        sources: loaders,
        run_config,
        session_working_dir_root: String::new(),
        new_runtime: None,
        team_loader: None,
        command_resolver: None,
        before_run_model_switch: None,
        before_persist_active_session: None,
        refresh_interval,
        stream_coalesce_window: DEFAULT_COALESCE_WINDOW,
        event_merger: Arc::new(IdentityEventMerger),
        title_planner: Arc::new(NoTitlePlanner),
        mux: TokioMutex::new(()),
        event_logs_mu: StdMutex::new(()),
        deleted_event_logs: StdMutex::new(HashSet::new()),
        event_log_last_seq: StdMutex::new(HashMap::new()),
        session_ready: CancellationToken::new(),
        session_ready_once: Once::new(),
        pending_safety_defaults: SyncMap::default(),
        follow_up_injectors: SyncMap::default(),
        follow_up_keys: SyncMap::default(),
    };

    for opt in opts {
        opt(&mut sm);
    }

    Arc::new(sm)
}

impl SessionManager {
    /// Go `markReady`.
    fn mark_ready(&self) {
        self.session_ready_once
            .call_once(|| self.session_ready.cancel());
    }

    /// Go `WaitReady` (session_manager.go:265): blocks until at least one
    /// session has been attached or created, or ctx is cancelled.
    pub async fn wait_ready(&self, ctx: &Context) -> Result<()> {
        tokio::select! {
            _ = self.session_ready.cancelled() => Ok(()),
            _ = ctx.cancelled() => Err(Error::Cancelled),
        }
    }

    // -----------------------------------------------------------------------
    // Event-log lifecycle (session_manager.go:314-506, 658-669).
    // -----------------------------------------------------------------------

    /// Go `RegisterEventSource` (session_manager.go:314): attaches an event
    /// source for `session_id` and immediately starts pumping its events
    /// into a per-session event log.
    ///
    /// A lazily-created log that already exists is adopted rather than
    /// replaced: its buffered events, sequence numbers and connected
    /// listeners all survive, and only the lifetime owner changes. The pump
    /// runs for the session's lifetime (until DeleteSession or the source
    /// returns), buffering events even when no client is connected.
    ///
    /// Registering for a deleted session is a no-op: the registration is
    /// serialised with dropEventLog under `event_logs_mu` and gated on the
    /// `deleted_event_logs` tombstone, so a registration racing
    /// DeleteSession/BatchDeleteSessions can neither store a log nobody will
    /// ever tear down nor start a pump for a session that is gone — `src` is
    /// never invoked. The pump context is only created after the tombstone
    /// check, so a rejected registration leaves nothing behind.
    pub fn register_event_source(&self, session_id: &str, src: EventSource) {
        let _guard = self.event_logs_mu.lock().unwrap_or_else(|e| e.into_inner());
        if self
            .deleted_event_logs
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .contains(session_id)
        {
            return;
        }
        // Continue the sequence of the session's previous log, if it had
        // one: a reattached session must not restart a reconnecting
        // client's cursor.
        let mut start_seq = self
            .event_log_last_seq
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(session_id)
            .copied()
            .unwrap_or(0);
        let mut log: Option<Arc<EventLog<Event>>> = None;
        if let Some(pe) = self.event_logs.load(session_id) {
            if pe.lazy {
                log = Some(pe.log.clone());
            } else {
                let seq = pe.log.last_seq();
                if seq > start_seq {
                    start_seq = seq;
                }
            }
        }
        let log =
            log.unwrap_or_else(|| Arc::new(EventLog::new_at(DEFAULT_EVENT_LOG_CAPACITY, start_seq)));
        // Go: pumpCtx, cancel := context.WithCancel(context.Background())
        let token = CancellationToken::new();
        let mut pump_ctx = Context::background();
        pump_ctx.cancel = token.clone();
        let log_for_pump = log.clone();
        let send: SendFn = Arc::new(move |ev: Event| log_for_pump.append(ev));
        let log_for_close = log.clone();
        self.event_logs.store(
            session_id.to_string(),
            Arc::new(PumpedEventLog {
                log,
                cancel: Arc::new(move || token.cancel()),
                lazy: false,
            }),
        );

        // Go: go func() { defer log.close("session ended"); src(pumpCtx, log.append) }()
        tokio::spawn(async move {
            src(pump_ctx, send).await;
            log_for_close.close("session ended");
        });
    }

    /// Go `HasEventSource` (session_manager.go:345).
    pub fn has_event_source(&self, session_id: &str) -> bool {
        self.event_logs.load(session_id).is_some()
    }

    /// Go `ensureEventLog` (session_manager.go:376): returns the session's
    /// log, creating a bare one (ring buffer only, no pump) if none is
    /// registered yet. An existing log is always reused, never replaced.
    ///
    /// Returns None — and creates nothing — once the session has been
    /// deleted: creation is serialised with dropEventLog under
    /// `event_logs_mu` and gated on the tombstone, so a stale
    /// elicitation-sink closure cannot resurrect a log for a session whose
    /// runtime is gone (#3584 review). The lock-free fast path is safe
    /// without the tombstone check: a log that deletion is concurrently
    /// tearing down is closed before it is removed, and appends to a closed
    /// log are no-ops.
    pub(crate) fn ensure_event_log(&self, session_id: &str) -> Option<Arc<PumpedEventLog>> {
        if let Some(pe) = self.event_logs.load(session_id) {
            return Some(pe);
        }

        let _guard = self.event_logs_mu.lock().unwrap_or_else(|e| e.into_inner());
        if self
            .deleted_event_logs
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .contains(session_id)
        {
            return None;
        }
        if let Some(pe) = self.event_logs.load(session_id) {
            return Some(pe);
        }
        let start_seq = self
            .event_log_last_seq
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(session_id)
            .copied()
            .unwrap_or(0);
        let log = Arc::new(EventLog::new_at(DEFAULT_EVENT_LOG_CAPACITY, start_seq));
        let log_close = log.clone();
        // Go: cancel closes the log instead of being a no-op — there is no
        // external source pump to stop, but DeleteSession/BatchDeleteSessions
        // call pe.cancel() unconditionally expecting it to end the log's
        // lifetime; a no-op would leave a connected SSE request blocked
        // forever after deletion.
        let pe = Arc::new(PumpedEventLog {
            log,
            cancel: Arc::new(move || log_close.close("session ended")),
            lazy: true,
        });
        self.event_logs.store(session_id.to_string(), pe.clone());
        Some(pe)
    }

    /// Go `dropEventLog` (session_manager.go:400): tombstones `session_id`
    /// and tears down its event log, if any. Serialised with
    /// ensureEventLog/RegisterEventSource under `event_logs_mu` so that once
    /// it returns, no event log for the session exists or can ever be
    /// created again. Callers may hold `mux`.
    fn drop_event_log(&self, session_id: &str) {
        let _guard = self.event_logs_mu.lock().unwrap_or_else(|e| e.into_inner());
        self.deleted_event_logs
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(session_id.to_string());
        self.event_log_last_seq
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(session_id);
        if let Some(pe) = self.event_logs.load(session_id) {
            (pe.cancel)();
            self.event_logs.delete(session_id);
        }
    }

    /// Go `detachEventLog` (session_manager.go:658): removes the session's
    /// event log without marking the session as deleted, so a later
    /// AttachRuntime can register a fresh one. The log's last sequence number
    /// is remembered so a same-ID reattachment continues the numbering.
    fn detach_event_log(&self, session_id: &str) {
        let _guard = self.event_logs_mu.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(pe) = self.event_logs.load(session_id) {
            self.event_log_last_seq
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .insert(session_id.to_string(), pe.log.last_seq());
            (pe.cancel)();
            self.event_logs.delete(session_id);
        }
    }

    /// Go `appendSessionEvent` (session_manager.go:414): appends `event` to
    /// the session's event log, creating it on demand if this is the first
    /// out-of-band event. Events for a deleted session are dropped.
    pub(crate) fn append_session_event(&self, session_id: &str, event: Event) {
        if let Some(pe) = self.ensure_event_log(session_id) {
            pe.log.append(event);
        }
    }

    /// Go `appendTitleEvent` (session_manager.go:421): only API-owned
    /// runtimes may create a replay log; attached views own their log's
    /// lifetime.
    pub(crate) fn append_title_event(&self, rs: &ActiveRuntimes, id: &str, event: Event) {
        if rs.done.is_none() {
            self.append_session_event(id, event);
        } else if let Some(pe) = self.event_logs.load(id) {
            pe.log.append(event);
        }
    }

    /// Go `sessionElicitationSink` (session_manager.go:437): the
    /// OnElicitationRequest handler runtimeForSession registers on every
    /// API/server-created runtime — it appends the event to the session's
    /// (lazily created) event log, giving out-of-band elicitations
    /// (chiefly from detached background jobs) a session-scoped route to any
    /// client streaming GET /api/sessions/:id/events, instead of the runtime
    /// treating an absent sink as "no UI" and auto-declining (#3584).
    pub fn session_elicitation_sink(
        self: &Arc<Self>,
        session_id: &str,
    ) -> Arc<dyn Fn(Event) + Send + Sync> {
        let sm = self.clone();
        let id = session_id.to_string();
        Arc::new(move |ev: Event| sm.append_session_event(&id, ev))
    }

    /// Go `LastEventSeq` (session_manager.go:459): the most recent event
    /// sequence number for the session, so a snapshot can advertise the
    /// exact point from which a client should tail. (0, false) when no
    /// event log exists.
    pub fn last_event_seq(&self, session_id: &str) -> (u64, bool) {
        match self.event_logs.load(session_id) {
            Some(pe) => (pe.log.last_seq(), true),
            None => (0, false),
        }
    }

    /// Go `StreamEvents` (session_manager.go:499): replays and tails the
    /// events buffered for the session, calling `send` for each one with its
    /// sequence number. With `since`, only events newer than `since` are
    /// replayed before tailing. Blocks until ctx is cancelled, the session
    /// is deleted, or the source ends. Returns false when no event log is
    /// registered.
    pub async fn stream_events(
        &self,
        ctx: &Context,
        session_id: &str,
        since: Option<u64>,
        mut send: impl FnMut(SeqEvent<Event>),
    ) -> bool {
        match self.event_logs.load(session_id) {
            Some(pe) => {
                pe.log.stream(ctx, since, &mut send).await;
                true
            }
            None => false,
        }
    }

    /// Go `RegisterFollowUpInjector` (session_manager.go:471): registers
    /// `fn` as the follow-up delivery path for an attached session.
    pub fn register_follow_up_injector(&self, session_id: &str, fn_: FollowUpInjector) {
        self.follow_up_injectors.store(session_id.to_string(), fn_);
    }

    // -----------------------------------------------------------------------
    // Recall (session_manager.go:479-491, 1659-1740).
    // -----------------------------------------------------------------------

    /// Go `registerRecallHandler` (session_manager.go:479). Go resolves an
    /// optional `recallHandlerSetter` interface; every [`ServerRuntime`]
    /// carries `set_recall_handler` (default no-op for runtimes without the
    /// capability), so registration always happens and unsupported runtimes
    /// ignore it — the same outcome as Go's failed assertion.
    fn register_recall_handler(self: &Arc<Self>, session_id: &str, rt: &Arc<dyn ServerRuntime>) {
        let sm = self.clone();
        let sid = session_id.to_string();
        rt.set_recall_handler(Some(Arc::new(move |ctx: Context, msg: QueuedMessage| {
            let sm = sm.clone();
            let sid = sid.clone();
            Box::pin(async move {
                match sm.recall_session(&ctx, &sid, msg).await {
                    Ok(()) => true,
                    Err(e) => {
                        tracing::warn!(
                            session_id = %sid,
                            error = %e,
                            "Failed to handle tool recall"
                        );
                        false
                    }
                }
            })
        })));
    }

    /// Go `recallSession` (session_manager.go:1659).
    pub async fn recall_session(
        self: &Arc<Self>,
        ctx: &Context,
        session_id: &str,
        msg: QueuedMessage,
    ) -> Result<()> {
        if let Some(inject) = self.follow_up_injectors.load(session_id) {
            inject(seams::with_recall(ctx, msg.recall), msg.content.clone());
            return Ok(());
        }

        let Some(rt) = self.runtime_sessions.load(session_id) else {
            return Err(err_session_not_running());
        };
        if rt.closing.load(Ordering::Acquire) {
            return Err(err_session_not_running());
        }
        // Go: snapshotBoundary.Lock(); acquired := streaming.TryLock();
        // snapshotBoundary.Unlock()
        let acquired = {
            let _boundary = rt
                .snapshot_boundary
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            rt.streaming.try_lock()
        };
        if !acquired {
            return rt.runtime.steer(ctx, msg);
        }

        // Go: runCtx, runCancel := context.WithCancel(context.WithoutCancel(ctx))
        let run_ctx = ctx.without_cancel().child();
        let run_cancel = run_ctx.cancel.clone();

        let model_switch = rt.model_switch.lock().await;
        if !self.runtime_active(session_id, &rt) {
            drop(model_switch);
            self.unlock_stream(session_id, &rt).await;
            run_cancel.cancel();
            return Err(err_session_not_running());
        }
        let sess = match rt.session_handle() {
            Some(sess) => sess,
            None => match self.session_store.get_session(session_id).await {
                Ok(sess) => Arc::new(RwLock::new(sess)),
                Err(e) => {
                    drop(model_switch);
                    self.unlock_stream(session_id, &rt).await;
                    run_cancel.cancel();
                    return Err(e);
                }
            },
        };
        {
            let mut guard = sess.write().unwrap_or_else(|e| e.into_inner());
            let mut recalled = Message::user(msg.content.clone());
            // Go: recalled.Message.Recall = msg.Recall (session_manager.go:1696).
            recalled.message.recall = msg.recall;
            guard.add_message(recalled);
        }
        // Go passes the live *Session to UpdateSession; std guards are not
        // Send, so the update reads a snapshot clone (identical content).
        let snapshot = sess.read().unwrap_or_else(|e| e.into_inner()).clone();
        if let Err(e) = self.session_store.update_session(&snapshot).await {
            drop(model_switch);
            self.unlock_stream(session_id, &rt).await;
            run_cancel.cancel();
            return Err(e);
        }
        rt.set_session(sess.clone());
        // Same rule as RunSession: never clobber an attached runtime's
        // attach-lifetime cancel with a per-stream cancel.
        if rt.done.is_none() {
            rt.set_cancel(run_cancel.clone());
        }
        drop(model_switch);

        self.ensure_event_log(session_id);
        let skip_mirrored_elicitation = rt.runtime.mirrors_elicitation_on_run_stream();

        let sm = self.clone();
        let rt = rt.clone();
        let sid = session_id.to_string();
        let outer_ctx = ctx.clone();
        tokio::spawn(async move {
            // Go: defer rt.unlockStream(...); defer runCancel() — LIFO, so
            // persist (body) runs first, then runCancel, then unlockStream.
            // Merge before appending so replay sequence numbers name merged
            // events. The log must still get the events emitted while the
            // run is torn down, hence the uncancelled context.
            let mut stream = sm.event_merger.coalesce(
                run_ctx.without_cancel(),
                rt.runtime.run_stream(&run_ctx, sess.clone()),
                sm.stream_coalesce_window,
            );
            while let Some(ev) = stream.recv().await {
                // Already appended exactly once via the
                // OnElicitationRequest sink (see runtimeForSession); skip
                // the best-effort RunStream mirror copy so the event log
                // doesn't carry the same request twice (#3584).
                if matches!(ev, Event::ElicitationRequest { .. }) && skip_mirrored_elicitation {
                    continue;
                }
                if matches!(ev, Event::McpApp { .. }) {
                    continue; // Host-only payloads never enter the replay log.
                }
                sm.append_session_event(&sid, ev);
            }
            // Go: warn unless the persist failed because the session is
            // gone (deletion racing the recall pump is expected there).
            if let Err(e) = sm
                .persist_active_session(&outer_ctx.without_cancel(), &sid, &rt, &sess)
                .await
            {
                if !is_session_error(&e, SessionError::SessionNotRunning) {
                    tracing::warn!(
                        session_id = %sid,
                        error = %e,
                        "Failed to persist recalled session"
                    );
                }
            }
            run_cancel.cancel();
            sm.unlock_stream(&sid, &rt).await;
        });

        Ok(())
    }

    // -----------------------------------------------------------------------
    // Attach / detach (session_manager.go:530-652).
    // -----------------------------------------------------------------------

    /// Go `AttachRuntime` (session_manager.go:530): registers a pre-built
    /// runtime + session under `session_id` so that subsequent calls
    /// (RunSession, Steer, Resume...) reuse it instead of building one from
    /// agentFilename.
    ///
    /// The internal cancellation signal is fired by [`SessionManager::delete_session`]
    /// and by [`RuntimeAttachment::detach`]; SSE streams and other
    /// lifetime-bound consumers use it (via [`SessionManager::stream_events`])
    /// to terminate when the session is detached.
    ///
    /// Deviation: async — Go's AttachRuntime takes `sm.mux` synchronously;
    /// ruagent's mux is a Tokio mutex (held across awaits elsewhere).
    pub async fn attach_runtime(
        self: &Arc<Self>,
        // Go derives the attach context via WithCancel(WithoutCancel(ctx)):
        // only its cancellation matters (values never flow through the
        // stored token), so the fresh token below is equivalent.
        _ctx: &Context,
        session_id: &str,
        rt: Arc<dyn ServerRuntime>,
        sess: SharedSession,
    ) -> Arc<RuntimeAttachment> {
        // Go: ctx, cancel := context.WithCancel(context.WithoutCancel(ctx))
        let token = CancellationToken::new();
        let rs = ActiveRuntimes::new(
            rt,
            None,
            Some(token.clone()),
            Some(token),
            Some(sess),
        );
        // Serialise the registration with Detach/finishDetach: a detach for
        // a previous attachment must observe either the old entry or this
        // one, never a half-swapped state.
        {
            let _mux = self.mux.lock().await;
            self.runtime_sessions.store(session_id.to_string(), rs.clone());
        }
        self.register_recall_handler(session_id, &rs.runtime);
        self.mark_ready();
        Arc::new(RuntimeAttachment {
            sm: self.clone(),
            session_id: session_id.to_string(),
            rs,
        })
    }

    /// Go `finishDetach` (session_manager.go:632): drops a closing
    /// attachment's runtimeSessions entry once its streaming guard is
    /// released. The identity check keeps a late finish for a replaced
    /// attachment from deleting its replacement.
    ///
    /// finishDetach only ever completes a teardown opportunistically and
    /// never blocks: it uses TryLock because the guard may be held by a live
    /// stream, and it is the guard's release that has to call back here.
    /// Every holder of `rs.streaming` therefore releases it through
    /// [`RuntimeAttachment::unlock`] or [`SessionManager::unlock_stream`],
    /// which invoke finishDetach after releasing; a plain release would drop
    /// the guard without retrying and could leak a closed attachment in
    /// GET /api/sessions?active=true forever (#4909 review).
    pub(crate) async fn finish_detach(
        &self,
        session_id: &str,
        rs: &Arc<ActiveRuntimes>,
    ) {
        if !rs.closing.load(Ordering::Acquire) {
            return;
        }
        if !rs.streaming.try_lock() {
            return; // a stream is still running; its release calls finishDetach again.
        }
        // Go holds the streaming guard across the mux acquisition (deferred
        // Unlock runs last).
        let _mux = self.mux.lock().await;
        if let Some(current) = self.runtime_sessions.load(session_id) {
            if Arc::ptr_eq(&current, rs) {
                self.runtime_sessions.delete(session_id);
            }
        }
        rs.streaming.unlock();
    }

    /// Go `activeRuntimes.unlockStream` (session_manager.go:649): releases
    /// the attachment's stream guard and completes a pending detach once the
    /// stream has stopped.
    pub(crate) async fn unlock_stream(&self, session_id: &str, rs: &Arc<ActiveRuntimes>) {
        rs.streaming.unlock();
        self.finish_detach(session_id, rs).await;
    }

    // -----------------------------------------------------------------------
    // Delete chain (session_manager.go:1112-1249, 2613).
    // -----------------------------------------------------------------------

    /// Go `DeleteSession` (session_manager.go:1117): deletes a session by
    /// ID. It cancels the runtime context and removes the session from all
    /// registries. Callers that need to wait for the stream to fully stop
    /// should call [`SessionManager::wait_stopped`] afterwards. The runtime
    /// and toolsets the server built for the session are released in the
    /// background once the stream has ended; wait_stopped does not wait for
    /// that.
    pub async fn delete_session(
        self: &Arc<Self>,
        ctx: &Context,
        session_id: &str,
    ) -> Result<()> {
        self.delete_session_inner(ctx, session_id, true).await
    }

    /// Go `deleteSession` (session_manager.go:1136).
    async fn delete_session_inner(
        self: &Arc<Self>,
        ctx: &Context,
        session_id: &str,
        track_stopped: bool,
    ) -> Result<()> {
        let mux = self.mux.lock().await;
        let sess = self.session_store.get_session(session_id).await?;
        let Some(session_runtime) = self.runtime_sessions.load(&sess.id) else {
            // Go: no active runtime — plain store delete + finish.
            self.session_store.delete_session(session_id).await?;
            self.finish_session_deletion(ctx, &sess.id, None, track_stopped);
            return Ok(());
        };
        session_runtime.deleting.store(true, Ordering::Release);
        drop(mux);

        // Go: modelSwitch serialises the store delete with in-flight model
        // transactions.
        let model_switch = session_runtime.model_switch.lock().await;
        if let Err(e) = self.session_store.delete_session(session_id).await {
            session_runtime.deleting.store(false, Ordering::Release);
            return Err(e);
        }
        drop(model_switch);

        let _mux = self.mux.lock().await;
        self.finish_session_deletion(ctx, &sess.id, Some(&session_runtime), track_stopped);
        Ok(())
    }

    /// Go `runBatchDelete` (session_manager.go:1123).
    pub(crate) async fn run_batch_delete<F, Fut>(
        ctx: &Context,
        session_ids: &[String],
        delete_session: F,
    ) -> (usize, Vec<String>)
    where
        F: Fn(Context, String) -> Fut,
        Fut: std::future::Future<Output = Result<()>>,
    {
        let mut deleted = 0;
        let mut failed = Vec::new();
        for session_id in session_ids {
            match delete_session(ctx.clone(), session_id.clone()).await {
                Ok(()) => deleted += 1,
                Err(_) => failed.push(session_id.clone()),
            }
        }
        (deleted, failed)
    }

    /// Go `finishSessionDeletion` (session_manager.go:1172): removes manager
    /// state after the store row is gone. The caller holds `mux`.
    fn finish_session_deletion(
        self: &Arc<Self>,
        ctx: &Context,
        session_id: &str,
        session_runtime: Option<&Arc<ActiveRuntimes>>,
        track_stopped: bool,
    ) {
        if let Some(session_runtime) = session_runtime {
            // Server-owned runtimes (done == None) carry the manager's own
            // elicitation sink (see runtimeForSession); clear it so a
            // detached background job that elicits after this point hits the
            // runtime's headless fast-decline path ("no sink means no UI")
            // and terminates, instead of parking a waiter forever on a
            // request nobody can answer or route anymore. Attached runtimes'
            // sinks belong to their embedder (pkg/app) and outlive this
            // session, so they are left alone.
            if session_runtime.done.is_none() {
                session_runtime.runtime.on_elicitation_request(None);
                session_runtime.runtime.on_background_event(None);
            }
            if let Some(cancel) = session_runtime.cancel_token() {
                cancel.cancel();
            }
            session_runtime.cancel_title_job();
            if let Some(current) = self.runtime_sessions.load(session_id) {
                if Arc::ptr_eq(&current, session_runtime) {
                    self.runtime_sessions.delete(session_id);
                }
            }
            if track_stopped {
                self.deleted_sessions
                    .store(session_id.to_string(), session_runtime.clone());
            }
            // Attached runtimes (done != None) are stopped by their embedder.
            let server_owned = session_runtime.done.is_none();
            if track_stopped || server_owned {
                // Detached from the request: teardown must outlive it.
                let sm = self.clone();
                let rs = session_runtime.clone();
                let sid = session_id.to_string();
                let cleanup_ctx = ctx.without_cancel();
                tokio::spawn(async move {
                    // Background cleanup prevents leaks when the caller
                    // omits ?wait=true.
                    let ended = await_stream_idle(&rs, RELEASE_STREAM_WAIT).await;
                    if track_stopped {
                        sm.deleted_sessions.delete(&sid);
                    }
                    if server_owned {
                        if !ended {
                            warn!(
                                session_id = %sid,
                                "Releasing runtime of deleted session while its stream is still running"
                            );
                        }
                        release_runtime(&cleanup_ctx, &sid, &rs).await;
                    }
                });
            }
        }
        self.drop_event_log(session_id);
        self.follow_up_injectors.delete(session_id);
        self.follow_up_keys.delete(session_id);
        self.pending_safety_defaults.delete(session_id);
    }

    /// Go `WaitStopped` (session_manager.go:1225): blocks until the
    /// session's runtime stream has fully exited (streaming mutex released),
    /// the timeout fires, or ctx is cancelled (e.g. client disconnect).
    /// Should be called after DeleteSession. Returns Ok(()) when the stream
    /// has stopped.
    pub async fn wait_stopped(
        &self,
        ctx: &Context,
        session_id: &str,
        timeout: Duration,
    ) -> Result<()> {
        let Some(rs) = self.deleted_sessions.load(session_id) else {
            return Ok(()); // already cleaned up
        };

        let deadline = tokio::time::sleep(timeout);
        tokio::pin!(deadline);
        let mut ticker = tokio::time::interval(Duration::from_millis(50));
        ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);

        loop {
            if rs.streaming.try_lock() {
                rs.streaming.unlock();
                self.deleted_sessions.delete(session_id);
                return Ok(());
            }
            tokio::select! {
                _ = ctx.cancelled() => return Err(Error::Cancelled),
                _ = &mut deadline => {
                    return Err(Error::Other(anyhow::anyhow!(
                        "timeout waiting for session {session_id} to stop"
                    )))
                }
                _ = ticker.tick() => {},
            }
        }
    }

    /// Go `runtimeActive` (session_manager.go:1508).
    pub(crate) fn runtime_active(&self, session_id: &str, rs: &Arc<ActiveRuntimes>) -> bool {
        if rs.deleting.load(Ordering::Acquire) || rs.closing.load(Ordering::Acquire) {
            return false;
        }
        match self.runtime_sessions.load(session_id) {
            Some(active) => Arc::ptr_eq(&active, rs),
            None => false,
        }
    }

    /// Go `BatchDeleteSessions` (session_manager.go:2613): deletes multiple
    /// sessions in a single operation.
    pub async fn batch_delete_sessions(
        self: &Arc<Self>,
        ctx: &Context,
        session_ids: &[String],
    ) -> (usize, Vec<String>) {
        let sm = self.clone();
        Self::run_batch_delete(ctx, session_ids, move |ctx, session_id| {
            let sm = sm.clone();
            async move { sm.delete_session_inner(&ctx, &session_id, false).await }
        })
        .await
    }

    // -----------------------------------------------------------------------
    // Persistence (session_manager.go:1827-1850).
    // -----------------------------------------------------------------------

    /// Go `persistActiveSession` (session_manager.go:1827).
    pub(crate) async fn persist_active_session(
        &self,
        ctx: &Context,
        session_id: &str,
        rs: &Arc<ActiveRuntimes>,
        sess: &SharedSession,
    ) -> Result<()> {
        self.update_active_session(ctx, session_id, rs, sess, None, None)
            .await
    }

    /// Go `updateActiveSession` (session_manager.go:1831): `update`/
    /// `rollback` are the caller's session mutations (ToggleYolo, safety
    /// policy, ...), run under the model-switch lock so they cannot
    /// interleave with a model change or persist half-applied.
    pub(crate) async fn update_active_session(
        &self,
        _ctx: &Context, // ruagent's Store is ctx-free; kept for Go API parity
        session_id: &str,
        rs: &Arc<ActiveRuntimes>,
        sess: &SharedSession,
        // Go passes bare `func()` values; Rust owns them as boxed
        // FnOnce + Send so the future stays Send across the model-switch
        // await (a `&dyn Fn()` is not Send: `dyn Fn()` is not Sync).
        update: Option<Box<dyn FnOnce() + Send>>,
        rollback: Option<Box<dyn FnOnce() + Send>>,
    ) -> Result<()> {
        if let Some(hook) = &self.before_persist_active_session {
            hook();
        }
        let _model_switch = rs.model_switch.lock().await;
        // Go: rt.session != sess — pointer identity.
        if !self.runtime_active(session_id, rs) || !rs.session_is(sess) {
            return Err(err_session_not_running());
        }
        if let Some(update) = update {
            update();
        }
        // Go hands the live *Session to the store; std guards are not Send,
        // so the update reads a snapshot clone (identical content).
        let snapshot = sess.read().unwrap_or_else(|e| e.into_inner()).clone();
        if let Err(e) = self.session_store.update_session(&snapshot).await {
            if let Some(rollback) = rollback {
                rollback();
            }
            return Err(e);
        }
        Ok(())
    }

    // -----------------------------------------------------------------------
    // Automatic titles (session_manager.go:1888-1963).
    // -----------------------------------------------------------------------

    /// Go `startAutoTitle` (session_manager.go:1895): starts an eligible
    /// title job. API-owned sessions get their replay log now so clients can
    /// tail /events while the job runs. Returns false when no title is
    /// eligible (the planner reports no attempt, like Go's
    /// `sessiontitle.Prepare` → nil) or a title job is already running for
    /// the session.
    ///
    /// `root_started` is Go's `rootStarted <-chan struct{}` (closed when the
    /// root stream starts; the nil channel is [`None`] — the initial-job wait
    /// then only ends on ctx cancellation). `events` is Go's
    /// `events chan<- runtime.Event`: the buffered title side channel;
    /// [`None`] drops the live copy (the replay log still gets it).
    #[allow(dead_code)] // consumed by RunSession (slice 2e)
    pub(crate) fn start_auto_title(
        self: &Arc<Self>,
        ctx: &Context,
        rs: &Arc<ActiveRuntimes>,
        sess: &SharedSession,
        root_started: Option<oneshot::Receiver<()>>,
        events: Option<mpsc::Sender<Event>>,
    ) -> bool {
        let Some(attempt) = self.title_planner.prepare(sess, rs.title_gen.as_ref()) else {
            return false;
        };
        let initial = attempt.start.source == TitleSource::Unset;
        // Go: rs.startTitleJob(context.WithoutCancel(ctx), initial)
        let Some((job_ctx, job_id)) = rs.start_title_job(&ctx.without_cancel(), initial) else {
            return false;
        };
        if rs.done.is_none() {
            let session_id = sess.read().unwrap_or_else(|e| e.into_inner()).id.clone();
            self.ensure_event_log(&session_id);
        }
        let sm = Arc::clone(self);
        let rs = Arc::clone(rs);
        let sess = sess.clone();
        // Go: go sm.runAutoTitle(jobCtx, rs, sess, attempt, jobID, rootStarted, events)
        tokio::spawn(async move {
            sm.run_auto_title(job_ctx, rs, sess, attempt, job_id, root_started, events).await;
        });
        true
    }

    /// Go `runAutoTitle` (session_manager.go:1911): the title-job body —
    /// generate, persist under the model-switch lock, publish the versioned
    /// title event, and (initial jobs only) clear the title once the root
    /// stream starts.
    #[allow(dead_code)] // consumed by RunSession (slice 2e)
    #[allow(clippy::too_many_arguments)]
    async fn run_auto_title(
        self: &Arc<Self>,
        ctx: Context,
        rs: Arc<ActiveRuntimes>,
        sess: SharedSession,
        attempt: TitleAttempt,
        job_id: u64,
        root_started: Option<oneshot::Receiver<()>>,
        events: Option<mpsc::Sender<Event>>,
    ) {
        // Go: defer rs.finishTitleJob(jobID) — every exit path.
        struct FinishTitleJob(Arc<ActiveRuntimes>, u64);
        impl Drop for FinishTitleJob {
            fn drop(&mut self) {
                self.0.finish_title_job(self.1);
            }
        }
        let _finish = FinishTitleJob(Arc::clone(&rs), job_id);

        let session_id = sess.read().unwrap_or_else(|e| e.into_inner()).id.clone();
        // Go's publish: retire the job FIRST (a turn starting after the
        // event must not see it running), append to the replay log, then a
        // non-blocking side-channel send — Go's `select { case events <-
        // event; default: }` drops the event when no turn stream is left to
        // read it (the replay log has it). Owned captures keep the closure
        // Send across the awaits below.
        let publish = {
            let sm = Arc::clone(self);
            let rs_pub = Arc::clone(&rs);
            let sid = session_id.clone();
            let events = events.clone();
            move |event: Event| {
                rs_pub.finish_title_job(job_id);
                sm.append_title_event(&rs_pub, &sid, event.clone());
                if let Some(tx) = &events {
                    let _ = tx.try_send(event);
                }
            }
        };

        // Go: claim, title := attempt.Generate(ctx, sess, sm.sessionStore).
        // Deviation: the seam's generate returns Result; Go's
        // `Attempt.Generate` swallows provider errors into (claim, ""). An
        // Err here is a generation failure with no claim to keep — the
        // closest reachable outcome is the default state + empty title
        // (the store transaction then rejects the save, exactly like a
        // failed generate leaving nothing to persist).
        let (claim, title) =
            match (attempt.generate)(&ctx, &sess, Arc::clone(&self.session_store)).await {
                Ok(v) => v,
                Err(e) => {
                    tracing::error!(
                        session_id = %session_id,
                        error = %e,
                        "Failed to generate session title"
                    );
                    (TitleState::default(), String::new())
                }
            };
        if let Some(hook) = &self.before_persist_active_session {
            hook();
        }

        let model_switch = rs.model_switch.lock().await;
        if ctx.is_cancelled() || !self.runtime_active(&session_id, &rs) || !rs.session_is(&sess) {
            drop(model_switch);
            return;
        }
        if !title.trim().is_empty() {
            // Go: state, applied, err := sess.SaveAutoTitle(ctx,
            // sm.sessionStore, claim, title).
            //
            // Deviation (docs/port/server.md §5): Go runs the store
            // transaction on the live session and merges the committed
            // state back under sess.mu. ruagent's SharedSession guard is a
            // std RwLock guard — not Send across the await — so the store
            // transaction runs on a snapshot clone (identical content: the
            // model-switch lock is held here, so no other title writer can
            // interleave), and the committed state is merged back into the
            // live session under a short write guard.
            let saved = {
                let mut snapshot = sess.read().unwrap_or_else(|e| e.into_inner()).clone();
                let saved = snapshot
                    .save_auto_title(Some(self.session_store.as_ref()), claim.clone(), &title)
                    .await;
                (snapshot.title_state(), saved)
            };
            match saved.1 {
                Ok((state, applied)) => {
                    // Go: updateTitle merges the committed state into the
                    // session ("a newer commit may already have reached
                    // this handle").
                    {
                        let mut live = sess.write().unwrap_or_else(|e| e.into_inner());
                        let merged = merge_title_state(&live.title_state(), &saved.0);
                        // Mirrors Session::set_title_state (pub(super) in
                        // ruagent-runtime): the same five fields with the
                        // same source normalization.
                        live.title_source = normalize_title_source(&merged.title, merged.source);
                        live.title = merged.title;
                        live.title_version = merged.version;
                        live.title_auto_attempts = merged.auto_attempts;
                        live.title_refined = merged.refined;
                    }
                    if applied && state.version > claim.version {
                        publish(session_title_event(
                            &session_id,
                            &state.title,
                            state.version,
                            state.source.as_str(),
                        ));
                        drop(model_switch);
                        // The refinement turn may have arrived while this
                        // job ran.
                        self.start_auto_title(&ctx, &rs, &sess, root_started, events);
                        return;
                    }
                }
                Err(e) => {
                    tracing::error!(
                        session_id = %session_id,
                        error = %e,
                        "Failed to persist session title"
                    );
                }
            }
        }
        drop(model_switch);

        if attempt.start.source != TitleSource::Unset {
            return;
        }
        // A clear sent before the root stream starts would leave its spinner
        // running. Go: select { case <-rootStarted: case <-ctx.Done():
        // return }.
        match root_started {
            Some(rx) => tokio::select! {
                // tokio's oneshot Receiver is itself the future.
                _ = rx => {}
                _ = ctx.cancelled() => return,
            },
            // Go's nil channel never fires: only ctx ends the wait.
            None => {
                ctx.cancelled().await;
                return;
            }
        }
        let _model_switch = rs.model_switch.lock().await;
        // The session read stays synchronous and scoped: the guard must not
        // outlive the check (it is not Send, and Go reads the snapshot
        // under modelSwitch with no await in between).
        let title_empty = {
            sess.read()
                .unwrap_or_else(|e| e.into_inner())
                .title_snapshot()
                .is_empty()
        };
        if !ctx.is_cancelled()
            && self.runtime_active(&session_id, &rs)
            && rs.session_is(&sess)
            && title_empty
        {
            // Go: runtime.SessionTitle(sess.ID, "") — version 0 / empty
            // source are the helper's zero values.
            publish(session_title_event(&session_id, "", 0, ""));
        }
    }

    // -----------------------------------------------------------------------
    // Session mutators (session_manager.go:1760-1891, 2451-2466).
    // -----------------------------------------------------------------------

    /// Go `ToggleToolApproval` (session_manager.go:1760): the legacy
    /// blanket tool-approval toggle, routed through the safety mode (Go
    /// `Session.ToggleYolo`) so the two signals cannot disagree, a
    /// toggle-off genuinely revokes the blanket approval, and an explicit
    /// Balanced/Strict choice survives a toggle round-trip. The active
    /// branch runs the toggle under the model-switch lock with the toggle
    /// as its own rollback (a failed persist re-flips it).
    pub async fn toggle_tool_approval(&self, ctx: &Context, session_id: &str) -> Result<()> {
        // Go: mux.Lock; rt, active := Load; if active && rt.session != nil
        // { sess := rt.session; mux.Unlock; ...active branch... }
        let active = {
            let _mux = self.mux.lock().await;
            self.runtime_sessions
                .load(session_id)
                .and_then(|rs| rs.session_handle().map(|sess| (rs, sess)))
        };
        if let Some((rs, sess)) = active {
            let update_sess = Arc::clone(&sess);
            let update = Some(Box::new(move || {
                update_sess.write().unwrap_or_else(|e| e.into_inner()).toggle_yolo();
            }) as Box<dyn FnOnce() + Send>);
            // Go passes ToggleYolo as the rollback too: the method is its
            // own inverse, so re-flipping undoes a half-applied toggle.
            let rollback_sess = Arc::clone(&sess);
            let rollback = Some(Box::new(move || {
                rollback_sess.write().unwrap_or_else(|e| e.into_inner()).toggle_yolo();
            }) as Box<dyn FnOnce() + Send>);
            return self
                .update_active_session(ctx, session_id, &rs, &sess, update, rollback)
                .await;
        }
        // Inactive branch: Go's `defer sm.mux.Unlock()` holds the mux
        // across the store round-trip.
        let _mux = self.mux.lock().await;
        let mut stored = self.session_store.get_session(session_id).await?;
        stored.toggle_yolo();
        self.session_store.update_session(&stored).await
    }

    /// Go `UpdateSessionPermissions` (session_manager.go:1807). Go's
    /// `Session.SetPermissions` clones the caller's config; the ruagent port
    /// takes an owned `Option<PermissionsConfig>` (nil → None), so a later
    /// caller mutation cannot leak into the session by construction.
    pub async fn update_session_permissions(
        &self,
        ctx: &Context,
        session_id: &str,
        perms: Option<PermissionsConfig>,
    ) -> Result<()> {
        let active = {
            let _mux = self.mux.lock().await;
            self.runtime_sessions
                .load(session_id)
                .and_then(|rs| rs.session_handle().map(|sess| (rs, sess)))
        };
        if let Some((rs, sess)) = active {
            // Go: updateActiveSession(update: SetPermissions(perms), nil).
            let update_sess = Arc::clone(&sess);
            let update = Some(Box::new(move || {
                update_sess.write().unwrap_or_else(|e| e.into_inner()).permissions = perms;
            }) as Box<dyn FnOnce() + Send>);
            return self
                .update_active_session(ctx, session_id, &rs, &sess, update, None)
                .await;
        }
        let _mux = self.mux.lock().await;
        let mut stored = self.session_store.get_session(session_id).await?;
        stored.permissions = perms;
        self.session_store.update_session(&stored).await
    }

    /// Go `UpdateSessionTitle` (session_manager.go:1853): renames the
    /// session, discarding the committed state.
    pub async fn update_session_title(
        &self,
        ctx: &Context,
        session_id: &str,
        title: &str,
    ) -> Result<()> {
        self.update_session_title_with_state(ctx, session_id, title)
            .await
            .map(|_| ())
    }

    /// Go `UpdateSessionTitleWithState` (session_manager.go:1860): updates
    /// the title as manual and returns the committed title state. The
    /// active branch retires any running title job and replays the
    /// versioned title event; the inactive branch renames the stored row
    /// without creating an event log.
    pub async fn update_session_title_with_state(
        &self,
        ctx: &Context,
        session_id: &str,
        title: &str,
    ) -> Result<TitleState> {
        // Go: mux.Lock; rt, active := Load; if active && rt.session != nil
        // { sess := rt.session; mux.Unlock; ...active branch... }
        let active = {
            let _mux = self.mux.lock().await;
            self.runtime_sessions
                .load(session_id)
                .and_then(|rs| rs.session_handle().map(|sess| (rs, sess)))
        };
        if let Some((rs, sess)) = active {
            return self
                .rename_active_session_title(ctx, session_id, &rs, &sess, title)
                .await;
        }
        // Inactive branch: Go's `defer sm.mux.Unlock()` holds the mux
        // across the store round-trip. Go uses SaveManualTitle here (NOT
        // RenameTitle) — an explicit edit passes -1 and a missing session
        // is not created.
        let _mux = self.mux.lock().await;
        let mut stored = self.session_store.get_session(session_id).await?;
        let (st, _) = stored
            .save_manual_title(Some(self.session_store.as_ref()), title, -1)
            .await?;
        Ok(st)
    }

    /// Go `UpdateSessionTitleWithState`'s active branch
    /// (session_manager.go:1866-1885): rename under the model-switch lock,
    /// retire any running title job, and replay the versioned title event.
    async fn rename_active_session_title(
        &self,
        _ctx: &Context, // ruagent's Store is ctx-free; kept for Go API parity
        session_id: &str,
        rs: &Arc<ActiveRuntimes>,
        sess: &SharedSession,
        title: &str,
    ) -> Result<TitleState> {
        if let Some(hook) = &self.before_persist_active_session {
            hook();
        }
        let _model_switch = rs.model_switch.lock().await;
        if !self.runtime_active(session_id, rs) || !rs.session_is(sess) {
            return Err(err_session_not_running());
        }
        // Go: sess.RenameTitle(ctx, sm.sessionStore, title) runs the store
        // transaction on the live session and merges the committed state
        // under sess.mu. ruagent's SharedSession guard is a std RwLock
        // guard — not Send across the await — so the rename runs on a
        // snapshot clone (identical content: the model-switch lock is held,
        // so no other title writer can interleave) and the committed state
        // is merged back under a short write guard (same shape as
        // run_auto_title). RenameTitle's missing-session create path (a
        // rename before the first turn) rides along in the snapshot.
        let st = {
            let mut snapshot = sess.read().unwrap_or_else(|e| e.into_inner()).clone();
            let st = snapshot.rename_title(self.session_store.as_ref(), title).await?;
            let mut live = sess.write().unwrap_or_else(|e| e.into_inner());
            let merged = merge_title_state(&live.title_state(), &st);
            // Mirrors Session::set_title_state (pub(super) in
            // ruagent-runtime): the same five fields with the same source
            // normalization.
            live.title_source = normalize_title_source(&merged.title, merged.source);
            live.title = merged.title;
            live.title_version = merged.version;
            live.title_auto_attempts = merged.auto_attempts;
            live.title_refined = merged.refined;
            st
        };
        // Go: rt.cancelTitleJob(); sm.appendTitleEvent(rt, sessionID,
        // runtime.SessionTitleVersioned(...)) — all under modelSwitch.
        rs.cancel_title_job();
        self.append_title_event(
            rs,
            session_id,
            session_title_event(session_id, &st.title, st.version, st.source.as_str()),
        );
        Ok(st)
    }

    /// Go `UpdateSessionTokens` (session_manager.go:2451): a metadata-only
    /// store update under the manager mux (the live session handle, if any,
    /// is NOT updated — Go writes the store row directly).
    pub async fn update_session_tokens(
        &self,
        _ctx: &Context, // ruagent's Store is ctx-free; kept for Go API parity
        session_id: &str,
        input: i64,
        output: i64,
        cost: f64,
    ) -> Result<()> {
        let _mux = self.mux.lock().await;
        self.session_store
            .update_session_tokens(session_id, input, output, cost)
            .await
    }

    /// Go `SetSessionStarred` (session_manager.go:2459).
    pub async fn set_session_starred(
        &self,
        _ctx: &Context, // ruagent's Store is ctx-free; kept for Go API parity
        session_id: &str,
        starred: bool,
    ) -> Result<()> {
        let _mux = self.mux.lock().await;
        self.session_store.set_session_starred(session_id, starred).await
    }

    // -----------------------------------------------------------------------
    // Read path (session_manager.go:672-677).
    // -----------------------------------------------------------------------

    /// Go `GetSession` (session_manager.go:672): the live session clone when
    /// a runtime is attached, else the stored session. `_ctx`: ruagent's
    /// `Store` is ctx-free (Go threads ctx into the store); kept for API
    /// parity with Go and future cancellation-aware stores.
    pub async fn get_session(&self, _ctx: &Context, id: &str) -> Result<Session> {
        if let Some(rs) = self.runtime_sessions.load(id) {
            if let Some(sess) = rs.session_handle() {
                return Ok(sess.read().unwrap_or_else(|e| e.into_inner()).clone());
            }
        }
        self.session_store.get_session(id).await
    }

    /// Go `GetSessions` (session_manager.go:1104): every persisted session.
    /// ruagent's `Store` is ctx-free, so `_ctx` is kept for API parity only
    /// (docs/port/server.md §5).
    pub async fn get_sessions(&self, _ctx: &Context) -> Result<Vec<Session>> {
        self.session_store.get_sessions().await
    }

    /// Go `GetActiveSessions` (session_manager.go:711): one lightweight
    /// entry per attached runtime that holds a session. The streaming probe
    /// mirrors Go exactly: `TryLock` decides `streaming`; a probe that
    /// ACQUIRES the guard releases it through [`unlock_stream`](Self::
    /// unlock_stream) — the release is what completes a pending detach
    /// (#4909), never a plain unlock.
    ///
    /// Deviation (docs/port/server.md §5): Go probes inside the map `Range`
    /// callback; the Rust [`SyncMap::range`] callback is sync while
    /// `unlock_stream` awaits the manager mux, so entries are collected
    /// first and probed after. Same decisions, and no map lock is held
    /// across a probe.
    pub async fn get_active_sessions(&self) -> Vec<SessionsResponse> {
        let mut entries = Vec::new();
        self.runtime_sessions.range(|session_id, rs| {
            entries.push((session_id.clone(), Arc::clone(rs)));
            true
        });

        let mut sessions = Vec::new();
        let mut released = Vec::new();
        for (session_id, rs) in entries {
            // Go: `rs.session == nil` → skip the entry.
            let Some(sess) = rs.session_handle() else {
                continue;
            };
            let acquired = rs.streaming.try_lock();
            let streaming = !acquired;
            if acquired {
                released.push((session_id, rs));
            }
            let sess = sess.read().unwrap_or_else(|e| e.into_inner());
            let (input_tokens, output_tokens) = sess.usage();
            sessions.push(SessionsResponse {
                id: sess.id.clone(),
                title: sess.title_snapshot(),
                created_at: sess.created_at.to_rfc3339(),
                // Go leaves NumMessages zero in the active list (only the
                // store-backed list handler fills it).
                num_messages: 0,
                input_tokens,
                output_tokens,
                working_dir: sess.working_dir.clone(),
                streaming,
            });
        }
        for (session_id, rs) in released {
            self.unlock_stream(&session_id, &rs).await;
        }
        sessions
    }

    // -----------------------------------------------------------------------
    // Create (session_manager.go:856-996).
    // -----------------------------------------------------------------------

    /// Go `CreateSession` (session_manager.go:856): builds a session from a
    /// caller-supplied template (the POST /api/sessions request body) and
    /// persists it. Go applies `session.Opt`s to a fresh `session.New()`;
    /// the ruagent port writes the same fields in the same order (each opt
    /// is a raw field write or the matching tested setter — see the inline
    /// notes). `_ctx`: ruagent's `Store` is ctx-free (Go threads ctx into
    /// the store); kept for API parity.
    pub async fn create_session(&self, _ctx: &Context, template: &Session) -> Result<Session> {
        let mut sess = Session::new();
        // Go opts, in order: WithMaxIterations, WithMaxConsecutiveToolCalls
        // (a negative value is ignored — the default stands),
        // WithMaxOldToolCallTokens, WithMaxToolResultTokens, WithToolsApproved.
        sess.max_iterations = template.max_iterations;
        if template.max_consecutive_tool_calls >= 0 {
            sess.max_consecutive_tool_calls = template.max_consecutive_tool_calls;
        }
        sess.max_old_tool_call_tokens = template.max_old_tool_call_tokens;
        sess.max_tool_result_tokens = template.max_tool_result_tokens;
        // Go WithToolsApproved: sets the flag and upgrades an unset policy
        // to Autonomous — exactly `set_tools_approved`.
        sess.set_tools_approved(template.tools_approved);
        // Go WithSafetyPolicy: Normalize + skip "" (≡ Legacy), syncs
        // ToolsApproved. `set_safety_policy` also resets the prior-policy
        // memory, already Legacy on a fresh session — unobservable here.
        if template.safety_policy != SafetyPolicy::Legacy {
            sess.set_safety_policy(template.safety_policy);
        }

        // Carry a caller-supplied title (from the POST /api/sessions request
        // body) into the new session. When set, RunSession's needsTitle check
        // skips the LLM title-generation call and re-emits this title instead.
        let title = template.title.trim();
        if !title.is_empty() {
            sess.set_title(title);
        }

        // A template without a working_dir creates an intentionally
        // workspace-less session: the API caller is remote and the server
        // must not guess its own process cwd as the session's workspace
        // provenance.
        let wd = template.working_dir.trim();
        if !wd.is_empty() {
            // Refuse any raw ".." here in CreateSession, before abs cleans
            // it away: the traversal rejection is auditable on the raw value
            // (go/path-injection). Deliberately conservative — even a plain
            // filename like "foo..bar" is rejected. Absolute, already-clean
            // paths — what callers actually send — pass through untouched
            // (#3788).
            if wd.contains("..") {
                return Err(err_invalid_working_dir(format!(
                    "{wd:?} must not contain \"..\""
                )));
            }
            let abs_wd = abs_path(wd).map_err(|e| err_invalid_working_dir(e.to_string()))?;
            let resolved_wd = self.resolve_within_root(&abs_wd)?;
            // Without a configured root, resolved_wd is the caller-chosen
            // directory, untouched: the unrestricted default is intentional
            // for trusted local daemons, which open sessions on arbitrary
            // host paths (#3788). Deployments that need containment must
            // configure WithSessionWorkingDirRoot, enforced by
            // resolve_within_root above.
            let info =
                std::fs::metadata(&resolved_wd).map_err(|e| err_invalid_working_dir(e.to_string()))?;
            if !info.is_dir() {
                return Err(err_invalid_working_dir(format!(
                    "{resolved_wd:?} is not a directory"
                )));
            }
            sess.working_dir = resolved_wd.to_string_lossy().into_owned();
        }

        // Go WithPermissions: Clone of the template's config.
        if let Some(perms) = &template.permissions {
            sess.permissions = Some(perms.clone());
        }
        // Go WithAttributes: snapshot, skipped when empty, "" key dropped.
        let attributes = template.attributes.clone();
        if !attributes.is_empty() {
            let mut cloned = attributes;
            cloned.remove("");
            sess.attributes = cloned;
        }

        // Copy model-related fields from the template so callers can pin a
        // specific model when creating a session over the API. The runtime
        // will pick these up the first time it is built for the session
        // (see runtimeForSession). Callers that want a model to also appear
        // in the picker history should include it in CustomModelsUsed.
        // The snapshot is an owned clone: later template mutation must not
        // reach the created session.
        let (overrides, custom_models) = template.model_state_snapshot();
        sess.replace_model_state(overrides, custom_models);

        self.session_store.add_session(&sess).await?;

        // The caller expressed no safety choice (no explicit policy, no
        // legacy tools_approved): the author-declared YAML defaults may seed
        // the mode, but they are only known once the team is loaded for the
        // first run. Mark the session so the first runtime build applies
        // them exactly once (see applyAuthorSafetyDefault); a
        // template-supplied choice stands as-is. `get_safety_policy` maps
        // Legacy + tools_approved → Autonomous, mirroring Go's GetSafetyPolicy.
        if sess.get_safety_policy() == SafetyPolicy::Legacy {
            self.pending_safety_defaults.store(sess.id.clone(), ());
        }

        Ok(sess)
    }

    /// Go `workingDirRoot` (session_manager.go:963): the absolute containment
    /// root for user-supplied session working directories, or "" when none
    /// was configured and the API is intentionally unrestricted. A configured
    /// root that trims to empty (e.g. an unresolved shell variable) is a
    /// misconfiguration: the operator asked for containment, so it fails
    /// loudly instead of silently disabling the protection. `run_config`'s
    /// working_dir is deliberately never consulted: it is a default cwd for
    /// tools, not a security boundary (#3788).
    fn working_dir_root(&self) -> Result<PathBuf> {
        if self.session_working_dir_root.is_empty() {
            return Ok(PathBuf::new());
        }
        let root = self.session_working_dir_root.trim();
        if root.is_empty() {
            return Err(Error::Other(anyhow::anyhow!(
                "session working-dir root is empty after trimming whitespace"
            )));
        }
        abs_path(root).map_err(|e| Error::Other(anyhow::Error::new(e)))
    }

    /// Go `resolveWithinRoot` (session_manager.go:979): enforces the opt-in
    /// containment of user-supplied session working directories (go/
    /// path-injection, CodeQL alert #57). When a root is configured, root and
    /// candidate are both canonicalised (Go `filepath.EvalSymlinks` ≡
    /// [`std::fs::canonicalize`]) and inclusion is checked component-wise —
    /// [`Path::starts_with`] matches Go's `filepath.Rel` + `IsLocal`
    /// (accepts the root itself and any descendant; rejects "", absolute
    /// paths and a leading ".." component — never a raw prefix, so siblings
    /// like `..foo`/`root2` are not misclassified). Without a root, the
    /// absolute path is returned untouched: arbitrary host directories are
    /// the intended, backwards-compatible default, and neither the process
    /// cwd nor --working-dir may serve as an implicit boundary (#3788).
    ///
    /// Failures caused by the submitted path wrap
    /// [`SessionError::InvalidWorkingDir`]; a broken configured root does not
    /// (it is an operator error, not a bad request).
    fn resolve_within_root(&self, abs_path: &Path) -> Result<PathBuf> {
        let root = self.working_dir_root()?;
        if root.as_os_str().is_empty() {
            return Ok(abs_path.to_path_buf());
        }
        let resolved_path = std::fs::canonicalize(abs_path)
            .map_err(|e| err_invalid_working_dir(e.to_string()))?;
        let resolved_root =
            std::fs::canonicalize(&root).map_err(|e| Error::Other(anyhow::Error::new(e)))?;
        if !resolved_path.starts_with(&resolved_root) {
            return Err(err_invalid_working_dir(format!(
                "{abs_path:?} is outside the permitted root {root:?}"
            )));
        }
        Ok(resolved_path)
    }

    // -----------------------------------------------------------------------
    // Fork (session_manager.go:1010-1100).
    // -----------------------------------------------------------------------

    /// Go `ForkSession` (session_manager.go:1020): creates a new session
    /// whose history is a deep copy of the parent up to (but excluding) the
    /// Nth user message, with a fork-numbered title (`"<parent> (fork N)"`).
    /// The user-message ordinal counts user-role messages in the flat list
    /// returned by [`Session::get_all_messages`].
    ///
    /// The read-then-write of the session store is serialised under `mux`
    /// (Go's `sm.mux.Lock`) to keep two concurrent forks on the same parent
    /// from racing on the auto-numbered title.
    ///
    /// `_ctx`: ruagent's `Store` is ctx-free (Go threads ctx into the
    /// store); kept for API parity.
    pub async fn fork_session(
        &self,
        _ctx: &Context,
        session_id: &str,
        user_message_ordinal: i64,
    ) -> Result<Session> {
        let _mux = self.mux.lock().await;

        let parent = self.session_store.get_session(session_id).await?;

        let item_index = user_message_ordinal_to_item_index(&parent, user_message_ordinal)?;

        let mut forked = branch::fork_session(&parent, item_index)?;

        // Sibling-aware title so repeated forks of the same parent get
        // (fork 1), (fork 2), … instead of colliding on (fork 1).
        let siblings = self.session_store.get_sessions().await?;
        let sibling_titles: Vec<String> = siblings.iter().map(|s| s.title_snapshot()).collect();
        let parent_title = parent.title_state();
        forked.set_derived_title(
            &branch::next_fork_title(&parent_title.title, &sibling_titles),
            parent_title,
        );

        self.session_store.add_session(&forked).await?;
        Ok(forked)
    }

    /// Go `applyAgentSwitchCommands` (session_manager.go:2284): the HTTP
    /// analogue of `pkg/cli/runner.PrepareUserMessage`, scoped to
    /// agent-switch commands so expanding an instruction-only command does
    /// not silently rewrite text existing HTTP callers send as literal
    /// user input. Two-pass: resolve every message against the pre-batch
    /// agent first, then apply the switches — each message's interpretation
    /// stays consistent regardless of how earlier messages in the batch
    /// mutated the runtime.
    #[allow(dead_code)] // consumed by runSession (slice 2e)
    pub(crate) fn apply_agent_switch_commands(
        &self,
        ctx: &Context,
        rt: &dyn ServerRuntime,
        sess: Option<&SharedSession>,
        messages: &mut [ApiMessage],
    ) -> Result<()> {
        let original_agent = rt.current_agent_name(ctx);
        let resolver = self.command_resolver();

        // Go `type pending struct { idx int; target, content string }`.
        struct Pending {
            idx: usize,
            target: String,
            content: String,
        }
        let mut switches: Vec<Pending> = Vec::new();
        for (i, msg) in messages.iter().enumerate() {
            if msg.role != MessageRole::User {
                continue;
            }
            let Some(m) = resolver.lookup_session_command(ctx, rt, sess, &msg.content) else {
                continue;
            };
            // Go: `cmd.Agent == ""` → the command is not an agent switch;
            // its text must survive untouched.
            let target = m
                .command
                .get("agent")
                .and_then(serde_json::Value::as_str)
                .unwrap_or("")
                .to_string();
            if target.is_empty() {
                continue;
            }
            switches.push(Pending {
                idx: i,
                target,
                content: resolver.resolve_session_command(ctx, rt, sess, &msg.content),
            });
        }

        for s in &switches {
            if s.target != rt.current_agent_name(ctx) {
                if let Err(err) = rt.set_current_agent(ctx, &s.target) {
                    // Go: restore the pre-batch agent — an aborted turn must
                    // not leave the runtime on an intermediate agent.
                    if let Err(rb_err) = rt.set_current_agent(ctx, &original_agent) {
                        tracing::warn!(
                            original_agent = %original_agent,
                            stuck_on = %s.target,
                            error = %rb_err,
                            "failed to restore agent after switch error; session may be on wrong agent"
                        );
                    }
                    // Go: fmt.Errorf("switch agent to %q: %w", s.target, err).
                    // Deviation (docs/port/server.md §5): anyhow flattens
                    // the cause into the message, pinning Go's rendered
                    // text; errors.Is has no typed counterpart here.
                    return Err(Error::Other(anyhow::anyhow!(
                        "switch agent to {:?}: {err}",
                        s.target
                    )));
                }
            }
            messages[s.idx].content = s.content.clone();
        }
        Ok(())
    }

    /// The injected [`CommandResolver`], defaulting to Go's "agent declares
    /// no commands" miss.
    #[allow(dead_code)] // consumed by apply_agent_switch_commands (slice 2e)
    fn command_resolver(&self) -> &dyn CommandResolver {
        static NO_COMMANDS: NoCommandResolver = NoCommandResolver;
        self.command_resolver.as_deref().unwrap_or(&NO_COMMANDS)
    }
}

/// Go's `undo func(context.Context)` returned by
/// [`apply_run_model_override`]: a one-shot rollback of the pre-turn model
/// state (FnOnce — it consumes the captured snapshot; Go's undo is invoked
/// once per turn on the abort path). Newtype so `Result` stays Debug
/// (Go's plain func value needs no such wrapper).
#[allow(dead_code)] // consumed by RunSession (slice 2e)
pub(crate) struct UndoModelSwitch(Box<dyn FnOnce(&Context) + Send>);

impl std::fmt::Debug for UndoModelSwitch {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("UndoModelSwitch(_)")
    }
}

#[allow(dead_code)] // consumed by RunSession (slice 2e)
impl UndoModelSwitch {
    /// Go's `undo(ctx)`.
    pub(crate) fn run(self, ctx: &Context) {
        (self.0)(ctx)
    }
}

/// Go `applyRunModelOverride` (session_manager.go:2234): pins the runtime to
/// `model_ref` for the current agent for a single RunSession turn and
/// returns the undo closure restoring the pre-turn model state. Go is a
/// method on SessionManager that never touches the receiver; like its
/// companion [`apply_stored_overrides`], a free fn.
///
/// `rs.session` is cloned out via [`ActiveRuntimes::session_handle`] — Go
/// reads the bare `*Session` field under `modelSwitch`; the Rust slot is a
/// StdMutex and the lock is never held across a runtime call.
#[allow(dead_code)] // consumed by RunSession (slice 2e)
pub(crate) fn apply_run_model_override(
    ctx: &Context,
    rs: &ActiveRuntimes,
    model_ref: &str,
) -> Result<UndoModelSwitch> {
    // Go: `noop := func(context.Context) {}` returned on the two early paths.
    let noop = UndoModelSwitch(Box::new(|_| {}));
    if model_ref.is_empty() {
        return Ok(noop);
    }
    if !rs.runtime.supports_model_switching() {
        return Err(Error::Other(
            SessionError::ModelSwitchingNotSupported.into(),
        ));
    }

    let agent_name = rs.runtime.current_agent_name(ctx);
    let sess = rs.session_handle();

    // Go: previousOverrides/previousCustomModels stay nil when sess is nil
    // and undo skips ReplaceModelState in that case; the empty defaults are
    // never observed (undo's session branch is gated on the same Option).
    let (previous_overrides, previous_custom_models) = match &sess {
        Some(s) => s.read().unwrap_or_else(|e| e.into_inner()).model_state_snapshot(),
        None => (BTreeMap::new(), Vec::new()),
    };
    // Go: `prevOverride, hadPrev := previousOverrides[agentName]`.
    let (prev_override, had_prev) = match previous_overrides.get(&agent_name) {
        Some(v) => (v.clone(), true),
        None => (String::new(), false),
    };

    // Go returns (noop, err) here: the caller aborts the turn and never
    // calls undo, so propagating without a session mutation is equivalent.
    rs.runtime.set_agent_model(ctx, &agent_name, model_ref)?;

    if let Some(s) = &sess {
        s.write()
            .unwrap_or_else(|e| e.into_inner())
            .set_agent_model_override(&agent_name, model_ref);
    }

    let rt = Arc::clone(&rs.runtime);
    Ok(UndoModelSwitch(Box::new(move |ctx: &Context| {
        // Go: rollback = prevOverride when hadPrev, else "" (SetAgentModel
        // with "" clears the override).
        let rollback = if had_prev { prev_override } else { String::new() };
        if let Err(rb_err) = rt.set_agent_model(ctx, &agent_name, &rollback) {
            tracing::error!(
                agent = %agent_name,
                error = %rb_err,
                "Failed to roll back runtime model override"
            );
        }
        if let Some(s) = sess {
            s.write()
                .unwrap_or_else(|e| e.into_inner())
                .replace_model_state(previous_overrides, previous_custom_models);
        }
    })))
}

/// Go `applyStoredOverrides` (session_manager.go:2328): re-applies the
/// persisted per-agent model overrides on a freshly-built runtime
/// (runtimeForSession). Per-entry failures are swallowed with a warn — a
/// stale override must not block the session from loading.
#[allow(dead_code)] // consumed by runtimeForSession (slice 2f)
pub(crate) fn apply_stored_overrides(
    ctx: &Context,
    session_id: &str,
    run: &dyn ServerRuntime,
    overrides: &BTreeMap<String, String>,
) {
    if overrides.is_empty() || !run.supports_model_switching() {
        return;
    }
    for (agent_name, model_ref) in overrides {
        if let Err(err) = run.set_agent_model(ctx, agent_name, model_ref) {
            tracing::warn!(
                session_id,
                agent = %agent_name,
                model = %model_ref,
                error = %err,
                "Failed to apply stored model override"
            );
        }
    }
}

// ---------------------------------------------------------------------------
// RunSession event plumbing: Go builds both channel pairs inline in
// runSession (session_manager.go:1409, 1414); Rust keeps them as small
// named halves so the forwarding loop and the HTTP consumer can move them
// into separate tasks.
// ---------------------------------------------------------------------------

/// Go `streamChan := make(chan runtime.Event)` (session_manager.go:1409):
/// the send half of the session event channel RunSession forwards into and
/// returns to the caller.
///
/// Deviation (docs/port/server.md §5): Go's channel is unbuffered — a send
/// completes only when a receiver actually receives. tokio mpsc has no
/// unbuffered mode, so a capacity-1 buffer is paired with a 0-permit
/// semaphore as a rendezvous: the receiver grants a permit right before
/// each recv and the sender acquires one before sending, so at most one
/// event is in flight and a send blocks until the receiver is ready.
/// Holding the permit guarantees the buffer slot is free, so the `send`
/// itself never suspends; the capacity-1 tokio buffer also avoids the
/// drop-mid-send leak futures' mpsc(0) exhibited (proven in slice-2 recon).
pub(crate) struct StreamSend {
    tx: mpsc::Sender<Event>,
    permits: Arc<Semaphore>,
}

/// Go `streamChan`'s receive half — what RunSession returns to the HTTP/SSE
/// handler.
pub struct StreamRecv {
    rx: mpsc::Receiver<Event>,
    permits: Arc<Semaphore>,
}

/// Builds the `streamChan` pair (channel + rendezvous permits). Go creates
/// both halves inline with `make`; this is the single construction point.
#[allow(dead_code)] // consumed by RunSession (slice 2e)
pub(crate) fn event_stream() -> (StreamSend, StreamRecv) {
    let (tx, rx) = mpsc::channel(1);
    let permits = Arc::new(Semaphore::new(0));
    (
        StreamSend {
            tx,
            permits: Arc::clone(&permits),
        },
        StreamRecv { rx, permits },
    )
}

impl StreamRecv {
    /// Go's `<-streamChan` / `for range streamChan` in the SSE handlers:
    /// grants the next rendezvous permit, then waits for the forwarded
    /// event. `None` once the send half is dropped (RunSession teardown
    /// drops `tx` last). `&mut self`: mpsc's `Receiver::recv` consumes the
    /// slot — Go's `chan` needs no such mutation, which is the only
    /// surface difference (docs/port/server.md §5).
    pub async fn recv(&mut self) -> Option<Event> {
        self.permits.add_permits(1);
        self.rx.recv().await
    }
}

/// Go `titleEvents := make(chan runtime.Event, 2)` (session_manager.go:
/// 1414): the buffered side channel carrying SessionTitle events from the
/// title job to the forwarding loop, so title updates never queue behind
/// the main event stream. Capacity 2 matches Go exactly — a plain buffered
/// mpsc is the faithful shape (no rendezvous: Go's sends here never
/// block).
#[allow(dead_code)] // consumed by the title job (slice 2d-4)
pub(crate) fn title_event_channel() -> (mpsc::Sender<Event>, mpsc::Receiver<Event>) {
    mpsc::channel(2)
}

/// Go `runtime.SessionTitleVersioned(sessionID, title, version, source)`
/// (event.go:587) / `runtime.SessionTitle(sessionID, title)` (event.go:579,
/// the zero version/source). Deviation: Go embeds a zero `AgentContext`;
/// ruagent's requires a timestamp, so the helper fills an empty agent name
/// and the current time (docs/port/server.md §5).
#[allow(dead_code)] // consumed by RunSession (slice 2e)
fn session_title_event(session_id: &str, title: &str, version: i64, source: &str) -> Event {
    Event::SessionTitle {
        ctx: AgentContext::new(""),
        session_id: session_id.to_string(),
        title: title.to_string(),
        version,
        source: source.to_string(),
    }
}

/// Go `sendStreamEvent` (session_manager.go:1499): forwards one event into
/// the session stream, giving up (`false`) when the ctx completes first.
/// Go's `select { case events <- event; case <-ctx.Done() }` maps to a
/// select over the rendezvous permit and `ctx.cancel.cancelled()`; once a
/// permit is held the send never suspends (the buffer slot is guaranteed
/// free), so the permit wait is the only blocking point — exactly Go's
/// "block until a receiver arrives".
///
/// Also returns `false` when the receive half is gone: Go would block
/// there forever (no receiver), but RunSession's contract cancels the
/// stream ctx at teardown, so `false` is the closest reachable outcome.
#[allow(dead_code)] // consumed by RunSession (slice 2e)
pub(crate) async fn send_stream_event(ctx: &Context, stream: &StreamSend, event: Event) -> bool {
    tokio::select! {
        _ = ctx.cancel.cancelled() => false,
        acquired = stream.permits.acquire() => match acquired {
            Ok(permit) => {
                // Hold the permit across the send: dropping it earlier
                // would let a second sender share the single buffer slot.
                let _hold = permit;
                stream.tx.send(event).await.is_ok()
            }
            // Semaphore closed: teardown dropped every receiver-side grant.
            Err(_) => false,
        },
    }
}

/// Go `userMessageOrdinalToItemIndex` (session_manager.go:1066): maps a
/// 0-based user-message ordinal into an index in the parent's message Item
/// slice. Returns [`SessionError::ForkOutOfRange`] or
/// [`SessionError::ForkInSubSession`] on invalid input.
///
/// Go walks a `MessagesSnapshot` rather than `s.Messages` directly because
/// `s` is the live, shared session pointer the in-memory store hands out,
/// which a concurrent AddMessage or compaction can still be mutating.
/// ruagent's `Store` returns owned clones, so `parent` is already a private
/// snapshot and the direct field walk is race-free by construction (the
/// ported concurrency test documents this deviation).
fn user_message_ordinal_to_item_index(s: &Session, ordinal: i64) -> Result<usize> {
    if ordinal < 0 {
        return Err(err_fork_out_of_range(ordinal));
    }
    let mut seen: i64 = 0;
    for (i, item) in s.messages.iter().enumerate() {
        // Go's switch on `item.IsMessage()` / `item.IsSubSession()`
        // (session.go:230, 236): the message case wins when both are set,
        // and a non-user message skips the whole item (no sub-session
        // fallback), exactly like the `continue` below.
        if let Some(message) = &item.message {
            if message.message.role != MessageRole::User {
                continue;
            }
            if seen == ordinal {
                return Ok(i);
            }
            seen += 1;
        } else if let Some(sub) = &item.sub_session {
            let sub_count = count_user_messages(&sub.get_all_messages());
            if sub_count > 0 && ordinal - seen < sub_count {
                return Err(err_fork_in_sub_session(ordinal));
            }
            seen += sub_count;
        }
    }
    Err(err_fork_out_of_range(ordinal))
}

/// Go `countUserMessages` (session_manager.go:1093): counts user-role
/// messages in a flat list.
fn count_user_messages(msgs: &[Message]) -> i64 {
    msgs.iter()
        .filter(|m| m.message.role == MessageRole::User)
        .count() as i64
}

/// Go `RuntimeAttachment` (session_manager.go:554): the handle returned by
/// [`SessionManager::attach_runtime`]. It is the stream guard callers hold
/// for the duration of every direct RunStream call (#3590), and it
/// identifies the attachment for [`RuntimeAttachment::detach`], so a cleanup
/// that races a same-ID replacement can only ever tear down the attachment
/// it owns.
///
/// Deviation: Go implements `sync.Locker` (blocking `Lock`/`Unlock`); the
/// Rust guard yield-spins (see [`TryMutex`]) and both operations are async
/// because finishing a detach takes the manager's Tokio `mux`.
pub struct RuntimeAttachment {
    sm: Arc<SessionManager>,
    session_id: String,
    rs: Arc<ActiveRuntimes>,
}

impl RuntimeAttachment {
    /// Go `RuntimeAttachment.Lock` (#3590 stream guard).
    pub async fn lock(&self) {
        self.rs.streaming.lock().await;
    }

    /// Go `RuntimeAttachment.Unlock`: releases the attachment's stream
    /// guard. When the attachment was detached while its stream was still
    /// running, this is where the manager can finally drop the registration:
    /// the #3590 busy guard is no longer needed once the stream has stopped.
    pub async fn unlock(&self) {
        self.rs.streaming.unlock();
        self.sm.finish_detach(&self.session_id, &self.rs).await;
    }

    /// Go `RuntimeAttachment.Detach` (session_manager.go:589): releases this
    /// attachment — the attach context is cancelled, the recall handler and
    /// the follow-up injector/key cache are unregistered, and the event log
    /// is torn down, while the persisted session and its history are left
    /// alone. It is idempotent.
    ///
    /// Detach is scoped to the attachment it is called on: a same-ID
    /// AttachRuntime replaces the registration, so a stale cleanup for the
    /// old attachment must not touch the replacement — Detach no-ops unless
    /// this attachment is still the one registered for the session ID.
    ///
    /// The runtimeSessions entry is not dropped until the attachment's
    /// stream has stopped. AddMessage and UpdateMessage take their #3590
    /// busy decision from that entry, so deleting it while the old stream
    /// still holds the guard would let a REST edit interleave with the very
    /// stream it has to be rejected against. Until teardown the entry is
    /// marked closing, which also makes the owning run reject new work (see
    /// `runtime_active`).
    pub async fn detach(&self) {
        // Go takes sm.mux for the whole registration flip.
        {
            let _mux = self.sm.mux.lock().await;
            match self.sm.runtime_sessions.load(&self.session_id) {
                Some(current) if Arc::ptr_eq(&current, &self.rs) => {}
                // stale cleanup: the ID now belongs to a replacement attachment.
                _ => return,
            }
            if self
                .rs
                .closing
                .compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
                .is_err()
            {
                // an earlier Detach is already waiting for the stream to stop.
                return;
            }
            if let Some(cancel) = self.rs.cancel_token() {
                cancel.cancel();
            }
            self.rs.cancel_title_job();
            self.rs.runtime.set_recall_handler(None);
            self.sm.follow_up_injectors.delete(&self.session_id);
            self.sm.follow_up_keys.delete(&self.session_id);
            self.sm.detach_event_log(&self.session_id);
        }

        // With no stream in progress the attachment is gone right away;
        // otherwise the stream's unlock finishes the detach once the guard
        // is released.
        self.sm.finish_detach(&self.session_id, &self.rs).await;
    }
}

// Slice-2a tests (session_workingdir_test.go + the CreateSession tests of
// session_models_test.go) live in `session_manager/tests.rs`; slice 1's
// tests all live in `session_release/tests.rs`, mirroring Go's
// session_release_test.go, which holds every release/delete test.

#[path = "session_manager/agents.rs"]
mod agents;
pub(crate) use agents::agents_api_entry;

#[path = "session_manager/run.rs"]
mod run;
pub(crate) use run::api_title_source;

#[cfg(test)]
#[path = "session_manager/run_tests.rs"]
mod run_tests;

#[cfg(test)]
#[path = "session_manager/tests.rs"]
mod tests;
