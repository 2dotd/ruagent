//! Tests for [`super`] (`agent.rs`).
//!
//! Go agent_test.go's `TestResolveSessionPathUsesSessionRoots` (line 115)
//! and `TestACPSessionPersistence` (line 152) are ported 1:1; the rest
//! pins the fallback/cleanup semantics traced from the Go sources cited in
//! the module docs (additive edge tests, crate convention).

use std::collections::HashMap;

use ruagent_runtime::session::Session as RuntimeSession;

use super::*;

// ---------------------------------------------------------------------------
// Go agent_test.go ports
// ---------------------------------------------------------------------------

/// Go agent_test.go:115 `TestResolveSessionPathUsesSessionRoots`: a session
/// with a working dir and an additional dir resolves relative paths inside
/// the former and absolute paths inside the latter; a path in a third
/// directory escapes. (Go's `Session.id` field is unobservable here — the
/// map key is the id; `runConfig: &config.RuntimeConfig{}` is the empty
/// working-dir string the seam takes.)
#[test]
fn resolve_session_path_uses_session_roots() {
    let working_dir = tempfile::tempdir().unwrap();
    let additional_dir = tempfile::tempdir().unwrap();
    let outside_dir = tempfile::tempdir().unwrap();
    let abs_working_dir = working_dir.path().canonicalize().unwrap();
    let abs_additional_dir = additional_dir.path().canonicalize().unwrap();
    let abs_working_dir_s = abs_working_dir.to_str().unwrap().to_string();
    let abs_additional_dir_s = abs_additional_dir.to_str().unwrap().to_string();
    let working_dir_s = working_dir.path().to_str().unwrap().to_string();
    let additional_dir_s = additional_dir.path().to_str().unwrap().to_string();
    let outside_dir_s = outside_dir.path().to_str().unwrap().to_string();

    let mut sessions = HashMap::new();
    sessions.insert(
        "session-id".to_string(),
        SessionWorkspace {
            working_dir: working_dir_s.clone(),
            additional_dirs: vec![additional_dir_s.clone()],
            session: Some(RuntimeSession::new().with_working_dir(&working_dir_s)),
        },
    );

    let resolved = resolve_session_path(&sessions, "", "session-id", "relative.txt").unwrap();
    assert_eq!(resolved, format!("{abs_working_dir_s}/relative.txt"));

    let resolved =
        resolve_session_path(&sessions, "", "session-id", &format!("{additional_dir_s}/attached.txt"))
            .unwrap();
    assert_eq!(
        resolved,
        format!("{abs_additional_dir_s}/attached.txt")
    );

    let err =
        resolve_session_path(&sessions, "", "session-id", &format!("{outside_dir_s}/blocked.txt"))
            .unwrap_err();
    assert!(
        err.to_string().contains("escapes the working directory"),
        "error = {err}"
    );
}

/// Go agent_test.go:152 `TestACPSessionPersistence`: drives the full ACP
/// stack against a temp SQLite store — a mock provider streaming one
/// assistant delta + a finish/usage chunk, `agent.New`/`team.New`,
/// `NewAgent(nil, &config.RuntimeConfig{}, sessStore)`, the `NewSession`
/// RPC (cwd = temp dir), a user message, then `rt.RunStream` — asserting
/// the session appears in `GetSessionSummaries`/`GetSession` with the
/// "ACP Session" title, the request working dir, and both user and
/// assistant messages persisted.
///
/// Every acp-agent-layer dependency lives outside this crate's slice:
/// `NewAgent` (session map, store wiring, the `loadTeam` seam), the
/// `NewSession` RPC (working-dir validation; the `"ACP Session " + id`
/// title at agent.go:576), the session lifecycle, and the `rt.RunStream`
/// wiring. The runtime (`LocalRuntime`), the stores (`SqliteSessionStore`)
/// and the provider fakes (`ruagent_runtime::testutil`) are ported; the
/// agent harness is not.
#[test]
#[ignore = "needs Agent NewAgent/NewSession RPC + session lifecycle + team-loading seam (unported)"]
fn acp_session_persistence() {
    // Go (agent_test.go:154-266): open the temp SQLite store, script the
    // mock provider stream, build root + team, NewAgent, NewSession{Cwd},
    // AddMessage(UserMessage("Hello, agent!")), drain RunStream, then
    // assert the summaries/loaded session title, working dir and messages.
    todo!("needs Agent NewAgent/NewSession RPC + session lifecycle + team-loading seam");
}

// ---------------------------------------------------------------------------
// Edge tests (additive)
// ---------------------------------------------------------------------------

/// Edges of [`dedupe_paths`]: empties dropped, cleaned paths kept, the
/// first occurrence wins per comparison key.
#[test]
fn dedupe_paths_edges() {
    let owned = |s: &str| s.to_string();
    assert!(dedupe_paths(&[]).is_empty());
    assert!(dedupe_paths(&[owned(""), owned("")]).is_empty());
    // Clean applies: "./x" and "x" collapse to one entry.
    assert_eq!(dedupe_paths(&[owned("./x"), owned("x")]), vec![owned("x")]);
    // First occurrence wins; later dups are dropped.
    assert_eq!(
        dedupe_paths(&[owned("b"), owned("a"), owned("b")]),
        vec![owned("b"), owned("a")]
    );
}

/// Edges of [`workspace_snapshot`]: the runtime session's working dir is
/// the fallback only when the acp field is empty; a `None` session keeps
/// the field empty.
#[test]
fn workspace_snapshot_edges() {
    let sess = RuntimeSession::new().with_working_dir("/from/session");
    let (wd, dirs) = workspace_snapshot("/acp", Some(&sess), &[owned("/add")]);
    assert_eq!(wd, "/acp");
    assert_eq!(dirs, vec![owned("/add")]);

    let (wd, _) = workspace_snapshot("", Some(&sess), &[]);
    assert_eq!(wd, "/from/session");

    let (wd, _) = workspace_snapshot("", None, &[]);
    assert_eq!(wd, "");
}

/// Edges of [`path_roots`]: the fallback applies only when both the acp
/// field and the runtime session are empty; an empty working dir is
/// skipped as a root; additional dirs follow the working dir and are
/// deduplicated against it.
#[test]
fn path_roots_edges() {
    // Fallback applied; roots = [fallback, additions...].
    let (wd, roots) = path_roots("", None, &[owned("/add")], "/fallback");
    assert_eq!(wd, "/fallback");
    assert_eq!(roots, vec![owned("/fallback"), owned("/add")]);

    // Empty working dir at every level + no fallback: no roots at all.
    let (wd, roots) = path_roots("", None, &[], "");
    assert_eq!(wd, "");
    assert!(roots.is_empty());

    // An additional dir equal to the working dir is deduplicated away.
    let (wd, roots) = path_roots("/wd", None, &[owned("/wd")], "");
    assert_eq!(wd, "/wd");
    assert_eq!(roots, vec![owned("/wd")]);
}

/// Edges of [`resolve_working_dir`]: blank → empty, absolute paths are
/// cleaned, relative paths are joined onto the cwd.
#[test]
fn resolve_working_dir_edges() {
    assert_eq!(resolve_working_dir("").unwrap(), "");
    assert_eq!(resolve_working_dir("   ").unwrap(), "");
    assert_eq!(resolve_working_dir("  /tmp/x/../y  ").unwrap(), "/tmp/y");

    let cwd = std::env::current_dir().unwrap();
    let cwd_s = crate::filesystem::clean(&cwd.to_string_lossy());
    assert_eq!(
        resolve_working_dir("sub").unwrap(),
        crate::filesystem::join_paths(&[&cwd_s, "sub"])
    );
}

/// [`default_working_dir`]: the run-config dir wins when set; otherwise the
/// process cwd (cleaned) is the fallback.
#[test]
fn default_working_dir_edges() {
    assert_eq!(default_working_dir("/tmp/x/../y"), "/tmp/y");

    let cwd = std::env::current_dir().unwrap();
    assert_eq!(default_working_dir(""), crate::filesystem::clean(&cwd.to_string_lossy()));
}

/// [`resolve_session_path`] on an unknown session: Go's
/// `fmt.Errorf("session %s not found", sessionID)` (agent.go:1146).
#[test]
fn resolve_session_path_missing_session() {
    let sessions = HashMap::new();
    let err = resolve_session_path(&sessions, "", "missing", "x.txt").unwrap_err();
    assert!(matches!(err, ResolveSessionPathError::SessionNotFound(_)));
    assert_eq!(err.to_string(), "session missing not found");
}

/// [`resolve_session_path`] with an empty session workspace: the fallback
/// working dir (the process cwd) roots the resolution.
#[test]
fn resolve_session_path_falls_back_to_default_working_dir() {
    let mut sessions = HashMap::new();
    sessions.insert(
        "s".to_string(),
        SessionWorkspace {
            working_dir: String::new(),
            additional_dirs: Vec::new(),
            session: None,
        },
    );

    let resolved = resolve_session_path(&sessions, "", "s", "relative.txt").unwrap();
    let cwd = std::env::current_dir().unwrap().canonicalize().unwrap();
    assert_eq!(resolved, format!("{}/relative.txt", cwd.to_string_lossy()));
}

fn owned(s: &str) -> String {
    s.to_string()
}
