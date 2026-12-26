//! Port of docker-agent `pkg/acp/agent.go` — the session path-resolution
//! slice (lines 1128-1218): `resolveSessionPath`, `defaultWorkingDir`,
//! `workspaceSnapshot`, `pathRoots`, `dedupePaths` and the acp-local
//! `resolveWorkingDir` normalizer.
//!
//! The rest of `agent.go` — the `Agent` struct, its RPC handlers
//! (`Initialize`/`NewSession`/`LoadSession`/`Prompt`/...), the session
//! lifecycle, team loading and `Stop` — stays pending; the pieces below are
//! free functions over the session-map state the pending `Agent` owns (the
//! crate's seam convention — see docs/port/acp.md).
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

use ruagent_runtime::session::Session as RuntimeSession;

use crate::filesystem::{abs_path, clean, resolve_path_in_roots, FsPathError};
use crate::pathcase::normalize_path_for_comparison;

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
    resolve_path_in_roots(user_path, &working_dir, &roots)
        .map_err(ResolveSessionPathError::Path)
}

#[cfg(test)]
#[path = "agent_tests.rs"]
mod agent_tests;
