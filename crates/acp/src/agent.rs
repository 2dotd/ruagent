//! Port of docker-agent `pkg/acp/agent.go` — the session path-resolution
//! slice (lines 1128-1218): `resolveSessionPath`, `defaultWorkingDir`,
//! `workspaceSnapshot`, `pathRoots`, `dedupePaths` and the acp-local
//! `resolveWorkingDir` normalizer.
//!
//! Chunk 3 adds the Agent layer: the `Agent` struct (lines 30-64), `NewAgent`
//! (line 310), `NewSession` RPC (lines 520-600), session lifecycle
//! (`sessionLifecycle`, `agentOperation`, `beginSessionConstruction`,
//! `finishOperation`), and the team-loading seam.
//!
//! Chunk 4 adds the Initialize/Authenticate/Cancel RPC handlers (agent.go:338,
//! authentication.go, agent.go:755) and the session turn machinery
//! (agent.go:88-99, 106-114): the connection seam (`SetAgentConnection`), the
//! auth-state fields, `runtimeConfig`, `isAuthenticationRequired`, and the
//! `host-credentials` auth-method surface.
//!
//! Chunk 5 wires the Prompt RPC (agent.go:773-801) onto the turn machinery
//! and run loop in [`crate::prompt`], plus the Logout RPC
//! (authentication.go:187-253, synchronous drain — its deviations are
//! documented at the handler). The load/replay path, the configuration RPCs
//! and the steering RPC remain staged (docs/port/acp.md).
//!
//! Deviations:
//! - Go's `a.sessions` map sits behind `a.mu`; callers of
//!   [`resolve_session_path`] must serialize access themselves (the pending
//!   acp `Agent` wraps it in a mutex, like the other state machines here).
//! - Go's `a.runConfig *config.RuntimeConfig` nil-check collapses into the
//!   empty-string working dir: a nil config and a config with an empty
//!   `WorkingDir` take the same branch (skip to the process cwd), so the
//!   seam takes `run_config_working_dir: &str`.
//! - Go's `os.Getwd` returns a `string`; [`std::env::current_dir`] returns a
//!   `PathBuf` and [`default_working_dir`] takes it lossy (same result unless
//!   the cwd is non-UTF-8, which Go's Getwd could not return either).
//! - The acp-local [`resolve_working_dir`] (Go `resolveWorkingDir`,
//!   agent.go:1208) is distinct from the runtime's workspace-provenance
//!   `ruagent_runtime::session::working_dir::resolve_working_dir` (Go
//!   `session.ResolveWorkingDir`); Go has the same name collision across
//!   packages, mirrored here by the module path.

use std::collections::{HashMap, HashSet};
use std::fmt;
use std::future::Future;
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, Weak};

use async_trait::async_trait;
use ruagent_configload::config::runtime::RuntimeConfig;
use ruagent_core::Context;
use ruagent_runtime::runtime::{LocalRuntime, Runtime};
use ruagent_runtime::session::store::Store;
use ruagent_runtime::session::{Session as RuntimeSession, SharedSession};
use ruagent_runtime::team::Team;
use ruagent_teamloader::loader::LoadResult;
use serde_json::json;
use tokio_util::sync::CancellationToken;

use crate::filesystem::{abs_path, clean, resolve_path_in_roots, FsPathError};
use crate::pathcase::normalize_path_for_comparison;
use crate::sdk::agent::{Agent as SdkAgent, AgentSideConnection};
use crate::sdk::errors::RequestError;
use crate::sdk::types_gen::*;
use crate::steering::TurnSteering;

// Re-export for convenience.
pub use ruagent_configload::config::source::DynSource;

// ---------------------------------------------------------------------------
// Session workspace state (Go acp `Session`, agent.go:69-79)
// ---------------------------------------------------------------------------

/// The path-resolution subset of the Go acp `Session` (agent.go:69-79):
/// `workingDir`, `additionalDirs` and `sess` (only `sess.WorkingDir` is
/// read, as the fallback root). The pending acp `Session` embeds this and
/// owns the rest (runtime, steering, usage, ...).
#[derive(Debug, Clone)]
pub struct SessionWorkspace {
    /// Go `s.workingDir`.
    pub working_dir: String,
    /// Go `s.additionalDirs`.
    pub additional_dirs: Vec<String>,
    /// Go `s.sess`: the runtime session; `None` mirrors a nil `*Session`.
    pub session: Option<RuntimeSession>,
}

// ---------------------------------------------------------------------------
// workspaceSnapshot / pathRoots / dedupePaths (agent.go:1170-1206)
// ---------------------------------------------------------------------------

/// Go `(s *Session).workspaceSnapshot` (agent.go:1170): the session's
/// working dir — falling back to the runtime session's `WorkingDir` when
/// the acp field is empty — plus a clone of the additional dirs.
pub fn workspace_snapshot(
    working_dir: &str,
    session: Option<&RuntimeSession>,
    additional_dirs: &[String],
) -> (String, Vec<String>) {
    let mut snapshot = working_dir.to_string();
    if snapshot.is_empty() {
        if let Some(sess) = session {
            snapshot = sess.working_dir.clone();
        }
    }
    (snapshot, additional_dirs.to_vec())
}

/// Go `dedupePaths` (agent.go:1194): drop empties, clean each path, and
/// keep the first occurrence per case-normalized comparison key.
pub fn dedupe_paths(paths: &[String]) -> Vec<String> {
    let mut seen = HashSet::with_capacity(paths.len());
    let mut result = Vec::with_capacity(paths.len());
    for path in paths {
        if path.is_empty() {
            continue;
        }
        let cleaned = clean(path);
        if seen.insert(normalize_path_for_comparison(&cleaned)) {
            result.push(cleaned);
        }
    }
    result
}

/// Go `(s *Session).pathRoots` (agent.go:1179): the working dir (session
/// field, else the runtime session's, else `fallback_working_dir`) plus the
/// deduplicated additional dirs as the roots `resolvePathInRoots` may place
/// a path in. The empty working dir is skipped as a root.
pub fn path_roots(
    working_dir: &str,
    session: Option<&RuntimeSession>,
    additional_dirs: &[String],
    fallback_working_dir: &str,
) -> (String, Vec<String>) {
    // Go: `workingDir = cmp.Or(workingDir, fallbackWorkingDir)`.
    let (mut working_dir, additional_dirs) =
        workspace_snapshot(working_dir, session, additional_dirs);
    if working_dir.is_empty() {
        working_dir = fallback_working_dir.to_string();
    }

    let mut roots = Vec::with_capacity(1 + additional_dirs.len());
    if !working_dir.is_empty() {
        roots.push(working_dir.clone());
    }
    roots.extend(additional_dirs.iter().cloned());
    (working_dir, dedupe_paths(&roots))
}

// ---------------------------------------------------------------------------
// resolveWorkingDir / defaultWorkingDir (agent.go:1152, 1208)
// ---------------------------------------------------------------------------

/// Errors of [`resolve_working_dir`]; `Display` mirrors the Go
/// `fmt.Errorf` messages (tests assert on substrings).
#[derive(Debug)]
pub enum ResolveWorkingDirError {
    /// Go: `fmt.Errorf("invalid working directory: %w", err)`
    /// (agent.go:1216).
    InvalidWorkingDir(std::io::Error),
}

impl fmt::Display for ResolveWorkingDirError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidWorkingDir(e) => write!(f, "invalid working directory: {e}"),
        }
    }
}

impl std::error::Error for ResolveWorkingDirError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::InvalidWorkingDir(e) => Some(e),
        }
    }
}

/// Go `resolveWorkingDir` (agent.go:1208) — the acp-local normalizer:
/// trim, absolute-ify, clean. An empty (or blank) input normalizes to the
/// empty string without error.
pub fn resolve_working_dir(cwd: &str) -> Result<String, ResolveWorkingDirError> {
    // Go: `wd := strings.TrimSpace(cwd); if wd == "" { return "", nil }`.
    let wd = cwd.trim();
    if wd.is_empty() {
        return Ok(String::new());
    }
    let abs_wd = abs_path(wd).map_err(ResolveWorkingDirError::InvalidWorkingDir)?;
    Ok(clean(&abs_wd))
}

/// Go `(a *Agent).defaultWorkingDir` (agent.go:1152): the run-config
/// working dir when it normalizes, else the process cwd (itself
/// normalized; the raw cwd on normalization failure, empty when the cwd
/// cannot be read).
pub fn default_working_dir(run_config_working_dir: &str) -> String {
    if !run_config_working_dir.is_empty() {
        if let Ok(wd) = resolve_working_dir(run_config_working_dir) {
            return wd;
        }
    }
    let cwd = match std::env::current_dir() {
        Ok(cwd) => cwd,
        Err(_) => return String::new(),
    };
    let cwd = cwd.to_string_lossy().into_owned();
    match resolve_working_dir(&cwd) {
        Ok(wd) => wd,
        Err(_) => cwd,
    }
}

// ---------------------------------------------------------------------------
// resolveSessionPath (agent.go:1140)
// ---------------------------------------------------------------------------

/// Errors of [`resolve_session_path`]; `Display` mirrors the Go
/// `fmt.Errorf` messages (tests assert on substrings).
#[derive(Debug)]
pub enum ResolveSessionPathError {
    /// Go: `fmt.Errorf("session %s not found", sessionID)` (agent.go:1146).
    SessionNotFound(String),
    /// The error of Go `resolvePathInRoots` (agent.go:1149).
    Path(FsPathError),
}

impl fmt::Display for ResolveSessionPathError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::SessionNotFound(id) => write!(f, "session {id} not found"),
            Self::Path(e) => write!(f, "{e}"),
        }
    }
}

impl std::error::Error for ResolveSessionPathError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::SessionNotFound(_) => None,
            Self::Path(e) => Some(e),
        }
    }
}

/// Go `(a *Agent).resolveSessionPath` (agent.go:1140): look the session up
/// in the agent's map, compute its path roots against
/// [`default_working_dir`], and resolve `user_path` inside them. Go's nil
/// session becomes a [`ResolveSessionPathError::SessionNotFound`]; the
/// containment check is the ported [`resolve_path_in_roots`].
pub fn resolve_session_path(
    sessions: &HashMap<String, SessionWorkspace>,
    run_config_working_dir: &str,
    session_id: &str,
    user_path: &str,
) -> Result<String, ResolveSessionPathError> {
    let Some(acp_sess) = sessions.get(session_id) else {
        return Err(ResolveSessionPathError::SessionNotFound(
            session_id.to_string(),
        ));
    };
    let (working_dir, roots) = path_roots(
        &acp_sess.working_dir,
        acp_sess.session.as_ref(),
        &acp_sess.additional_dirs,
        &default_working_dir(run_config_working_dir),
    );
    let roots: Vec<&str> = roots.iter().map(String::as_str).collect();
    resolve_path_in_roots(user_path, &working_dir, &roots).map_err(ResolveSessionPathError::Path)
}

// ---------------------------------------------------------------------------
// Agent layer (Go agent.go:30-64, 310-600)
// ---------------------------------------------------------------------------

/// Go `Session` (agent.go:69-100): the ACP session wrapper owning the
/// runtime session, team, runtime, and lifecycle state.
pub struct Session {
    /// Go `s.id`: the ACP session ID.
    pub id: String,
    /// Go `s.sess`: the runtime session, shared with the runtime (the
    /// runtime and the agent mutate the same session, as in Go).
    pub shared_session: SharedSession,
    /// Go `s.rt`: the runtime (Go's `runtime.Runtime` interface — the trait
    /// object keeps the session runtime injectable in tests, like Go's
    /// `fakeRuntime`).
    pub runtime: Option<Arc<dyn Runtime>>,
    /// Go `s.team`: the session's team.
    pub team: Option<Arc<Team>>,
    /// Go `s.workingDir`: the session's working directory.
    pub working_dir: String,
    /// Go `s.additionalDirs`: additional directories.
    pub additional_dirs: Vec<String>,
    /// Go `s.closed`: whether the session is closed.
    pub closed: bool,
    /// Go `s.turns` (agent.go:88): a one-permit semaphore — the live turn
    /// holds the only permit (Go `initTurns` fills the channel with one
    /// token, agent.go:170-175). [`TurnSteering`] steers hand off between
    /// turns; the prompt chunk admits turns through it. `Arc`: the turn
    /// admission acquires an owned permit (Go's channel receive).
    pub turns: Arc<tokio::sync::Semaphore>,
    /// Go `s.cancel` (agent.go:89): the live turn's cancellation token.
    pub turn_cancel: Mutex<Option<CancellationToken>>,
    /// Go `s.generation` (agent.go:90): monotonic turn generation.
    pub generation: AtomicU64,
    /// Go `s.steering` (agent.go:91).
    pub steering: Mutex<TurnSteering>,
    /// Go `s.loading` (agent.go:93): set while a load replay is in flight;
    /// turn reservations refuse while it holds (agent.go:222-224).
    pub loading: AtomicBool,
    /// Go `s.failed` (agent.go:94): sticky turn-reservation failure.
    pub failed: Mutex<Option<RequestError>>,
    /// Go's `s.mu` section for the turn machinery (reserve/admit/clear,
    /// agent.go:204-306): the Rust port splits session state across typed
    /// fields; this mutex serializes their combined critical sections
    /// (prompt.rs module docs).
    pub turn_lock: Mutex<()>,
    /// Go `usage UsageTracker` (usage.go): the run loop records/retains
    /// usage through it (prompt.rs `runAgent`).
    pub usage: Mutex<crate::usage::UsageTracker>,
    /// Go `titleOrder` (agent.go:96): monotonic session-title updates
    /// seeded from the runtime session's title state (prompt.rs).
    pub title_order: Mutex<ruagent_runtime::session::TitleOrder>,
    /// Go `s.commandMu` (agent.go:90): serializes `available_commands`
    /// emission against the configuration refresh and resume replay that
    /// join it in later chunks; this chunk only `runAgent`'s initial
    /// emission takes it. A tokio mutex because Go holds the lock across
    /// the (awaited) send — a std guard would make the future !Send.
    pub command_lock: tokio::sync::Mutex<()>,
}

impl Session {
    /// Go `(*Session).cancelTurn` (agent.go:106-114): cancel the live turn's
    /// token; `Cancel` (agent.go:755) calls this for a registered session.
    ///
    /// Deviation: Go also runs `endSteeringLocked` under `s.mu` here; the
    /// Rust prompt chunk resets steering state in the turn teardown
    /// ([`TurnSteering::finish`]) instead — a cancelled token fails the
    /// reservation's context check, so no steer can start a new turn either
    /// way.
    pub fn cancel_turn(&self) {
        let cancel = self.turn_cancel.lock().unwrap().clone();
        if let Some(cancel) = cancel {
            cancel.cancel();
        }
    }
}

/// Go `sessionLifecycle` (lifecycle.go:10-19): tracks session lifecycle state.
#[allow(dead_code)]
struct SessionLifecycle {
    id: String,
    new_root: bool,
    closing: bool,
    active: i32,
    done: tokio::sync::watch::Sender<()>,
}

/// Go `agentOperation` (lifecycle.go:21-26): tracks an in-flight operation.
#[allow(dead_code)]
struct AgentOperation {
    lifecycle: Option<Arc<SessionLifecycle>>,
}

/// Go `a.loadTeam func(context.Context, string) (*teamloader.LoadResult, error)`
/// (agent.go:39): the team-loading seam. The Rust team loader is async, so
/// the seam boxes the future (the crate's convention for async seams).
pub type LoadTeamFuture = Pin<Box<dyn Future<Output = anyhow::Result<LoadResult>> + Send>>;
pub type LoadTeam = Arc<dyn Fn(Context, String) -> LoadTeamFuture + Send + Sync>;

/// Go `Agent` (agent.go:30-64): the ACP agent managing sessions and team loading.
#[allow(dead_code)]
pub struct Agent {
    /// Go `a.agentSource`: the agent source configuration.
    agent_source: Option<DynSource>,
    /// Go `a.runConfig`: the runtime configuration. Crate-visible: the
    /// prompt chunk's resource-link client reads its working dir.
    pub(crate) run_config: ruagent_configload::config::runtime::RuntimeConfig,
    /// Go `a.sessionStore`: the session store.
    session_store: Arc<dyn Store>,
    /// Go `a.sessions`: the session map. Crate-visible: the prompt
    /// chunk's resource-link client resolves session paths through it.
    pub(crate) sessions: Mutex<HashMap<String, Arc<Session>>>,
    /// Go `a.team` (agent.go:41): the initialization validation team —
    /// sessions load their own teams. Interior mutability: Initialize and
    /// Authenticate set it (agent.go:395, authentication.go:172).
    team: Mutex<Option<Arc<Team>>>,
    /// Go `a.conn` (agent.go:36): the ACP connection for outbound session
    /// updates; `SetAgentConnection` (agent.go:332) sets it after the
    /// connection exists. The elicitation side (`a.elicitationConn`) is
    /// unported (docs/port/acp.md). Crate-visible: the prompt chunk's
    /// `sendUpdate`/permission round-trips write through it.
    ///
    /// `Weak` not `Arc`: the connection's dispatcher graph owns the agent,
    /// so a strong back-reference would be an unbreakable `Arc` cycle (the
    /// Go SDK relies on GC for the equivalent). See `set_agent_connection`.
    pub(crate) conn: Mutex<Option<Weak<AgentSideConnection>>>,
    /// Go `a.clientFS` (agent.go:37): the client's filesystem capabilities,
    /// set by Initialize. Crate-visible: the prompt chunk's resource-link
    /// client checks `read_text_file`.
    pub(crate) client_fs: Mutex<FileSystemCapabilities>,
    /// Go `a.clientTerminal` (agent.go:38): set from the client's initialize
    /// capabilities. The toolset registry (registry.go) reads it
    /// per CreateTool.
    client_terminal: AtomicBool,
    /// Go `a.clientElicitation` (agent.go:39): the client's elicitation
    /// capabilities, set by Initialize.
    client_elicitation: Mutex<Option<ElicitationCapabilities>>,
    /// Go `a.loadTeam`: the team-loading seam. Go assigns the closure inside
    /// `NewAgent` (agent.go:320-326); Rust wires it after construction —
    /// `run.rs` needs the `Arc<Agent>` first because the ACP toolset registry
    /// holds a weak handle back to the agent (registry.go:23-26) — hence the
    /// `OnceLock` rather than a plain field.
    load_team: std::sync::OnceLock<LoadTeam>,
    /// Go `a.stopped`: whether the agent is stopped.
    stopped: Mutex<bool>,
    /// Go `a.initializing`: whether initialization is in progress.
    initializing: Mutex<bool>,
    /// Go `a.initialized`: whether initialization has completed.
    initialized: Mutex<bool>,
    /// Go `a.credentialRefresh` (agent.go:47): set when a later
    /// credential-bearing reload is due (agent.go:430,
    /// authentication.go:309) to force the next Authenticate to reload.
    credential_refresh: Mutex<bool>,
    /// Go `a.authBlocked` (agent.go:48): the last team load failed with an
    /// auth-required error; Authenticate must succeed before prompts run.
    auth_blocked: Mutex<bool>,
    /// Go `a.authenticating` (agent.go:49): non-nil while Authenticate
    /// reloads the team (the Go value is the operation handle; the pending
    /// lifecycle port owns operations, so a flag carries the guard).
    authenticating: Mutex<bool>,
    /// Go `a.logout` (agent.go:50): non-nil once a Logout ran — the flag
    /// stands in for the logout-operation handle (the pending lifecycle
    /// port owns operations). [`Agent::authentication_error_locked`] and
    /// the Logout idempotency branch read it.
    logging_out: Mutex<bool>,
    /// Go `a.authRunConfig` (agent.go:52): the config a successful
    /// Authenticate reloaded with; [`Agent::runtime_config`] prefers it.
    auth_run_config: Mutex<Option<RuntimeConfig>>,
}

impl Agent {
    /// Go `NewAgent` (agent.go:310-328): create a new ACP agent.
    pub fn new(
        agent_source: Option<DynSource>,
        run_config: ruagent_configload::config::runtime::RuntimeConfig,
        session_store: Arc<dyn Store>,
    ) -> Self {
        Self {
            agent_source,
            run_config,
            session_store,
            sessions: Mutex::new(HashMap::new()),
            team: Mutex::new(None),
            conn: Mutex::new(None),
            client_fs: Mutex::new(FileSystemCapabilities::default()),
            client_terminal: AtomicBool::new(false),
            client_elicitation: Mutex::new(None),
            // Unset seam: `NewAgent` errors at NewSession time ("team
            // loading not configured"), like a Go embedder that never
            // assigns `a.loadTeam`. `run.rs` and the tests set it.
            load_team: std::sync::OnceLock::new(),
            stopped: Mutex::new(false),
            initializing: Mutex::new(false),
            initialized: Mutex::new(false),
            credential_refresh: Mutex::new(false),
            auth_blocked: Mutex::new(false),
            authenticating: Mutex::new(false),
            logging_out: Mutex::new(false),
            auth_run_config: Mutex::new(None),
        }
    }

    /// Go `a.clientTerminal` (agent.go:38), read under `a.mu` by the
    /// toolset registry's CreateTool (registry.go:31-33). Set by the
    /// Initialize RPC once ported.
    pub fn client_terminal(&self) -> bool {
        self.client_terminal.load(Ordering::Acquire)
    }

    /// Go `a.clientTerminal = ...` under `a.mu` (Initialize, agent.go:384):
    /// the Initialize chunk sets it from the client capabilities; exposed
    /// separately so the registry's client-terminal branches are testable.
    pub fn set_client_terminal(&self, terminal: bool) {
        self.client_terminal.store(terminal, Ordering::Release);
    }

    /// Go `SetAgentConnection` (agent.go:332-335): the outbound connection
    /// `sendUpdate` writes session notifications to. Go also clears
    /// `a.elicitationConn` here; that transport is unported (module docs).
    ///
    /// Stores a `Weak` back-reference: the connection's handler graph owns
    /// the agent (`AgentDispatcher`/`AgentExtensionBridge` hold it), so a
    /// strong field here would form an `Arc` cycle (agent ↔ connection) that
    /// outlives `run` and keeps the transport's writer alive — the Go SDK's
    /// GC hides the equivalent cycle. Callers hold an `Arc` for the
    /// connection's lifetime; readers upgrade only while it is still up.
    pub fn set_agent_connection(&self, conn: &Arc<AgentSideConnection>) {
        *self.conn.lock().unwrap() = Some(Arc::downgrade(conn));
    }

    /// Go `(*Agent).runtimeConfig` (authentication.go:49-61): the context's
    /// auth config when Authenticate injected one, else the last successful
    /// auth config, else the agent's own. Rust has no nil `*RuntimeConfig` —
    /// [`RuntimeConfig::default`] stands in for Go's `&config.RuntimeConfig{}`.
    fn runtime_config(&self, ctx: &Context) -> RuntimeConfig {
        if let Some(rc) = ctx.value::<RuntimeConfig>() {
            return rc.clone_config();
        }
        if let Some(rc) = self.auth_run_config.lock().unwrap().as_ref() {
            return rc.clone_config();
        }
        self.run_config.clone_config()
    }

    /// Set the team-loading seam. Go builds the closure inline in
    /// `NewAgent` (defaults + ACP toolset registry + working dir); the seam
    /// keeps the injection point for `run.rs` and tests. Returns false when
    /// already set (the seam is one-shot, like Go's single assignment).
    pub fn set_load_team<F, Fut>(&self, f: F) -> bool
    where
        F: Fn(Context, String) -> Fut + Send + Sync + 'static,
        Fut: Future<Output = anyhow::Result<LoadResult>> + Send + 'static,
    {
        self.load_team
            .set(Arc::new(move |ctx, working_dir| {
                Box::pin(f(ctx, working_dir))
            }))
            .is_ok()
    }

    /// Set the team-loading seam before the agent is shared (tests, and any
    /// caller that does not need the post-`Arc` wiring `run.rs` uses).
    pub fn with_load_team<F, Fut>(self, f: F) -> Self
    where
        F: Fn(Context, String) -> Fut + Send + Sync + 'static,
        Fut: Future<Output = anyhow::Result<LoadResult>> + Send + 'static,
    {
        assert!(self.set_load_team(f), "load_team configured twice");
        self
    }

    /// Go `(*Agent).NewSession` (agent.go:520-600): create a new ACP session.
    pub async fn new_session(
        &self,
        ctx: &Context,
        cwd: String,
    ) -> Result<NewSessionResponse, NewSessionError> {
        tracing::debug!(cwd = %cwd, "ACP NewSession called");

        // Go: resolveWorkingDir(params.Cwd) + validateWorkingDir — staged:
        // the normalizer is ported but NewSession still passes cwd through
        // (the request-level validation lands with the full RPC surface).
        //
        // Go: sess := session.New(session.WithWorkingDir(workingDir)).
        let shared = RuntimeSession::new().with_working_dir(&cwd).shared();
        let session_id = shared.read().unwrap().id.clone();

        // Go: beginSessionConstruction — the lifecycle/operation tracking
        // lands with the full lifecycle port; the seam keeps the shape.
        let lifecycle = Arc::new(SessionLifecycle {
            id: session_id.clone(),
            new_root: true,
            closing: false,
            active: 0,
            done: tokio::sync::watch::channel(()).0,
        });
        let _op = AgentOperation {
            lifecycle: Some(lifecycle),
        };

        // Go: a.newRuntime(ctx, sess.ID, workingDir, servers) — loadTeam is
        // the seam (Go's closure calls teamloader.LoadWithConfig with the ACP
        // toolset registry); the runtime is session-owned, per-session team.
        // Go's LoadWithConfig reads a.runtimeConfig(ctx) (agent.go:325); the
        // Rust seam takes the config as a context value instead.
        let load_team = self
            .load_team
            .get()
            .ok_or_else(|| NewSessionError::Runtime("team loading not configured".to_string()))?;
        let load_ctx = ctx.clone().with_value(self.runtime_config(ctx));
        let load_result = load_team(load_ctx, cwd.clone())
            .await
            .map_err(|e| NewSessionError::Runtime(format!("failed to load session team: {e}")))?;

        let team = load_result
            .team
            .ok_or_else(|| NewSessionError::Runtime("agent file produced no team".to_string()))?;

        let default_agent = team.default_agent().map_err(|e| {
            NewSessionError::Runtime(format!("failed to resolve default agent: {e}"))
        })?;

        let runtime = LocalRuntime::builder((*team).clone())
            .with_current_agent(default_agent.name().to_string())
            .with_session_store(self.session_store.clone())
            .build()
            .map_err(|e| NewSessionError::Runtime(format!("creating runtime: {e}")))?;
        // Go's `s.rt` is the Runtime interface: hand the trait object to the
        // session (tests inject their own fake).
        let runtime = Arc::new(runtime) as Arc<dyn Runtime>;

        // Go (agent.go:571-576): copy the default agent's limits onto the
        // session, then SetTitle("ACP Session " + sess.ID).
        {
            let mut s = shared.write().unwrap();
            s.max_iterations = default_agent.max_iterations();
            s.max_consecutive_tool_calls = default_agent.max_consecutive_tool_calls();
            s.max_old_tool_call_tokens = default_agent.max_old_tool_call_tokens();
            s.max_tool_result_tokens = default_agent.max_tool_result_tokens();
            s.set_title(&format!("ACP Session {session_id}"));
        }

        // Go: a.sessionStore.AddSession(ctx, sess) (agent.go:578). The Go
        // store snapshots under the session's RLock; the Rust store is async,
        // so snapshot outside the await to avoid holding the guard.
        let snapshot = shared.read().unwrap().clone();
        self.session_store
            .add_session(&snapshot)
            .await
            .map_err(|e| NewSessionError::Runtime(format!("failed to persist session: {e}")))?;

        // Go: registerSessionIfAbsent (agent.go:586) — ErrAlreadyExists on a
        // duplicate root id. Go's registerSessionIfAbsent (agent.go:495-517)
        // also refuses a stopped agent and an auth-blocked one
        // (authenticationErrorLocked, agent.go:501) — the -32000 the wire
        // tests observe for session/new while blocked.
        if *self.stopped.lock().unwrap() {
            return Err(NewSessionError::Runtime("agent stopped".to_string()));
        }
        if let Err(auth_err) = self.authentication_error_locked() {
            return Err(NewSessionError::AuthRequired(auth_err));
        }
        {
            let mut sessions = self.sessions.lock().unwrap();
            if sessions.values().any(|s| s.id == session_id) {
                return Err(NewSessionError::Runtime(
                    "session already exists".to_string(),
                ));
            }
            let acp_sess = Arc::new(Session {
                id: session_id.clone(),
                shared_session: shared,
                runtime: Some(runtime),
                team: Some(team),
                working_dir: cwd,
                additional_dirs: Vec::new(),
                closed: false,
                turns: Arc::new(tokio::sync::Semaphore::new(1)),
                turn_cancel: Mutex::new(None),
                generation: AtomicU64::new(0),
                steering: Mutex::new(TurnSteering::new()),
                loading: AtomicBool::new(false),
                failed: Mutex::new(None),
                turn_lock: Mutex::new(()),
                usage: Mutex::new(crate::usage::UsageTracker::new(session_id.clone())),
                title_order: Mutex::new(ruagent_runtime::session::TitleOrder::default()),
                command_lock: tokio::sync::Mutex::new(()),
            });
            sessions.insert(session_id.clone(), acp_sess);
        }

        // Go agent.go:597: refreshCommands — the initial available-commands
        // emission for the new session (a no-op without a connection).
        if let Some(acp_sess) = self.get_session(&session_id) {
            self.refresh_commands(ctx, &acp_sess).await;
        }

        // Go returns `acp.NewSessionResponse{SessionId, ConfigOptions,
        // Modes}`; the configuration snapshot (agent.go:585) lands with the
        // configuration.go chunk, so Options/Modes stay empty.
        Ok(NewSessionResponse {
            meta: None,
            config_options: Vec::new(),
            modes: None,
            session_id,
        })
    }

    /// Get a session by ID (for testing).
    pub fn get_session(&self, id: &str) -> Option<Arc<Session>> {
        let sessions = self.sessions.lock().unwrap();
        sessions.get(id).cloned()
    }

    /// Go `(*Agent).Stop` (lifecycle.go:211): stop the agent.
    pub async fn stop(&self, _ctx: &Context) -> Result<(), StopError> {
        let mut stopped = self.stopped.lock().unwrap();
        if *stopped {
            return Ok(());
        }
        *stopped = true;
        drop(stopped);

        // TODO: wait for pending operations, close sessions.
        // For now, just mark as stopped.

        Ok(())
    }

    /// Go `authenticationErrorLocked` (authentication.go:40-45): the
    /// error every authenticated entry point (promptSession,
    /// registerSessionIfAbsent) refuses with while the agent is blocked,
    /// logging out, or authenticating.
    pub(crate) fn authentication_error_locked(&self) -> Result<(), RequestError> {
        let blocked = *self.auth_blocked.lock().unwrap();
        let logging_out = *self.logging_out.lock().unwrap();
        let authenticating = *self.authenticating.lock().unwrap();
        if blocked || logging_out || authenticating {
            return Err(host_credentials_required());
        }
        Ok(())
    }

    /// The load half of [`Agent::initialize`](SdkAgent::initialize)
    /// (agent.go:354-419), run between the initializing guard and its reset.
    async fn initialize_inner(
        &self,
        ctx: &Context,
        params: &InitializeRequest,
    ) -> Result<InitializeResponse, RequestError> {
        // Go: loadTeamSerialized(ctx, a.defaultWorkingDir()) — the gate that
        // serializes concurrent loads is unported (docs/port/acp.md).
        let load_team = self
            .load_team
            .get()
            .ok_or_else(|| internal_error("team loading not configured"))?;
        let working_dir = default_working_dir(&self.run_config.working_dir);
        let load_ctx = ctx.clone().with_value(self.runtime_config(ctx));
        let loaded = load_team(load_ctx, working_dir).await;

        // Go: a load error is tolerated only when it is auth-required; then
        // the agent initializes with authBlocked set (agent.go:361-364).
        let (load_result, load_err) = match loaded {
            Ok(lr) => (Some(lr), None),
            Err(e) => (None, Some(e)),
        };
        if let Some(err) = &load_err {
            if !is_authentication_required(err) {
                return Err(internal_error(&format!("failed to load teams: {err}")));
            }
        }

        // Go agent.go:365-380: the stopped/cancelled branch discards the
        // constructed team (cleanup staged); the capability snapshot and the
        // initialized/authBlocked/team updates land under a.mu.
        {
            let stopped = *self.stopped.lock().unwrap();
            if stopped || ctx.is_cancelled() {
                return Err(internal_error("context canceled"));
            }
            *self.client_fs.lock().unwrap() = params.client_capabilities.fs.clone();
            self.set_client_terminal(params.client_capabilities.terminal);
            *self.client_elicitation.lock().unwrap() =
                params.client_capabilities.elicitation.clone();
            *self.initialized.lock().unwrap() = true;
            *self.auth_blocked.lock().unwrap() = load_err.is_some();
            if let Some(lr) = &load_result {
                *self.team.lock().unwrap() = lr.team.clone();
            }
        }

        // Go agent.go:382-418: the response. Deviation: Go reads
        // `version.Version`; the Rust build embeds the crate version.
        let agent_title = "docker agent".to_string();
        Ok(InitializeResponse {
            meta: Some(HashMap::from([(
                STEERING_CAPABILITY_KEY.to_string(),
                json!({"supported": true}),
            )])),
            agent_capabilities: AgentCapabilities {
                meta: None,
                auth: AgentAuthCapabilities {
                    meta: None,
                    logout: Some(LogoutCapabilities::default()),
                },
                load_session: true,
                mcp_capabilities: McpCapabilities {
                    meta: None,
                    acp: false,
                    http: true,
                    sse: true,
                },
                nes: None,
                position_encoding: None,
                prompt_capabilities: PromptCapabilities {
                    meta: None,
                    audio: true,
                    embedded_context: true,
                    image: true,
                },
                providers: None,
                session_capabilities: SessionCapabilities {
                    meta: None,
                    additional_directories: Some(
                        SessionAdditionalDirectoriesCapabilities::default(),
                    ),
                    close: Some(SessionCloseCapabilities::default()),
                    delete: Some(SessionDeleteCapabilities::default()),
                    fork: None,
                    list: Some(SessionListCapabilities::default()),
                    resume: Some(SessionResumeCapabilities::default()),
                },
            },
            agent_info: Some(Implementation {
                meta: None,
                name: "docker agent".to_string(),
                title: Some(agent_title),
                version: env!("CARGO_PKG_VERSION").to_string(),
            }),
            auth_methods: host_credential_methods(),
            protocol_version: PROTOCOL_VERSION,
        })
    }

    /// The reload half of [`Agent::authenticate`](SdkAgent::authenticate)
    /// (authentication.go:139-190), run between the authenticating guard
    /// and its reset.
    async fn authenticate_inner(
        &self,
        ctx: &Context,
    ) -> Result<AuthenticateResponse, RequestError> {
        // Go: rc := a.runtimeConfig(ctx).CloneWithFreshEnvironment().
        let rc = self.runtime_config(ctx).clone_with_fresh_environment();
        if let Some(_err) = rc.env_files_error() {
            return Err(RequestError::internal_error(Some(json!({
                "error": "could not read configured credential files",
            }))));
        }
        let load_team = self
            .load_team
            .get()
            .ok_or_else(|| internal_error("team loading not configured"))?;
        // Go: ctx = context.WithValue(ctx, authRuntimeConfigKey{}, rc).
        let ctx = ctx.clone().with_value(rc.clone());
        let working_dir = default_working_dir(&self.run_config.working_dir);
        let loaded = load_team(ctx.clone(), working_dir).await;
        let loaded = match loaded {
            Ok(lr) => lr,
            Err(err) => {
                // Go authentication.go:150-161: cancellation wins, then the
                // auth-required mapping, then the internal error.
                if ctx.is_cancelled() {
                    return Err(RequestError::request_cancelled(None));
                }
                if is_authentication_required(&err) {
                    return Err(host_credentials_required());
                }
                return Err(RequestError::internal_error(Some(json!({
                    "error": "could not load agent configuration with configured credentials",
                }))));
            }
        };

        // Go authentication.go:162-176: the previous team is discarded
        // (cleanup staged — no session was constructed by this port yet),
        // then the stopped/logout/cancelled guard.
        {
            let stopped = *self.stopped.lock().unwrap();
            let logging_out = *self.logging_out.lock().unwrap();
            if stopped || logging_out || ctx.is_cancelled() {
                return Err(RequestError::request_cancelled(None));
            }
            *self.team.lock().unwrap() = loaded.team.clone();
            *self.auth_run_config.lock().unwrap() = Some(rc);
            *self.auth_blocked.lock().unwrap() = false;
            *self.credential_refresh.lock().unwrap() = false;
        }
        Ok(AuthenticateResponse { meta: None })
    }
}

/// Go `var _ acp.Agent = (*Agent)(nil)` (agent.go:66): the Rust SDK trait is
/// the dispatch surface `AgentSideConnection` drives.
///
/// Staged port: `new_session` delegates to [`Agent::new_session`]; the
/// remaining methods belong to the pending RPC-handler chunks
/// (Initialize/auth/prompt/steering/...) and answer with an internal error
/// naming the method, so a client that calls one learns the layer is not
/// wired yet instead of hanging. The optional-interface defaults
/// (`load_session`, experimental methods) stay `method_not_found`, like Go's
/// failed type assertions.
#[async_trait]
impl SdkAgent for Agent {
    /// Go `(*Agent).NewSession` (agent.go:520): validates the client MCP
    /// servers, then delegates. Go passes the validated servers into
    /// `newRuntime` (`prepareClientMCP`); that wiring lands with the MCP
    /// process/session chunk, so the validated list is dropped here.
    async fn new_session(
        &self,
        ctx: Context,
        params: NewSessionRequest,
    ) -> Result<NewSessionResponse, RequestError> {
        crate::mcp::validate_client_mcp_servers(params.mcp_servers.as_deref().unwrap_or(&[]))?;
        match self.new_session(&ctx, params.cwd).await {
            Ok(resp) => Ok(resp),
            Err(NewSessionError::AuthRequired(e)) => Err(e),
            Err(e) => Err(RequestError::internal_error(Some(
                serde_json::json!({"error": e.to_string()}),
            ))),
        }
    }

    /// Go `(*Agent).Initialize` (agent.go:338-419).
    async fn initialize(
        &self,
        ctx: Context,
        params: InitializeRequest,
    ) -> Result<InitializeResponse, RequestError> {
        tracing::debug!(
            client_version = params.protocol_version,
            "ACP Initialize called"
        );

        // Go agent.go:343-352: the guards under a.mu. Go's plain errors map
        // to internal errors through the Go SDK's dispatch; the Rust SDK
        // carries them as RequestErrors.
        {
            let stopped = *self.stopped.lock().unwrap();
            if stopped {
                return Err(internal_error("agent stopped"));
            }
            let initializing = *self.initializing.lock().unwrap();
            let initialized = *self.initialized.lock().unwrap();
            let team_loaded = self.team.lock().unwrap().is_some();
            if initialized || team_loaded || initializing {
                return Err(internal_error("agent already initialized or initializing"));
            }
        }
        *self.initializing.lock().unwrap() = true;
        // Go startOperationLocked/finishOperation (lifecycle.go:31-45) and the
        // stopped/cancelled discardSession branch (agent.go:366-374) belong to
        // the pending lifecycle port; the initializing flag carries the
        // re-entrancy guard until it lands.
        let result = self.initialize_inner(&ctx, &params).await;
        *self.initializing.lock().unwrap() = false;
        result
    }

    /// Go `(*Agent).Authenticate` (authentication.go:53-190).
    async fn authenticate(
        &self,
        ctx: Context,
        params: AuthenticateRequest,
    ) -> Result<AuthenticateResponse, RequestError> {
        // Go agent-side guard order (authentication.go:57-129). The logout
        // wait branch (:86-100), the `cleanupErr` check and the
        // pending/lifecycle checks are staged with the lifecycle port
        // (docs/port/acp.md); this port's Logout is synchronous, so the
        // wait branch has nothing to wait for when it runs.
        if ctx.is_cancelled() {
            return Err(RequestError::request_cancelled(None));
        }
        {
            let stopped = *self.stopped.lock().unwrap();
            let initialized = *self.initialized.lock().unwrap();
            if stopped || !initialized {
                return Err(RequestError::invalid_request(Some(json!({
                    "error": "agent is stopped or not initialized",
                }))));
            }
        }
        if params.method_id != HOST_CREDENTIALS_METHOD {
            return Err(RequestError::invalid_params(Some(json!({
                "error": "unknown authentication method",
            }))));
        }
        if *self.authenticating.lock().unwrap() {
            return Err(RequestError::invalid_request(Some(json!({
                "error": "authentication in progress",
            }))));
        }
        let blocked = *self.auth_blocked.lock().unwrap();
        let refresh = *self.credential_refresh.lock().unwrap();
        if !blocked && !refresh {
            // Go: the no-op success — nothing to refresh.
            return Ok(AuthenticateResponse { meta: None });
        }
        {
            let sessions = self.sessions.lock().unwrap();
            if !sessions.is_empty() {
                return Err(RequestError::invalid_request(Some(json!({
                    "error": "close loaded sessions before refreshing credentials",
                }))));
            }
        }
        // Go authentication.go:130-137: block before the reload starts and
        // drop the logout marker (a subsequent Authenticate is allowed),
        // then run it under the authenticating flag.
        *self.auth_blocked.lock().unwrap() = true;
        *self.logging_out.lock().unwrap() = false;
        *self.authenticating.lock().unwrap() = true;
        let result = self.authenticate_inner(&ctx).await;
        *self.authenticating.lock().unwrap() = false;
        result
    }

    /// Go `(*Agent).Logout` (authentication.go:187-253): revoke this
    /// connection's access — block prompts, drop the validation team, stop
    /// its toolsets under a detached 30s budget.
    ///
    /// Deviations (docs/port/acp.md):
    /// - Go runs the drain in a goroutine and waits on `logout.done`
    ///   (`waitForCleanup`, lifecycle.go:196); a concurrent second Logout
    ///   waits on the same handle. This port has no pending-operation
    ///   handles (the auth guards are flags), so the drain is synchronous:
    ///   a second call sees `logging_out` and skips straight to the return,
    ///   observationally equivalent once the first finished.
    /// - Go closes owned + lifecycle sessions (`closeSessionLocked`); the
    ///   session-close RPC chunk is staged, so sessions stay registered
    ///   (prompts are blocked by `authBlocked` regardless).
    /// - `cleanupErr` stickiness (authentication.go:236-238) is staged.
    /// - A ctx cancelled mid-cleanup: Go's `waitForCleanup` returns
    ///   `ctx.Err()` while the drain continues in the background; the
    ///   synchronous drain here completes first, then the cancellation
    ///   surfaces.
    async fn logout(&self, ctx: Context, _: LogoutRequest) -> Result<LogoutResponse, RequestError> {
        tracing::debug!("ACP Logout called");
        if ctx.is_cancelled() {
            return Err(RequestError::request_cancelled(None));
        }
        let stopped = *self.stopped.lock().unwrap();
        let initialized = *self.initialized.lock().unwrap();
        if stopped || !initialized {
            return Err(RequestError::invalid_request(Some(json!({
                "error": "agent is stopped or not initialized",
            }))));
        }
        // Go: `a.logout == nil` — first logout runs the drain; later calls
        // take the else branch (the handle is already set) and just wait.
        let first = {
            let mut logging_out = self.logging_out.lock().unwrap();
            if *logging_out {
                false
            } else {
                *logging_out = true;
                *self.auth_blocked.lock().unwrap() = true;
                true
            }
        };
        if first {
            let validation_team = self.team.lock().unwrap().clone();
            *self.team.lock().unwrap() = None;
            // Go: pending-operation cancel/join and the session closes are
            // staged (module docs); the drain left is the team's toolsets.
            let mut cleanup_err = None;
            if let Some(team) = validation_team {
                let cleanup_ctx = ctx.without_cancel();
                match tokio::time::timeout(
                    std::time::Duration::from_secs(30),
                    team.stop_tool_sets(&cleanup_ctx),
                )
                .await
                {
                    Ok(Ok(())) => {}
                    Ok(Err(err)) => {
                        tracing::warn!(%err, "logout team cleanup failed");
                        cleanup_err = Some(true);
                    }
                    Err(_) => {
                        tracing::warn!("logout team cleanup timed out");
                        cleanup_err = Some(true);
                    }
                }
            }
            *self.auth_run_config.lock().unwrap() = None;
            // Go: `logout.err != nil` → internal error; the joined cleanupErr
            // is staged, so only this drain's failure surfaces.
            if cleanup_err.is_some() {
                return Err(RequestError::internal_error(Some(json!({
                    "error": "connection cleanup failed",
                }))));
            }
        }
        // Go: `waitForCleanup(ctx, logout.done)` — the synchronous drain
        // finished; a cancellation that landed during it still surfaces.
        if ctx.is_cancelled() {
            return Err(RequestError::request_cancelled(None));
        }
        Ok(LogoutResponse { meta: None })
    }

    /// Go `(*Agent).Cancel` (agent.go:755-771): cancel the session's live
    /// turn; an unknown session is not an error (the notification may race
    /// a close).
    async fn cancel(&self, _ctx: Context, params: CancelNotification) -> Result<(), RequestError> {
        tracing::debug!(session_id = %params.session_id, "ACP Cancel called");
        if let Some(session) = self.get_session(&params.session_id) {
            session.cancel_turn();
        }
        Ok(())
    }

    /// Staged: the CloseSession handler is pending.
    async fn close_session(
        &self,
        _: Context,
        _: CloseSessionRequest,
    ) -> Result<CloseSessionResponse, RequestError> {
        Err(staged("session/close"))
    }

    /// Staged: the list.go RPC wiring is pending (core is ported).
    async fn list_sessions(
        &self,
        _: Context,
        _: ListSessionsRequest,
    ) -> Result<ListSessionsResponse, RequestError> {
        Err(staged("session/list"))
    }

    /// Go `(*Agent).Prompt` (agent.go:773-788): the auth-guarded session
    /// lookup, the turn reservation, then the turn itself (prompt.rs).
    async fn prompt(
        &self,
        ctx: Context,
        params: PromptRequest,
    ) -> Result<PromptResponse, RequestError> {
        tracing::debug!(session_id = %params.session_id, "ACP Prompt called");
        let acp_sess = self.prompt_session(&params.session_id)?;
        let turn = match Arc::clone(&acp_sess).begin_turn(&ctx).await {
            Ok(turn) => turn,
            Err(err) => return crate::prompt::turn_start_response(&params.session_id, err),
        };
        // Go: a.runTurn(acpSess, turn, a.promptInput(acpSess, params.Prompt))
        // — promptInput's dispatchCommand arm is staged (commands.go), so
        // the prompt blocks go straight through run_turn's buildUserMessage.
        self.run_turn(acp_sess, turn, params.prompt.unwrap_or_default())
            .await
    }

    /// Staged: the resume.go RPC wiring is pending (core is ported).
    async fn resume_session(
        &self,
        _: Context,
        _: ResumeSessionRequest,
    ) -> Result<ResumeSessionResponse, RequestError> {
        Err(staged("session/resume"))
    }

    /// Staged: configuration.go is pending.
    async fn set_session_config_option(
        &self,
        _: Context,
        _: SetSessionConfigOptionRequest,
    ) -> Result<SetSessionConfigOptionResponse, RequestError> {
        Err(staged("session/set_config_option"))
    }

    /// Staged: configuration.go is pending.
    async fn set_session_mode(
        &self,
        _: Context,
        _: SetSessionModeRequest,
    ) -> Result<SetSessionModeResponse, RequestError> {
        Err(staged("session/set_mode"))
    }
}

/// The staged answer for RPC handlers whose chunk has not landed: an
/// internal error naming the method.
fn staged(method: &str) -> RequestError {
    RequestError::internal_error(Some(serde_json::json!({
        "error": format!("{method} is not ported yet (staged ruagent-acp; see docs/port/acp.md)")
    })))
}

/// Go `hostCredentialsMethod` (authentication.go:17).
const HOST_CREDENTIALS_METHOD: &str = "host-credentials";

/// Go `steeringCapabilityKey` (steering.go:21): the initialize-response
/// `_meta` key advertising turn steering.
const STEERING_CAPABILITY_KEY: &str = "steering";

/// Go `acp.ProtocolVersionNumber` (acp-go-sdk v0.13.5): the only protocol
/// version this port speaks.
const PROTOCOL_VERSION: i64 = 1;

/// Go's plain `errors.New` answers (agent.go:345, 349) map to internal
/// errors through the Go SDK's dispatch; mirror that shape here.
fn internal_error(msg: &str) -> RequestError {
    RequestError::internal_error(Some(json!({"error": msg})))
}

/// Go `hostCredentialMethods` (authentication.go:19-22): the single
/// `host-credentials` auth method Initialize advertises.
fn host_credential_methods() -> Vec<AuthMethod> {
    let description = "Use credentials configured on the agent host. Configure keys or sign in outside ACP, then retry. This checks configuration availability, not remote token validity.";
    vec![AuthMethod::Agent(AuthMethodAgent {
        meta: None,
        id: HOST_CREDENTIALS_METHOD.to_string(),
        name: "Use configured host credentials".to_string(),
        description: Some(description.to_string()),
    })]
}

/// Go `hostCredentialsRequired` (authentication.go:24-26): the -32000
/// auth-required error every blocked entry point answers with.
fn host_credentials_required() -> RequestError {
    RequestError::auth_required(Some(json!({
        "methodId": HOST_CREDENTIALS_METHOD,
        "message": "Configure credentials on the agent host, then authenticate with host-credentials.",
    })))
}

/// Go `isAuthenticationRequired` (authentication.go:28-38): whether a team
/// load failure is recoverable through Authenticate. Deviation: Go also
/// matches an anonymous `MissingModelCredentials() bool` interface via
/// `errors.As`; the chain walk below covers the concrete error types the
/// loaders surface (`configload::Error` and `RequiredEnvError`).
fn is_authentication_required(err: &anyhow::Error) -> bool {
    use ruagent_configload::Error as ConfigError;
    err.chain().any(|e| {
        if let Some(cfg) = e.downcast_ref::<ConfigError>() {
            return match cfg {
                ConfigError::GatewayAuthentication => true,
                ConfigError::RequiredEnv(required) => required.missing_model_credentials,
                other => other.missing_model_credentials(),
            };
        }
        if let Some(required) = e.downcast_ref::<ruagent_platform::environment::RequiredEnvError>()
        {
            return required.missing_model_credentials;
        }
        false
    })
}

/// Errors from `NewSession`.
#[derive(Debug)]
pub enum NewSessionError {
    Runtime(String),
    /// Go `authenticationErrorLocked` (agent.go:501, via
    /// `registerSessionIfAbsent`): the -32000 auth-required error a
    /// blocked agent answers session/new with.
    AuthRequired(RequestError),
}

impl fmt::Display for NewSessionError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Runtime(msg) => write!(f, "{msg}"),
            Self::AuthRequired(e) => write!(f, "{e}"),
        }
    }
}

impl std::error::Error for NewSessionError {}

/// Errors from `Stop`.
#[derive(Debug)]
pub enum StopError {
    Timeout,
}

impl fmt::Display for StopError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Timeout => write!(f, "timeout waiting for operations"),
        }
    }
}

impl std::error::Error for StopError {}

#[cfg(test)]
#[path = "agent_tests.rs"]
mod agent_tests;
