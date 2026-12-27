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
use std::sync::{Arc, Mutex};

use ruagent_core::Context;
use ruagent_runtime::runtime::LocalRuntime;
use ruagent_runtime::session::store::Store;
use ruagent_runtime::session::{Session as RuntimeSession, SharedSession};
use ruagent_runtime::team::Team;
use ruagent_teamloader::loader::LoadResult;

use crate::filesystem::{abs_path, clean, resolve_path_in_roots, FsPathError};
use crate::pathcase::normalize_path_for_comparison;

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
    /// Go `s.rt`: the runtime.
    pub runtime: Option<LocalRuntime>,
    /// Go `s.team`: the session's team.
    pub team: Option<Arc<Team>>,
    /// Go `s.workingDir`: the session's working directory.
    pub working_dir: String,
    /// Go `s.additionalDirs`: additional directories.
    pub additional_dirs: Vec<String>,
    /// Go `s.closed`: whether the session is closed.
    pub closed: bool,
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

/// Go `Agent` (agent.go:30-64): the ACP agent managing sessions and team loading.
#[allow(dead_code)]
pub struct Agent {
    /// Go `a.agentSource`: the agent source configuration.
    agent_source: Option<DynSource>,
    /// Go `a.runConfig`: the runtime configuration.
    run_config: ruagent_configload::config::runtime::RuntimeConfig,
    /// Go `a.sessionStore`: the session store.
    session_store: Arc<dyn Store>,
    /// Go `a.sessions`: the session map.
    sessions: Mutex<HashMap<String, Arc<Session>>>,
    /// Go `a.team`: the initialization validation team.
    team: Option<Arc<Team>>,
    /// Go `a.loadTeam`: the team-loading seam.
    load_team: Box<dyn Fn(Context, String) -> anyhow::Result<LoadResult> + Send + Sync>,
    /// Go `a.stopped`: whether the agent is stopped.
    stopped: Mutex<bool>,
    /// Go `a.initializing`: whether initialization is in progress.
    initializing: Mutex<bool>,
    /// Go `a.initialized`: whether initialization has completed.
    initialized: Mutex<bool>,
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
            team: None,
            load_team: Box::new(|_ctx, _working_dir| {
                // Default seam: no-op, returns empty team.
                // Tests override this.
                Err(anyhow::anyhow!("team loading not configured"))
            }),
            stopped: Mutex::new(false),
            initializing: Mutex::new(false),
            initialized: Mutex::new(false),
        }
    }

    /// Override the team-loading seam (for tests).
    pub fn with_load_team<F>(mut self, f: F) -> Self
    where
        F: Fn(Context, String) -> anyhow::Result<LoadResult> + Send + Sync + 'static,
    {
        self.load_team = Box::new(f);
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
        let load_result = (self.load_team)(ctx.clone(), cwd.clone())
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
        // duplicate root id.
        {
            let mut sessions = self.sessions.lock().unwrap();
            if sessions.values().any(|s| s.id == session_id) {
                return Err(NewSessionError::Runtime(
                    "session already exists".to_string(),
                ));
            }
            sessions.insert(
                session_id.clone(),
                Arc::new(Session {
                    id: session_id.clone(),
                    shared_session: shared,
                    runtime: Some(runtime),
                    team: Some(team),
                    working_dir: cwd,
                    additional_dirs: Vec::new(),
                    closed: false,
                }),
            );
        }

        // TODO: refreshCommands (agent.go:592) — pending.

        Ok(NewSessionResponse { session_id })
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
}

/// Go `NewSessionResponse` (acp-go-sdk types_gen.go:3280).
#[derive(Debug, Clone)]
pub struct NewSessionResponse {
    pub session_id: String,
}

/// Errors from `NewSession`.
#[derive(Debug)]
pub enum NewSessionError {
    Runtime(String),
}

impl fmt::Display for NewSessionError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Runtime(msg) => write!(f, "{msg}"),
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
