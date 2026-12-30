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
use std::sync::{Arc, Mutex, RwLock, Weak};

use async_trait::async_trait;
use ruagent_configload::config::runtime::RuntimeConfig;
use ruagent_core::tools::ToolSet;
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

/// Go `validateWorkingDir` (agent.go:1221-1233): the path exists and is a
/// directory; the empty path validates (the caller falls back to the
/// default working dir). Deviation: Go wraps the `*fs.PathError` into the
/// "does not exist" message, so its text reads `... stat <path>: no such
/// file or directory`; Rust appends the `io::Error` Display instead —
/// identical prefix, differing OS-error suffix (the resume.rs convention).
pub fn validate_working_dir(working_dir: &str) -> Result<(), String> {
    if working_dir.is_empty() {
        return Ok(());
    }
    let info = std::fs::metadata(working_dir)
        .map_err(|e| format!("working directory does not exist: {e}"))?;
    if !info.is_dir() {
        return Err("working directory must be a directory".to_string());
    }
    Ok(())
}

/// Go `resolveAdditionalDirectories` (agent.go:1235-1255): trim, require
/// absolute, normalize, validate existence, dedupe. The error strings
/// mirror the Go `fmt.Errorf` calls (`%q` renders like Rust `{:?}` for
/// these inputs).
pub fn resolve_additional_directories(dirs: &[String]) -> Result<Vec<String>, String> {
    let mut resolved = Vec::with_capacity(dirs.len());
    for dir in dirs {
        let dir = dir.trim();
        if dir.is_empty() {
            continue;
        }
        if !is_abs_path(dir) {
            return Err(format!("additional directory must be absolute: {dir}"));
        }
        let abs_dir = resolve_working_dir(dir).map_err(|e| e.to_string())?;
        validate_working_dir(&abs_dir)
            .map_err(|e| format!("invalid additional directory {dir:?}: {e}"))?;
        resolved.push(abs_dir);
    }
    Ok(dedupe_paths(&resolved))
}

/// `filepath.IsAbs` (Go, agent.go:1241): the filesystem crate's absolute
/// probe.
fn is_abs_path(path: &str) -> bool {
    std::path::Path::new(path).is_absolute()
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
    /// Go `s.clientMCP`: stable per-session view whose generation is
    /// replaced by resume/load requests.
    pub(crate) client_mcp: Arc<crate::mcp::ClientMCPTools>,
    /// Go `s.workingDir`: the session's working directory.
    pub working_dir: String,
    /// Go `s.additionalDirs`: additional directories. `Mutex`: the
    /// reconnect commit (resume.go:87) assigns it under the session lock;
    /// Rust keeps the field behind interior mutability instead.
    pub additional_dirs: Mutex<Vec<String>>,
    /// Go `s.closed`: set by the close path ([`Session::mark_closed`]);
    /// turn reservations and reconnects refuse once it holds.
    pub closed: AtomicBool,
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
    /// Go `configEnabled` / `lastConfig` (agent.go:85-86).
    pub config: crate::configuration::SessionConfigState,
    /// Go `s.terminals` (agent.go:76): the client-terminal owner.
    pub terminals: Option<Arc<crate::terminal::TerminalManager>>,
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

    /// The synchronous half of Go `(*Session).close` (agent.go:116-127):
    /// mark the session closed and cancel its live turn. The asynchronous
    /// cleanup is [`Session::cleanup`].
    pub(crate) fn mark_closed(&self) {
        let _guard = self.turn_lock.lock().unwrap();
        self.closed.store(true, Ordering::Release);
        drop(_guard);
        self.cancel_turn();
    }

    /// The cleanup goroutine of Go `(*Session).close` (agent.go:144-167):
    /// retire client MCP immediately, start its transport shutdown, wait for
    /// the admitted turn (or load replay) to hand the turn token back, then
    /// stop the session team's toolsets under a detached 30s budget.
    pub(crate) async fn cleanup(&self, ctx: &Context) -> Result<(), String> {
        let terminals = self.terminals.clone().map(|terminals| {
            terminals.retire();
            tokio::spawn(async move { terminals.cleanup().await })
        });
        let mcp_close = self.client_mcp.generation().map(|generation| {
            generation.retire();
            let ctx = ctx.without_cancel();
            tokio::spawn(async move { generation.close(&ctx).await })
        });
        let _token = self.turns.acquire().await;
        let mut errors = Vec::new();
        if let Some(rt) = self.runtime.clone() {
            // Go `s.rt.Close()`; a test runtime may block in it.
            match tokio::task::spawn_blocking(move || rt.close()).await {
                Ok(Ok(())) => {}
                Ok(Err(err)) => errors.push(format!("closing ACP runtime: {err}")),
                Err(err) => errors.push(format!("closing ACP runtime: {err}")),
            }
        }
        if let Some(terminals) = terminals {
            match terminals.await {
                Ok(Ok(())) => {}
                Ok(Err(err)) => errors.push(err),
                Err(err) => errors.push(err.to_string()),
            }
        }
        if let Some(close) = mcp_close {
            match close.await {
                Ok(Ok(())) => {}
                Ok(Err(err)) => errors.push(err),
                Err(err) => errors.push(err.to_string()),
            }
        }
        if let Some(team) = self.team.as_ref() {
            let cleanup_ctx = ctx.without_cancel();
            match tokio::time::timeout(
                std::time::Duration::from_secs(30),
                team.stop_tool_sets(&cleanup_ctx),
            )
            .await
            {
                Ok(Ok(())) => {}
                Ok(Err(err)) => errors.push(format!("stopping ACP toolsets: {err}")),
                Err(_) => errors.push("stopping ACP toolsets: timed out".to_string()),
            }
        }
        if errors.is_empty() {
            Ok(())
        } else {
            Err(errors.join("; "))
        }
    }

    /// Go `(*Session).finishLoading` (replay.go:33-38): clear the load
    /// flag. The turn permit handback (`s.turns <- struct{}{}`) is the
    /// drop of the [`ReplayGuard`]'s owned permit — the two steps are
    /// ordered flag-first, like Go's under-`s.mu` pair.
    fn finish_loading(&self) {
        self.loading.store(false, Ordering::Release);
    }
}

/// Go's `release`/`finishLoading` pair (agent.go:716-726, replay.go:33-38):
/// holds the load's turn permit and the `loading` flag for the replay's
/// duration. Drop finishes the load (flag clear, then permit handback —
/// Go's deferred `release()`); [`ReplayGuard::release`] runs the same pair
/// early, for the cold path's !stored branch (agent.go:727-730) that hands
/// the session to the registered reconnect.
struct ReplayGuard {
    session: Arc<Session>,
    /// Go's received turn token: `None` once [`ReplayGuard::release`]
    /// handed it back (the token's return is the permit drop).
    permit: Option<tokio::sync::OwnedSemaphorePermit>,
}

impl ReplayGuard {
    fn new(session: Arc<Session>, permit: tokio::sync::OwnedSemaphorePermit) -> Self {
        Self {
            session,
            permit: Some(permit),
        }
    }

    /// Go's explicit `release()` before the !stored reconnect
    /// (agent.go:727-729): finish the load without waiting for the drop.
    fn release(&mut self) {
        self.session.finish_loading();
        self.permit = None;
    }
}

impl Drop for ReplayGuard {
    fn drop(&mut self) {
        // Go's deferred finishLoading: flag first, token second (the
        // permit drop follows the field teardown).
        self.session.finish_loading();
    }
}

/// Go `modelcatalog.Config` handed to `runtime.New` (agent.go:459-466):
/// the per-session model switcher behind the configuration selectors.
fn model_switcher(
    rc: &RuntimeConfig,
    load_result: &LoadResult,
    team: &Arc<Team>,
) -> Arc<ruagent_runtime::runtime::model_switcher::ModelSwitcher> {
    ruagent_runtime::runtime::model_switcher::ModelSwitcher::new(
        Arc::clone(team),
        ruagent_runtime::runtime::model_switcher::ModelSwitcherConfig {
            models: load_result.models.clone(),
            providers: load_result.providers.clone(),
            provider_registry: Arc::clone(&load_result.provider_registry),
            agent_default_models: load_result.agent_default_models.clone(),
            env_provider: rc.env_provider(),
            encrypted_config: load_result.encrypted_config.clone(),
            models_gateway: rc.models_gateway.clone(),
        },
    )
}

/// Go `rt.OnBackgroundEvent(acpSess.retainUsage)` (agent.go:486): usage
/// from background work still counts toward the session. Weak: the runtime
/// holding the handler is owned by the session.
fn attach_background_usage(s: &Arc<Session>) {
    let Some(rt) = s.runtime.as_ref() else {
        return;
    };
    let weak = Arc::downgrade(s);
    rt.on_background_event(Some(Arc::new(move |event| {
        if let Some(s) = weak.upgrade() {
            let sess = s.shared_session.read().ok();
            s.usage
                .lock()
                .unwrap()
                .retain_usage(&event, sess.as_deref());
        }
    })));
}

/// Go `newRuntime` adds the stable client-MCP view to every loaded agent,
/// filtered by that agent's read-only setting.
fn attach_client_mcp(team: &Team, client_mcp: &Arc<crate::mcp::ClientMCPTools>) {
    for agent in team.agents() {
        let read_only = team
            .agent_config(agent.name())
            .is_some_and(|config| config.read_only);
        let toolset: Arc<dyn ToolSet> = client_mcp.clone();
        agent.add_tool_set(ruagent_teamloader::readonly::with_read_only_filter(
            toolset, read_only,
        ));
    }
}

/// Go `sessionLifecycle.pending` + the per-operation cancel funcs of
/// `a.pending` (lifecycle.go:10-45), keyed per session id: the in-flight
/// reconnects a close must cancel and join.
#[derive(Default)]
struct SessionOperations {
    inner: Mutex<OperationSet>,
    idle: tokio::sync::Notify,
}

#[derive(Default)]
struct OperationSet {
    next: u64,
    tokens: HashMap<u64, CancellationToken>,
}

impl SessionOperations {
    /// Go `op.cancel()` for every operation of the lifecycle, then
    /// `lifecycle.pending.Wait()`.
    async fn cancel_and_join(&self) {
        loop {
            let idle = self.idle.notified();
            tokio::pin!(idle);
            idle.as_mut().enable();
            {
                let ops = self.inner.lock().unwrap();
                if ops.tokens.is_empty() {
                    return;
                }
                for token in ops.tokens.values() {
                    token.cancel();
                }
            }
            idle.await;
        }
    }
}

/// Go's `defer a.finishOperation(op)` (lifecycle.go:47-60): the drop
/// unregisters the operation and wakes a joining close.
pub(crate) struct OperationGuard {
    ops: Arc<SessionOperations>,
    id: u64,
}

impl Drop for OperationGuard {
    fn drop(&mut self) {
        let mut ops = self.ops.inner.lock().unwrap();
        ops.tokens.remove(&self.id);
        if ops.tokens.is_empty() {
            self.ops.idle.notify_waiters();
        }
    }
}

/// Go beginSessionConstruction's deletion refusal (lifecycle.go:92).
pub(crate) fn deletion_in_progress() -> RequestError {
    internal_error("session deletion in progress; retry after it finishes")
}

/// Go `errSessionClosed` (agent.go:104): a plain error — the Go SDK's
/// `toReqErr` maps it to an internal error.
fn session_closed() -> RequestError {
    internal_error("ACP session closed")
}

/// Go's busy answer (resume.go:153): `acp.NewInvalidRequest` with the
/// message as the data itself — a plain string, not an object (the SDK
/// passes `data any` through untouched).
fn reconnect_busy() -> RequestError {
    RequestError::invalid_request(Some(json!(
        "session has a running or pending prompt; retry resume after it finishes"
    )))
}

/// Go `acp.NewInvalidParams(err.Error())` (resume.go:45, agent.go:650,
/// 653): the data is the plain message string.
fn invalid_params_string(msg: &str) -> RequestError {
    RequestError::invalid_params(Some(json!(msg)))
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
    /// Go `a.sessionStore`: the session store. Crate-visible: the replay
    /// chunk re-reads the stored session through it (replay.go:52).
    pub(crate) session_store: Arc<dyn Store>,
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
    /// Weak self handle used by detached extension turns. It is installed
    /// with the agent-side connection, whose dispatcher already owns the
    /// matching `Arc<Agent>`.
    pub(crate) self_weak: std::sync::OnceLock<Weak<Agent>>,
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
    /// Go `a.lifecycles[sid].pending` (lifecycle.go): per-session
    /// in-flight reconnects, cancelled and joined by close/Stop.
    operations: Mutex<HashMap<String, Arc<SessionOperations>>>,
    /// Go `a.deletion` (delete.go): the single in-flight session deletion
    /// every other admission refuses behind. Crate-visible for delete.rs.
    pub(crate) deletion: Mutex<Option<Arc<crate::delete::SessionDeletion>>>,
    /// Go `a.owned` minus the registered sessions: closed sessions whose
    /// cleanup is still running, counted per id.
    pub(crate) closing: Arc<Mutex<HashMap<String, usize>>>,
    /// Go `a.loadGate` (lifecycle.go:122): one team load at a time, so a
    /// source read and its encrypted config belong to the same load.
    load_gate: tokio::sync::Mutex<()>,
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
            self_weak: std::sync::OnceLock::new(),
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
            operations: Mutex::new(HashMap::new()),
            deletion: Mutex::new(None),
            closing: Arc::new(Mutex::new(HashMap::new())),
            load_gate: tokio::sync::Mutex::new(()),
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
    pub fn set_agent_connection(self: &Arc<Self>, conn: &Arc<AgentSideConnection>) {
        let _ = self.self_weak.set(Arc::downgrade(self));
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

    /// Go `modelAuthenticationError` (authentication.go:254-313): provider
    /// constructors do not consistently type missing-key errors, so on a
    /// failed override check only its model requirements, using the same
    /// env snapshot. `Some` is the error to answer instead of the switch
    /// failure: a cancellation, or the auth-required error.
    pub(crate) async fn model_authentication_error(
        &self,
        ctx: &Context,
        switcher: &ruagent_runtime::runtime::model_switcher::ModelSwitcher,
        model_ref: &str,
    ) -> Option<RequestError> {
        use ruagent_config::latest;

        if ctx.is_cancelled() {
            return Some(crate::prompt::cancel_error());
        }
        let mut cfg = latest::Config::default();
        cfg.models = switcher.config().models.clone();
        cfg.providers = switcher.config().providers.clone();
        fn add(cfg: &mut latest::Config, seen: &mut HashSet<String>, model_ref: &str) -> bool {
            if model_ref.is_empty() {
                return true;
            }
            if !seen.insert(model_ref.to_string()) {
                return false;
            }
            let ok = add_ref(cfg, seen, model_ref);
            seen.remove(model_ref);
            ok
        }
        fn add_ref(cfg: &mut latest::Config, seen: &mut HashSet<String>, model_ref: &str) -> bool {
            let mut model_ref = model_ref.to_string();
            let mut model = cfg.models.get(&model_ref).cloned();
            if let Some(m) = &model {
                if m.provider.is_empty() && m.model.contains(',') {
                    model_ref = m.model.clone();
                    model = None;
                }
            }
            if model.is_none() && model_ref.contains(',') {
                return model_ref.split(',').all(|part| add(cfg, seen, part.trim()));
            }
            if model.is_none() {
                let Ok(parsed) = latest::parse_model_ref(&model_ref) else {
                    return false;
                };
                cfg.models.insert(model_ref.clone(), parsed);
            }
            cfg.agents.0.push(latest::AgentConfig {
                model: model_ref,
                ..Default::default()
            });
            true
        }
        if !add(&mut cfg, &mut HashSet::new(), model_ref) {
            return None;
        }
        let rc = self.runtime_config(ctx);
        let result = ruagent_configload::config::check_required_env_vars(
            ctx,
            &cfg,
            &rc.models_gateway,
            &rc.env_provider(),
            &[],
        )
        .await;
        if ctx.is_cancelled() {
            return Some(crate::prompt::cancel_error());
        }
        let err = anyhow::Error::new(result.err()?);
        if is_authentication_required(&err) {
            *self.credential_refresh.lock().unwrap() = true;
            return Some(host_credentials_required());
        }
        None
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
        self.new_session_with_servers(ctx, cwd, Vec::new(), &[])
            .await
    }

    async fn new_session_with_servers(
        &self,
        ctx: &Context,
        cwd: String,
        additional_dirs: Vec<String>,
        servers: &[crate::mcp::ClientMCPServer],
    ) -> Result<NewSessionResponse, NewSessionError> {
        tracing::debug!(cwd = %cwd, "ACP NewSession called");
        if self.deletion.lock().unwrap().is_some() {
            return Err(NewSessionError::Runtime(
                "session deletion in progress; retry after it finishes".to_string(),
            ));
        }

        // Go: sess := session.New(session.WithWorkingDir(workingDir)); the
        // RPC handler already resolved and validated the directories.
        let shared = RuntimeSession::new().with_working_dir(&cwd).shared();
        let session_id = shared.read().unwrap().id.clone();
        // Go beginSessionConstruction (agent.go:548): a close or deletion
        // of this id cancels the construction.
        let (op_ctx, _op) = self.start_operation(ctx, &session_id);
        let ctx = &op_ctx;
        self.begin_session_construction(ctx, &session_id)
            .map_err(|e| match e.code {
                -32000 => NewSessionError::AuthRequired(e),
                _ => NewSessionError::Runtime(
                    e.data
                        .as_ref()
                        .and_then(|d| d.get("error"))
                        .and_then(|v| v.as_str())
                        .map_or_else(|| e.to_string(), str::to_string),
                ),
            })?;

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
        let load_result = self
            .load_team_serialized(load_team, load_ctx, cwd.clone())
            .await
            .map_err(|e| NewSessionError::Runtime(format!("failed to load session team: {e}")))?;

        let team = load_result
            .team
            .clone()
            .ok_or_else(|| NewSessionError::Runtime("agent file produced no team".to_string()))?;
        let switcher = model_switcher(&self.runtime_config(ctx), &load_result, &team);
        let client_mcp = Arc::new(crate::mcp::ClientMCPTools::default());
        attach_client_mcp(&team, &client_mcp);

        let default_agent = team.default_agent().map_err(|e| {
            NewSessionError::Runtime(format!("failed to resolve default agent: {e}"))
        })?;

        let hooks = session_hooks(&team, &cwd).map_err(NewSessionError::Runtime)?;
        let runtime = LocalRuntime::builder((*team).clone())
            .with_elicitation_handler(self.session_elicitation_handler(&session_id))
            .with_current_agent(default_agent.name().to_string())
            .with_session_store(self.session_store.clone())
            .with_hooks(hooks)
            .build()
            .map_err(|e| NewSessionError::Runtime(format!("creating runtime: {e}")))?;
        // Go's `s.rt` is the Runtime interface: hand the trait object to the
        // session (tests inject their own fake).
        let runtime = Arc::new(runtime) as Arc<dyn Runtime>;
        let (generation, setup) = crate::mcp::prepare_client_mcp(ctx, servers, &cwd).await;
        client_mcp.swap(Some(Arc::clone(&generation)));
        if let Err(err) = setup {
            let _ = generation.close(ctx).await;
            let _ = team.stop_tool_sets(&ctx.without_cancel()).await;
            return Err(NewSessionError::Runtime(err));
        }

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
        if let Err(err) = self.session_store.add_session(&snapshot).await {
            let _ = generation.close(ctx).await;
            let _ = team.stop_tool_sets(&ctx.without_cancel()).await;
            return Err(NewSessionError::Runtime(format!(
                "failed to persist session: {err}"
            )));
        }

        // Go: registerSessionIfAbsent (agent.go:586) — ErrAlreadyExists on a
        // duplicate root id. Go's registerSessionIfAbsent (agent.go:495-517)
        // also refuses a stopped agent and an auth-blocked one
        // (authenticationErrorLocked, agent.go:501) — the -32000 the wire
        // tests observe for session/new while blocked.
        if *self.stopped.lock().unwrap() {
            return Err(NewSessionError::Runtime("agent stopped".to_string()));
        }
        if self.deletion.lock().unwrap().is_some() {
            return Err(NewSessionError::Runtime(
                "session deletion in progress; retry after it finishes".to_string(),
            ));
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
                client_mcp,
                working_dir: cwd,
                additional_dirs: Mutex::new(additional_dirs),
                closed: AtomicBool::new(false),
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
                config: crate::configuration::SessionConfigState::with_switcher(switcher),
                // Go agent.go:438-440: only a terminal-capable client.
                terminals: self.client_terminal().then(|| {
                    crate::terminal::TerminalManager::new(
                        self.conn.lock().unwrap().clone(),
                        &session_id,
                    )
                }),
            });
            attach_background_usage(&acp_sess);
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
        let config = self.session_configuration(ctx, &session_id);
        Ok(NewSessionResponse {
            meta: None,
            config_options: config.options,
            modes: config.modes,
            session_id,
        })
    }

    /// The registered session's configuration snapshot (Go computes it
    /// beside registration, agent.go:588/728, resume.go:94); empty when the
    /// session is gone.
    fn session_configuration(
        &self,
        ctx: &Context,
        sid: &str,
    ) -> crate::configuration::SessionConfiguration {
        self.get_session(sid)
            .map(|s| s.configuration(ctx))
            .unwrap_or_default()
    }

    /// Get a session by ID (for testing).
    pub fn get_session(&self, id: &str) -> Option<Arc<Session>> {
        let sessions = self.sessions.lock().unwrap();
        sessions.get(id).cloned()
    }

    /// Go `(*Agent).Stop` (lifecycle.go:211-251): reject new work, close
    /// every session (registered or mid-construction) and join their
    /// drains. Deviations: the agent-wide operations other than reconnects
    /// (Initialize, Authenticate) are not joined, and a second Stop
    /// returns at once instead of waiting on the first one's drain.
    pub async fn stop(&self, ctx: &Context) -> Result<(), StopError> {
        {
            let mut stopped = self.stopped.lock().unwrap();
            if *stopped {
                return Ok(());
            }
            *stopped = true;
        }
        // Go Stop cancels every pending operation, the deletion included,
        // and `a.operations.Wait()` joins it.
        let deletion = self.deletion.lock().unwrap().clone();
        if let Some(deletion) = &deletion {
            deletion.cancel();
        }
        let mut sids: HashSet<String> = self.sessions.lock().unwrap().keys().cloned().collect();
        sids.extend(self.operations.lock().unwrap().keys().cloned());
        let ctx = ctx.without_cancel();
        let mut failed = false;
        for sid in sids {
            if let Err(err) = self.close_session_inner(&ctx, &sid).await {
                tracing::warn!(%err, session_id = %sid, "ACP session cleanup failed");
                failed = true;
            }
        }
        if let Some(deletion) = deletion {
            let _ = deletion.wait().await;
        }
        let validation_team = self.team.lock().unwrap().take();
        if let Some(team) = validation_team {
            if let Err(err) = team.stop_tool_sets(&ctx).await {
                tracing::warn!(%err, "ACP validation team cleanup failed");
                failed = true;
            }
        }
        if failed {
            return Err(StopError::Cleanup);
        }
        Ok(())
    }

    /// Go `startOperationLocked` scoped to a session lifecycle
    /// (lifecycle.go:31-45, 86-124): the reconnect's context, cancelled
    /// by a close of `sid`, and the guard whose drop finishes it.
    pub(crate) fn start_operation(&self, ctx: &Context, sid: &str) -> (Context, OperationGuard) {
        let ops = Arc::clone(
            self.operations
                .lock()
                .unwrap()
                .entry(sid.to_string())
                .or_default(),
        );
        let op_ctx = ctx.child();
        let id = {
            let mut set = ops.inner.lock().unwrap();
            set.next += 1;
            let id = set.next;
            set.tokens.insert(id, op_ctx.cancel.clone());
            id
        };
        (op_ctx, OperationGuard { ops, id })
    }

    /// Go `closeSessionLocked` + `waitForCleanup` (lifecycle.go:151-207):
    /// unregister and mark the session closed, cancel the session's
    /// in-flight reconnects, then join them and the session cleanup. A
    /// cancelled `ctx` stops the wait (Go's `ctx.Err()`), not the drain.
    pub(crate) async fn close_session_inner(
        &self,
        ctx: &Context,
        sid: &str,
    ) -> Result<(), RequestError> {
        let s = self.sessions.lock().unwrap().remove(sid);
        if let Some(s) = &s {
            s.mark_closed();
            *self
                .closing
                .lock()
                .unwrap()
                .entry(sid.to_string())
                .or_insert(0) += 1;
        }
        let ops = self.operations.lock().unwrap().get(sid).cloned();
        // Go runs the drain in a goroutine: a cancelled waiter stops
        // waiting, the cleanup still completes (and the session stays
        // "owned" for deletion's descendant check until it does).
        let closing = Arc::clone(&self.closing);
        let drain_ctx = ctx.clone();
        let sid = sid.to_string();
        let drain = tokio::spawn(async move {
            if let Some(ops) = ops {
                ops.cancel_and_join().await;
            }
            let Some(s) = s else {
                return Ok(());
            };
            let result = s.cleanup(&drain_ctx).await;
            let mut closing = closing.lock().unwrap();
            if let Some(count) = closing.get_mut(&sid) {
                *count -= 1;
                if *count == 0 {
                    closing.remove(&sid);
                }
            }
            result
        });
        tokio::select! {
            result = drain => match result {
                Ok(result) => result.map_err(|e| internal_error(&e)),
                Err(err) => Err(internal_error(&err.to_string())),
            },
            _ = ctx.cancel.cancelled() => Err(crate::prompt::cancel_error()),
        }
    }

    /// Go `loadTeamSerialized` (lifecycle.go:122-134): wait for the load
    /// gate (or cancellation), then load.
    async fn load_team_serialized(
        &self,
        load_team: &LoadTeam,
        ctx: Context,
        working_dir: String,
    ) -> anyhow::Result<LoadResult> {
        let _gate = tokio::select! {
            gate = self.load_gate.lock() => gate,
            _ = ctx.cancelled() => anyhow::bail!("context canceled"),
        };
        if ctx.is_cancelled() {
            anyhow::bail!("context canceled");
        }
        load_team(ctx, working_dir).await
    }

    /// Go `a.elicitationHandler(sid)` (elicitation.go:15).
    fn session_elicitation_handler(
        &self,
        sid: &str,
    ) -> Option<ruagent_tools::elicitation::ElicitationHandler> {
        crate::elicitation::elicitation_handler(
            self.conn.lock().unwrap().clone(),
            self.client_elicitation.lock().unwrap().clone(),
            sid,
        )
    }

    /// Go `a.stopped`.
    pub(crate) fn is_stopped(&self) -> bool {
        *self.stopped.lock().unwrap()
    }

    /// Go `a.team != nil`: Initialize (or a test) set the validation team.
    pub(crate) fn is_initialized_team(&self) -> bool {
        self.team.lock().unwrap().is_some()
    }

    /// Go's `a.pending` scan in UnstableDeleteSession (delete.go:46-52): a
    /// session-scoped operation for another id is in flight.
    pub(crate) fn has_pending_construction_except(&self, sid: &str) -> bool {
        self.operations
            .lock()
            .unwrap()
            .iter()
            .any(|(id, ops)| id != sid && !ops.inner.lock().unwrap().tokens.is_empty())
    }

    /// Install the weak self handle detached work (deletion, steered
    /// turns) spawns through; `set_agent_connection` also installs it.
    pub fn bind_self(self: &Arc<Self>) {
        let _ = self.self_weak.set(Arc::downgrade(self));
    }

    /// Go `beginOperation` (lifecycle.go:63-76) admission checks: stopped
    /// agent, authentication gate, cancelled context. Deviation: agent-wide
    /// operations are not enrolled for Stop to join (see [`Agent::stop`]).
    pub(crate) fn begin_operation(&self, ctx: &Context) -> Result<(), RequestError> {
        if *self.stopped.lock().unwrap() {
            return Err(internal_error("agent stopped"));
        }
        self.authentication_error_locked()?;
        if ctx.cancel.is_cancelled() {
            return Err(crate::prompt::cancel_error());
        }
        Ok(())
    }

    /// Go `sessionListPaths` (list.go:129-137): the live session's
    /// workspace snapshot, else the stored working dir.
    fn session_list_paths(
        &self,
        summary: &ruagent_runtime::session::store::Summary,
    ) -> (String, Vec<String>) {
        let active = self.sessions.lock().unwrap().get(&summary.id).cloned();
        match active {
            Some(s) => {
                let dirs = s.additional_dirs.lock().unwrap().clone();
                let session = s.shared_session.read().unwrap();
                workspace_snapshot(&s.working_dir, Some(&session), &dirs)
            }
            None => (summary.working_dir.clone(), Vec::new()),
        }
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
        // Go: loadTeamSerialized(ctx, a.defaultWorkingDir()).
        let load_team = self
            .load_team
            .get()
            .ok_or_else(|| internal_error("team loading not configured"))?;
        let working_dir = default_working_dir(&self.run_config.working_dir);
        let load_ctx = ctx.clone().with_value(self.runtime_config(ctx));
        let loaded = self
            .load_team_serialized(load_team, load_ctx, working_dir)
            .await;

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
        let loaded = self
            .load_team_serialized(load_team, ctx.clone(), working_dir)
            .await;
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

        // Go authentication.go:162-170: discard the previous validation
        // team (stop its toolsets) before adopting the reloaded one.
        let previous = self.team.lock().unwrap().take();
        if let Some(previous) = previous {
            if previous
                .stop_tool_sets(&ctx.without_cancel())
                .await
                .is_err()
            {
                if let Some(team) = &loaded.team {
                    let _ = team.stop_tool_sets(&ctx.without_cancel()).await;
                }
                return Err(RequestError::internal_error(Some(json!({
                    "error": "connection cleanup failed",
                }))));
            }
        }
        // Go authentication.go:171-176: the stopped/logout/cancelled guard.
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

    // -------------------------------------------------------------------------
    // LoadSession / reconnect (agent.go:602-752, resume.go)
    // -------------------------------------------------------------------------

    /// Go `(*Agent).beginSessionConstruction` (lifecycle.go:86-124): the
    /// construction guards for the reconnect path. Deviation: the
    /// lifecycle map and the pending-operation registration are staged —
    /// the deletion check, the lifecycle error/closing branches, and the
    /// returned operation handle (`a.finishOperation` defer) do not exist
    /// yet; the remaining guards map Go's plain errors to internal errors
    /// (the SDK's `toReqErr`).
    pub(crate) fn begin_session_construction(
        &self,
        ctx: &Context,
        _sid: &str,
    ) -> Result<(), RequestError> {
        if *self.stopped.lock().unwrap() {
            return Err(internal_error("agent stopped"));
        }
        if self.deletion.lock().unwrap().is_some() {
            return Err(deletion_in_progress());
        }
        self.authentication_error_locked()?;
        if self.team.lock().unwrap().is_none() {
            return Err(internal_error("agent not initialized"));
        }
        if ctx.is_cancelled() {
            return Err(crate::prompt::cancel_error());
        }
        Ok(())
    }

    /// Go `reserveReconnect(ctx, s, true)` for setConfiguration
    /// (configuration.go:213): the loading flag clears on drop.
    pub(crate) fn reserve_configuration(
        &self,
        ctx: &Context,
        s: &Arc<Session>,
    ) -> Result<crate::configuration::ConfigurationReservation, RequestError> {
        let permit = self.reserve_reconnect(ctx, s, true)?;
        Ok(crate::configuration::ConfigurationReservation::new(
            Arc::clone(s),
            permit,
        ))
    }

    /// Go `(*Agent).reserveReconnect` (resume.go:127-165): the reconnect
    /// admission — stopped/map/closed/failed/ctx guards, the live-turn
    /// probe, then the turn permit with the loading flag. Returns the owned
    /// permit (Go's channel receive); the caller returns it at scope exit
    /// (Go's defer: `finishLoading` for replay, the bare token send for
    /// resume). Lock order mirrors Go's `a.mu` → `s.mu`: the session map,
    /// then the session.
    fn reserve_reconnect(
        &self,
        ctx: &Context,
        s: &Arc<Session>,
        replay: bool,
    ) -> Result<tokio::sync::OwnedSemaphorePermit, RequestError> {
        let sessions = self.sessions.lock().unwrap();
        if *self.stopped.lock().unwrap() {
            return Err(internal_error("agent stopped"));
        }
        if !sessions
            .get(&s.id)
            .is_some_and(|existing| Arc::ptr_eq(existing, s))
        {
            return Err(session_closed());
        }
        let _guard = s.turn_lock.lock().unwrap();
        if s.closed.load(Ordering::Acquire) {
            return Err(session_closed());
        }
        if let Some(err) = s.terminals.as_ref().and_then(|t| t.failure()) {
            return Err(internal_error(&err));
        }
        if let Some(failed) = s.failed.lock().unwrap().clone() {
            return Err(failed);
        }
        // Go's `a.lifecycles[s.id].err` probe: the lifecycle map is staged.
        if ctx.is_cancelled() {
            return Err(crate::prompt::cancel_error());
        }
        // Go's live-turn probe (`s.cancel != nil`): a running or draining
        // turn holds the cancel token.
        if s.turn_cancel.lock().unwrap().is_some() {
            return Err(reconnect_busy());
        }
        // Go's non-blocking `select { case <-s.turns: ... default: busy }`.
        match s.turns.clone().try_acquire_owned() {
            Ok(permit) => {
                s.loading.store(replay, Ordering::Release);
                Ok(permit)
            }
            // A canceled queued prompt can clear cancel while an earlier
            // turn drains (Go's comment at the default branch).
            Err(_) => Err(reconnect_busy()),
        }
    }

    /// Go `(*Agent).registerSessionIfAbsent` (agent.go:495-517): transfer
    /// ownership only if this session wins registration. Deviation: the
    /// lifecycle publication-token check (`a.lifecycles[acpSess.id] !=
    /// lifecycle || lifecycle.closing` → `errSessionClosed`) and the
    /// lifecycle error ("session cleanup failed: %w") are staged — no
    /// lifecycle map exists yet; the remaining guards and the
    /// winner-takes-all insert mirror Go.
    fn register_session_if_absent(
        &self,
        ctx: &Context,
        s: &Arc<Session>,
    ) -> Result<(Arc<Session>, bool), RequestError> {
        if *self.stopped.lock().unwrap() {
            return Err(internal_error("agent stopped"));
        }
        self.authentication_error_locked()?;
        if ctx.is_cancelled() {
            return Err(crate::prompt::cancel_error());
        }
        let mut sessions = self.sessions.lock().unwrap();
        if let Some(existing) = sessions.get(&s.id) {
            return Ok((Arc::clone(existing), false));
        }
        sessions.insert(s.id.clone(), Arc::clone(s));
        Ok((Arc::clone(s), true))
    }

    /// Go `(*Agent).newRuntime` (agent.go:420-492) — the load path: a
    /// session-owned team and runtime for an existing (stored) session.
    /// Deviations: the terminal manager and the model-switcher config are
    /// staged (unported); the team-loading seam takes the config as a
    /// context value, like [`Agent::new_session`]. Returns the owned
    /// session — Go's `*Session` gets its `id`/`sess`/`workingDir`
    /// assignments (agent.go:716-719) at the call site, before the `Arc`
    /// is shared.
    async fn new_runtime_for_load(
        &self,
        ctx: &Context,
        session_id: &str,
        working_dir: &str,
        servers: &[crate::mcp::ClientMCPServer],
    ) -> Result<Session, RequestError> {
        // Go: `workingDir = cmp.Or(workingDir, a.defaultWorkingDir())`.
        let working_dir = if working_dir.is_empty() {
            default_working_dir(&self.run_config.working_dir)
        } else {
            working_dir.to_string()
        };
        let load_team = self
            .load_team
            .get()
            .ok_or_else(|| internal_error("team loading not configured"))?;
        let load_ctx = ctx.clone().with_value(self.runtime_config(ctx));
        let load_result = self
            .load_team_serialized(load_team, load_ctx, working_dir.clone())
            .await;
        let load_result = match load_result {
            Ok(lr) => lr,
            Err(err) => {
                if ctx.is_cancelled() {
                    return Err(crate::prompt::cancel_error());
                }
                if is_authentication_required(&err) {
                    // Go agent.go:427-431: flag the next Authenticate for
                    // a credential-bearing reload, then the auth error.
                    *self.credential_refresh.lock().unwrap() = true;
                    return Err(host_credentials_required());
                }
                return Err(internal_error(&format!(
                    "failed to load session team: {err}"
                )));
            }
        };
        let team = load_result
            .team
            .clone()
            .ok_or_else(|| internal_error("agent file produced no team"))?;
        let switcher = model_switcher(&self.runtime_config(ctx), &load_result, &team);
        let client_mcp = Arc::new(crate::mcp::ClientMCPTools::default());
        attach_client_mcp(&team, &client_mcp);
        let default_agent = team
            .default_agent()
            .map_err(|e| internal_error(&format!("failed to resolve default agent: {e}")))?;
        let hooks = session_hooks(&team, &working_dir).map_err(|e| internal_error(&e))?;
        let runtime = LocalRuntime::builder((*team).clone())
            .with_elicitation_handler(self.session_elicitation_handler(session_id))
            .with_current_agent(default_agent.name().to_string())
            .with_session_store(self.session_store.clone())
            .with_hooks(hooks)
            .build()
            .map_err(|e| internal_error(&format!("creating runtime: {e}")))?;
        let runtime = Arc::new(runtime) as Arc<dyn Runtime>;
        let (generation, setup) = crate::mcp::prepare_client_mcp(ctx, servers, &working_dir).await;
        client_mcp.swap(Some(Arc::clone(&generation)));
        if let Err(err) = setup {
            let cleanup = generation.close(ctx).await.err();
            let _ = team.stop_tool_sets(&ctx.without_cancel()).await;
            if ctx.is_cancelled() && cleanup.is_none() {
                return Err(crate::prompt::cancel_error());
            }
            let err = match cleanup {
                Some(cleanup) => format!("{err}; {cleanup}"),
                None => err,
            };
            return Err(internal_error(&err));
        }
        Ok(Session {
            id: session_id.to_string(),
            // Go leaves `sess` nil until reconnectSession assigns the
            // stored session (agent.go:717); the call site replaces this
            // placeholder before the session is shared.
            shared_session: RuntimeSession::new().shared(),
            runtime: Some(runtime),
            team: Some(team),
            client_mcp,
            working_dir: String::new(),
            additional_dirs: Mutex::new(Vec::new()),
            closed: AtomicBool::new(false),
            turns: Arc::new(tokio::sync::Semaphore::new(1)),
            turn_cancel: Mutex::new(None),
            generation: AtomicU64::new(0),
            steering: Mutex::new(TurnSteering::new()),
            loading: AtomicBool::new(false),
            failed: Mutex::new(None),
            turn_lock: Mutex::new(()),
            usage: Mutex::new(crate::usage::UsageTracker::new(session_id.to_string())),
            title_order: Mutex::new(ruagent_runtime::session::TitleOrder::default()),
            command_lock: tokio::sync::Mutex::new(()),
            config: crate::configuration::SessionConfigState::with_switcher(switcher),
            terminals: self.client_terminal().then(|| {
                crate::terminal::TerminalManager::new(self.conn.lock().unwrap().clone(), session_id)
            }),
        })
    }

    /// Go `(*Agent).reconnectRegisteredSession` (resume.go:41-102): the
    /// registered-session reconnect — validate the workspace, reserve the
    /// turn, prepare the next client-MCP generation, commit it with the new
    /// additional dirs, close the previous one, then replay (load) or
    /// refresh the commands (resume). Deviation: the session configuration
    /// snapshot is staged (configuration.go unported).
    async fn reconnect_registered_session(
        &self,
        ctx: &Context,
        s: &Arc<Session>,
        working_dir: &str,
        additional_dirs: &[String],
        servers: &[crate::mcp::ClientMCPServer],
        replay: bool,
    ) -> Result<(), RequestError> {
        let saved = {
            let sess = s.shared_session.read().unwrap();
            let dirs = s.additional_dirs.lock().unwrap();
            workspace_snapshot(&s.working_dir, Some(&sess), &dirs).0
        };
        crate::resume::validate_resume_working_dir(&saved, working_dir)
            .map_err(|e| invalid_params_string(&e))?;
        let permit = self.reserve_reconnect(ctx, s, replay)?;
        let (_permit, _replay_guard) = if replay {
            (None, Some(ReplayGuard::new(Arc::clone(s), permit)))
        } else {
            (Some(permit), None)
        };
        let setup_working_dir = if saved.is_empty() {
            default_working_dir(&self.run_config.working_dir)
        } else {
            saved.clone()
        };
        let (next, setup) = crate::mcp::prepare_client_mcp(ctx, servers, &setup_working_dir).await;
        if let Err(err) = setup {
            let cleanup = next.close(ctx).await.err();
            if ctx.is_cancelled() && cleanup.is_none() {
                return Err(crate::prompt::cancel_error());
            }
            return Err(internal_error(&match cleanup {
                Some(cleanup) => format!("{err}; {cleanup}"),
                None => err,
            }));
        }

        // Go's commit section (resume.go:68-91) under a.mu + s.mu; the
        // lifecycle error case is staged with the lifecycle map.
        let mut previous = None;
        let commit_err = {
            let sessions = self.sessions.lock().unwrap();
            let _guard = s.turn_lock.lock().unwrap();
            let registered = sessions
                .get(&s.id)
                .is_some_and(|existing| Arc::ptr_eq(existing, s));
            let err =
                if *self.stopped.lock().unwrap() || !registered || s.closed.load(Ordering::Acquire)
                {
                    Some(session_closed())
                } else if let Some(failed) = s.failed.lock().unwrap().clone() {
                    Some(failed)
                } else if ctx.is_cancelled() {
                    Some(crate::prompt::cancel_error())
                } else {
                    None
                };
            if err.is_none() {
                *s.additional_dirs.lock().unwrap() = additional_dirs.to_vec();
                previous = s.client_mcp.swap(Some(Arc::clone(&next)));
            }
            err
        };
        if let Some(err) = commit_err {
            let cleanup = next.close(ctx).await.err();
            return Err(cleanup
                .map(|cleanup| internal_error(&format!("{err}; {cleanup}")))
                .unwrap_or(err));
        }
        if let Some(previous) = previous {
            if let Err(err) = previous.close(ctx).await {
                let failed = internal_error(&format!("client MCP cleanup failed: {err}"));
                *s.failed.lock().unwrap() = Some(failed.clone());
                s.cancel_turn();
                if let Some(current) = s.client_mcp.generation() {
                    current.retire();
                }
                return Err(failed);
            }
        }
        // Go resume.go:93-97: the response carries a fresh snapshot (the
        // handler computes it), so the next emission is unconditional.
        {
            let _guard = s.command_lock.lock().await;
            s.config.reset_last();
        }
        if replay {
            self.replay_loaded_session(ctx, s).await
        } else {
            self.refresh_commands(ctx, s).await;
            Ok(())
        }
    }

    /// Go `(*Agent).reconnectSession` (agent.go:638-752): the shared
    /// resume/load body — `replay` selects the load path (replay the stored
    /// transcript, holding the turn for its duration) from the resume path
    /// (refresh commands). Deviations: the model-override restore
    /// (agent.go:700-715) and the configuration snapshot are staged
    /// (unported).
    async fn reconnect_session(
        &self,
        ctx: &Context,
        params: &ResumeSessionRequest,
        replay: bool,
    ) -> Result<(), RequestError> {
        let sid = params.session_id.clone();
        tracing::debug!(session_id = %sid, replay, "ACP session reconnect called");
        if ctx.is_cancelled() {
            return Err(crate::prompt::cancel_error());
        }
        // Go's `defer a.finishOperation(op)`: a close of `sid` cancels this
        // context and joins the guard's drop, which runs after every other
        // local (the turn permit included).
        let (ctx, _op) = self.start_operation(ctx, &sid);
        let ctx = &ctx;
        let servers = crate::mcp::validate_client_mcp_servers(&params.mcp_servers)?;
        let working_dir =
            resolve_working_dir(&params.cwd).map_err(|e| invalid_params_string(&e.to_string()))?;
        let additional_dirs = resolve_additional_directories(&params.additional_directories)
            .map_err(|e| invalid_params_string(&e))?;
        self.begin_session_construction(ctx, &sid)?;

        let existing = self.sessions.lock().unwrap().get(&sid).cloned();
        if let Some(existing) = existing {
            return self
                .reconnect_registered_session(
                    ctx,
                    &existing,
                    &working_dir,
                    &additional_dirs,
                    &servers,
                    replay,
                )
                .await;
        }

        // Go's cold path: the stored session, then a fresh runtime.
        let stored = match self.session_store.get_session(&sid).await {
            Ok(stored) => stored,
            Err(err) => {
                if ruagent_runtime::session::store::is_not_found(&err) {
                    return Err(crate::outcome::session_not_found(&sid));
                }
                return Err(internal_error(&format!(
                    "failed to load session {sid}: {err}"
                )));
            }
        };
        crate::resume::validate_resume_working_dir(&stored.working_dir, &working_dir)
            .map_err(|e| invalid_params_string(&e))?;

        // Go: `acpSess, _, err := a.newRuntime(ctx, sid, sess.WorkingDir,
        // servers)`; a failed setup closes its own client-MCP generation.
        let mut acp_sess = self
            .new_runtime_for_load(ctx, &sid, &stored.working_dir, &servers)
            .await?;
        // Go agent.go:695-710: restore the persisted model overrides; a
        // stale reference fails the cold load (the candidate is discarded).
        if let Some(switcher) = acp_sess.config.switcher().cloned() {
            for (name, model_ref) in stored.model_state_snapshot().0 {
                match switcher.set_agent_model(ctx, &name, &model_ref).await {
                    Ok(snapshot) => acp_sess
                        .config
                        .remember_restored(&name, &model_ref, snapshot),
                    Err(err) => {
                        let auth_err = self
                            .model_authentication_error(ctx, &switcher, &model_ref)
                            .await;
                        acp_sess.mark_closed();
                        let _ = acp_sess.cleanup(ctx).await;
                        if let Some(auth_err) = auth_err {
                            return Err(auth_err);
                        }
                        return Err(internal_error(&format!(
                            "restoring model override for {name}: {err}"
                        )));
                    }
                }
            }
        }

        // Go agent.go:716-719: id/sess/workingDir/additionalDirs.
        acp_sess.working_dir = stored.working_dir.clone();
        *acp_sess.additional_dirs.lock().unwrap() = additional_dirs.clone();
        acp_sess.shared_session = Arc::new(RwLock::new(stored));
        let acp_sess = Arc::new(acp_sess);
        attach_background_usage(&acp_sess);

        // Go's replay reservation (agent.go:721-734): take the turn permit
        // and hold the loading flag for the replay's duration; the guard's
        // drop (or explicit release) is Go's deferred `release()`.
        let mut guard = if replay {
            let permit = acp_sess
                .turns
                .clone()
                .acquire_owned()
                .await
                .expect("fresh session semaphore is never closed");
            acp_sess.loading.store(true, Ordering::Release);
            Some(ReplayGuard::new(Arc::clone(&acp_sess), permit))
        } else {
            None
        };

        // Go: registerSessionIfAbsent — ownership transfers only on a win.
        let (registered, stored_ok) = self.register_session_if_absent(ctx, &acp_sess)?;
        if !stored_ok {
            // Go agent.go:736-749: release the replay reservation, discard
            // the losing candidate, then reconnect the published winner.
            if let Some(mut guard) = guard.take() {
                guard.release();
            }
            acp_sess.mark_closed();
            if let Err(err) = acp_sess.cleanup(ctx).await {
                return Err(internal_error(&format!(
                    "discarding ACP session candidate: {err}"
                )));
            }
            return self
                .reconnect_registered_session(
                    ctx,
                    &registered,
                    &working_dir,
                    &additional_dirs,
                    &servers,
                    replay,
                )
                .await;
        }

        tracing::debug!(session_id = %sid, "ACP session resumed");
        if replay {
            // The guard releases the turn permit and the loading flag when
            // this function returns (Go's defer runs after the return value
            // is computed).
            return self.replay_loaded_session(ctx, &registered).await;
        }
        self.refresh_commands(ctx, &registered).await;
        Ok(())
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
    /// servers, then builds the session with them.
    async fn new_session(
        &self,
        ctx: Context,
        params: NewSessionRequest,
    ) -> Result<NewSessionResponse, RequestError> {
        let ctx =
            crate::trace_context::start_acp_request(&ctx, "session/new", params.meta.as_ref());
        let servers =
            crate::mcp::validate_client_mcp_servers(params.mcp_servers.as_deref().unwrap_or(&[]))?;
        // Go agent.go:532-546: normalize and validate the workspace before
        // any construction.
        let working_dir =
            resolve_working_dir(&params.cwd).map_err(|e| invalid_params_string(&e.to_string()))?;
        validate_working_dir(&working_dir).map_err(|e| invalid_params_string(&e))?;
        let additional_dirs = resolve_additional_directories(&params.additional_directories)
            .map_err(|e| invalid_params_string(&e))?;
        match self
            .new_session_with_servers(&ctx, working_dir, additional_dirs, &servers)
            .await
        {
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
        // Go authentication.go:108-113: a session operation in flight.
        if self.has_pending_construction_except("") {
            return Err(RequestError::invalid_request(Some(json!({
                "error": "session operation in progress",
            }))));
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
    /// - Go closes owned + lifecycle sessions (`closeSessionLocked`); this
    ///   Logout closes the registered sessions and cancels the in-flight
    ///   session operations, joining both before it returns.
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
            let mut cleanup_err = None;
            // Go authentication.go:205-214: cancel in-flight session
            // operations and close every session, then join their drains.
            let mut sids: HashSet<String> = self.sessions.lock().unwrap().keys().cloned().collect();
            sids.extend(self.operations.lock().unwrap().keys().cloned());
            let drain_ctx = ctx.without_cancel();
            for sid in sids {
                if let Err(err) = self.close_session_inner(&drain_ctx, &sid).await {
                    tracing::warn!(%err, session_id = %sid, "logout session cleanup failed");
                    cleanup_err = Some(true);
                }
            }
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

    /// Go `(*Agent).CloseSession` (agent.go:614-627).
    async fn close_session(
        &self,
        ctx: Context,
        params: CloseSessionRequest,
    ) -> Result<CloseSessionResponse, RequestError> {
        let ctx =
            crate::trace_context::start_acp_request(&ctx, "session/close", params.meta.as_ref());
        tracing::debug!(session_id = %params.session_id, "ACP CloseSession called");
        self.close_session_inner(&ctx, &params.session_id).await?;
        Ok(CloseSessionResponse { meta: None })
    }

    /// Go `(*Agent).ListSessions` (list.go:51-127): validate before any
    /// store access, then page the metadata-only summaries.
    async fn list_sessions(
        &self,
        ctx: Context,
        params: ListSessionsRequest,
    ) -> Result<ListSessionsResponse, RequestError> {
        let ctx =
            crate::trace_context::start_acp_request(&ctx, "session/list", params.meta.as_ref());
        let cwd = params.cwd.as_deref();
        let cursor = params.cursor.as_deref();
        self.begin_operation(&ctx)?;
        // Go validates cwd and cursor before the store call; an empty
        // summary set runs the same checks.
        crate::list::list_sessions_page(&[], cwd, cursor, |_| (String::new(), Vec::new()))?;
        let summaries = self
            .session_store
            .get_session_summaries()
            .await
            .map_err(|e| internal_error(&format!("failed to list sessions: {e}")))?;
        if ctx.cancel.is_cancelled() {
            return Err(crate::prompt::cancel_error());
        }
        crate::list::list_sessions_page(&summaries, cwd, cursor, |summary| {
            self.session_list_paths(summary)
        })
    }

    /// Go `(*Agent).Prompt` (agent.go:773-788): the auth-guarded session
    /// lookup, the turn reservation, then the turn itself (prompt.rs).
    async fn prompt(
        &self,
        ctx: Context,
        params: PromptRequest,
    ) -> Result<PromptResponse, RequestError> {
        let ctx =
            crate::trace_context::start_acp_request(&ctx, "session/prompt", params.meta.as_ref());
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

    /// Go `(*Agent).LoadSession` (agent.go:602-611): the session/load
    /// handler — a replay reconnect. The configuration snapshot
    /// (`ConfigOptions`/`Modes`) is staged (configuration.go unported), so
    /// the response carries the zero-value shape.
    async fn load_session(
        &self,
        ctx: Context,
        params: LoadSessionRequest,
    ) -> Result<LoadSessionResponse, RequestError> {
        let ctx =
            crate::trace_context::start_acp_request(&ctx, "session/load", params.meta.as_ref());
        tracing::debug!(session_id = %params.session_id, "ACP LoadSession called");
        // Go builds the ResumeSessionRequest without Meta; LoadSession's
        // mcpServers is Option (absent fails validation upstream), the
        // resume request's is a plain Vec.
        let params = ResumeSessionRequest {
            meta: None,
            additional_directories: params.additional_directories,
            cwd: params.cwd,
            mcp_servers: params.mcp_servers.unwrap_or_default(),
            session_id: params.session_id,
        };
        let sid = params.session_id.clone();
        self.reconnect_session(&ctx, &params, true).await?;
        let config = self.session_configuration(&ctx, &sid);
        Ok(LoadSessionResponse {
            meta: None,
            config_options: config.options,
            modes: config.modes,
        })
    }

    /// Go `(*Agent).ResumeSession` (agent.go:630-636): a reconnect without
    /// replay. The configuration snapshot is staged, like LoadSession's.
    async fn resume_session(
        &self,
        ctx: Context,
        params: ResumeSessionRequest,
    ) -> Result<ResumeSessionResponse, RequestError> {
        let ctx =
            crate::trace_context::start_acp_request(&ctx, "session/resume", params.meta.as_ref());
        tracing::debug!(session_id = %params.session_id, "ACP ResumeSession called");
        self.reconnect_session(&ctx, &params, false).await?;
        let config = self.session_configuration(&ctx, &params.session_id);
        Ok(ResumeSessionResponse {
            meta: None,
            config_options: config.options,
            modes: config.modes,
        })
    }

    /// Go `(*Agent).UnstableDeleteSession` (delete.go:20).
    async fn unstable_delete_session(
        &self,
        ctx: Context,
        params: UnstableDeleteSessionRequest,
    ) -> Result<UnstableDeleteSessionResponse, RequestError> {
        let ctx =
            crate::trace_context::start_acp_request(&ctx, "session/delete", params.meta.as_ref());
        self.delete_session_rpc(ctx, params).await
    }

    /// Go `(*Agent).SetSessionConfigOption` (configuration.go:170).
    async fn set_session_config_option(
        &self,
        ctx: Context,
        params: SetSessionConfigOptionRequest,
    ) -> Result<SetSessionConfigOptionResponse, RequestError> {
        self.set_session_config_option_rpc(ctx, params).await
    }

    /// Go `(*Agent).SetSessionMode` (configuration.go:186).
    async fn set_session_mode(
        &self,
        ctx: Context,
        params: SetSessionModeRequest,
    ) -> Result<SetSessionModeResponse, RequestError> {
        let ctx =
            crate::trace_context::start_acp_request(&ctx, "session/set_mode", params.meta.as_ref());
        self.set_session_mode_rpc(ctx, params).await
    }

    /// Go `(*Agent).HandleExtensionMethod` (agent.go): `_session/steering`
    /// is the only extension; others answer MethodNotFound.
    async fn handle_extension_method(
        &self,
        ctx: Context,
        method: &str,
        params: Option<Box<serde_json::value::RawValue>>,
    ) -> Result<serde_json::Value, RequestError> {
        if method != crate::steering::STEERING_METHOD {
            return Err(RequestError::method_not_found(method));
        }
        let raw = params.as_deref().map_or("null", |p| p.get());
        let response = self.steer(&ctx, raw.as_bytes()).await?;
        serde_json::to_value(response).map_err(|e| internal_error(&e.to_string()))
    }
}

/// Go `newRuntime` → `runtime.NewLocalRuntime`, which always builds the
/// per-agent hook executors (tool-input transforms such as
/// `redact_secrets` included); the Rust builder takes them from outside.
fn session_hooks(
    team: &Team,
    working_dir: &str,
) -> Result<Arc<dyn ruagent_runtime::runtime::hooks::HookDispatcher>, String> {
    ruagent_runtime::runtime::hooks_executor::HooksExecutors::with_stock_registry(team, working_dir)
        .map(|h| Arc::new(h) as Arc<dyn ruagent_runtime::runtime::hooks::HookDispatcher>)
        .map_err(|e| format!("registering hook builtins: {e}"))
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
/// Crate-visible: the replay chunk's replay errors take it (replay.go).
pub(crate) fn internal_error(msg: &str) -> RequestError {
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
    /// Go `a.stopErr`: a session or validation-team cleanup failed.
    Cleanup,
}

impl fmt::Display for StopError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Timeout => write!(f, "timeout waiting for operations"),
            Self::Cleanup => write!(f, "ACP cleanup failed"),
        }
    }
}

impl std::error::Error for StopError {}

#[cfg(test)]
#[path = "agent_tests.rs"]
mod agent_tests;

#[cfg(test)]
#[path = "load_tests.rs"]
mod load_tests;
