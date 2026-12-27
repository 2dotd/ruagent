//! Port of `cmd/root/mcp_test.go` (19 of the 23 Go tests; the 4
//! validation-layer tests — `TestMCPHTTPSafetyAndAuthenticationFlagsRequireHTTP`,
//! `TestMCPHTTPRejectsUnauthenticatedNonLoopbackBind`,
//! `TestMCPKeepAliveRejectedWithHTTP` and `TestMCPKeepAliveRejectedWithAttach`
//! — already live in `super::super::serve::tests`).
//!
//! Adaptations (documented in `docs/port/cli.md`):
//! - Go's `httptest` servers are real `127.0.0.1` ephemeral-port servers here
//!   (the sandbox permits loopback connect — verified; `docs/port/serve-mcp.md`
//!   D8's in-memory workaround is not needed for this slice).
//! - `t.Context()` is `Context::background()`; the Go `t.Parallel()` rows are
//!   plain tests (tokio tests run concurrently by nature).
//! - Go's `assert.Contains` on error text maps to `assert!(err.contains(..))`
//!   on the `CliError` display.

use std::io::{Read, Write};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use async_trait::async_trait;
use clap::FromArgMatches;
use ruagent_core::Context;
use ruagent_server::api::SessionsResponse;
use ruagent_support::runregistry::{Error as RegistryError, Record};
use time::OffsetDateTime;

use super::super::serve::{ServeCmd, ServeSubcommand};
use super::*;
use crate::cmd::root::build_command;

// ---------------------------------------------------------------------------
// fixtures
// ---------------------------------------------------------------------------

/// Go `attachTestRecord`.
fn attach_test_record(addr: &str, session_id: &str) -> Record {
    Record {
        pid: 4242,
        addr: addr.to_string(),
        session_id: session_id.to_string(),
        agent: String::new(),
        started_at: OffsetDateTime::now_utc(),
    }
}

/// Go `fakeAttachRuns`: an in-memory [`AttachRuns`] for the CLI lookup tests —
/// it never touches the user's real run registry and can advertise several
/// runs at once.
struct FakeAttachRuns {
    records: Vec<Record>,
}

impl AttachRuns for FakeAttachRuns {
    fn list(&self) -> std::result::Result<Vec<Record>, RegistryError> {
        Ok(self.records.clone())
    }

    /// Find mimics [`RunRegistry::find`] for the target shapes the tests use.
    fn find(&self, target: &str) -> std::result::Result<Record, RegistryError> {
        let target = target.trim();
        if target.is_empty() {
            let mut latest = self.records.first().ok_or(RegistryError::NoRun)?;
            for rec in &self.records[1..] {
                if rec.started_at > latest.started_at {
                    latest = rec;
                }
            }
            return Ok(latest.clone());
        }
        if let Ok(pid) = target.parse::<i64>() {
            return self
                .records
                .iter()
                .find(|rec| rec.pid == pid)
                .cloned()
                .ok_or(RegistryError::NoRunPid {
                    pid,
                    source: Box::new(RegistryError::NoRun),
                });
        }
        if target.starts_with("http://") || target.starts_with("https://") {
            let want = target.trim_end_matches('/');
            return self
                .records
                .iter()
                .find(|rec| rec.addr.trim_end_matches('/') == want)
                .cloned()
                .ok_or(RegistryError::NoRunAt {
                    addr: target.to_string(),
                    source: Box::new(RegistryError::NoRun),
                });
        }
        if let Some(rec) = self.records.iter().find(|rec| rec.session_id == target) {
            return Ok(rec.clone());
        }
        if let Some(rec) = self.records
            .iter()
            .find(|rec| rec.session_id.contains(target))
        {
            return Ok(rec.clone());
        }
        Err(RegistryError::NoRunMatches {
            target: target.to_string(),
            source: Box::new(RegistryError::NoRun),
        })
    }
}

/// What a test server does with a request.
enum Response {
    /// Answer with the given status/content-type/body.
    Respond(u16, String, Vec<u8>),
    /// Never answer: hold the connection until the client goes away (Go
    /// `<-r.Context().Done()`).
    Hold,
}

/// A `127.0.0.1` HTTP server on an ephemeral port (Go `httptest.Server`).
struct TestServer {
    url: String,
    stop: Arc<AtomicBool>,
    handle: Option<std::thread::JoinHandle<()>>,
}

impl TestServer {
    fn url(&self) -> &str {
        &self.url
    }
}

impl Drop for TestServer {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        // Unblock `incoming()`: one throwaway connection wakes the accept
        // loop (a held connection notices `stop` within its read timeout).
        let _ = std::net::TcpStream::connect(self.url.trim_start_matches("http://"));
        let _ = self.handle.take().map(|h| h.join());
    }
}

/// Binds `127.0.0.1:0` and serves `handler` per request until dropped.
fn spawn_test_server<F>(handler: F) -> TestServer
where
    F: Fn(&str) -> Response + Send + Sync + 'static,
{
    let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("bind test server");
    let url = format!("http://{}", listener.local_addr().expect("test server addr"));
    let stop = Arc::new(AtomicBool::new(false));
    let stop_thread = Arc::clone(&stop);
    let handle = std::thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(mut stream) = stream else { break };
            if stop_thread.load(Ordering::Relaxed) {
                break;
            }
            stream
                .set_read_timeout(Some(Duration::from_millis(250)))
                .ok();
            let Some(path) = read_request_path(&mut stream) else {
                continue;
            };
            if stop_thread.load(Ordering::Relaxed) {
                break;
            }
            match handler(&path) {
                Response::Respond(status, content_type, body) => {
                    let _ = stream.write_all(
                        format!(
                            "HTTP/1.1 {status} {reason}\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                            body.len(),
                            reason = status_text(status),
                        )
                        .as_bytes(),
                    );
                    let _ = stream.write_all(&body);
                    let _ = stream.flush();
                }
                Response::Hold => {
                    // Keep the connection open until the client disconnects
                    // (the probe deadline) or the server shuts down.
                    let mut buf = [0u8; 1024];
                    loop {
                        if stop_thread.load(Ordering::Relaxed) {
                            break;
                        }
                        match stream.read(&mut buf) {
                            Ok(0) => break,
                            Ok(_) => {}
                            Err(ref e) if e.kind() == std::io::ErrorKind::WouldBlock => continue,
                            Err(_) => break,
                        }
                    }
                }
            }
        }
    });
    TestServer {
        url,
        stop,
        handle: Some(handle),
    }
}

fn status_text(status: u16) -> &'static str {
    match status {
        200 => "OK",
        404 => "Not Found",
        _ => "Unknown",
    }
}

/// Reads one request head and returns its path (`None` = incomplete/timeout).
fn read_request_path(stream: &mut std::net::TcpStream) -> Option<String> {
    let mut buf = Vec::new();
    let mut chunk = [0u8; 1024];
    loop {
        match stream.read(&mut chunk) {
            Ok(0) => return None,
            Ok(n) => {
                buf.extend_from_slice(&chunk[..n]);
                if buf.windows(4).any(|w| w == b"\r\n\r\n") || buf.len() > 64 * 1024 {
                    break;
                }
            }
            Err(_) => return None,
        }
    }
    let head = String::from_utf8_lossy(&buf);
    let request_line = head.lines().next()?;
    let mut parts = request_line.split(' ');
    let _method = parts.next()?;
    Some(parts.next()?.to_string())
}

/// Go `attachSessionsServer`: serves `GET /api/sessions?active=true` with the
/// given session IDs, mimicking a `--listen` control plane with those tabs
/// open.
fn attach_sessions_server(ids: &[&str]) -> TestServer {
    let sessions: Vec<SessionsResponse> = ids
        .iter()
        .map(|id| SessionsResponse {
            id: (*id).to_string(),
            ..Default::default()
        })
        .collect();
    let body = serde_json::to_vec(&sessions).expect("encode active sessions");
    spawn_test_server(move |path| {
        if path == "/api/sessions?active=true" {
            Response::Respond(200, "application/json".to_string(), body.clone())
        } else {
            Response::Respond(
                404,
                "text/plain; charset=utf-8".to_string(),
                b"404 page not found".to_vec(),
            )
        }
    })
}

/// Go `attachStalledSessionsServer`: mimics a TUI suspended with Ctrl+Z — the
/// process is stopped, so its listener accepts the connection but never
/// answers and a probe stalls until its request deadline.
fn attach_stalled_sessions_server() -> TestServer {
    spawn_test_server(|_path| Response::Hold)
}

/// Go `attachCommandRecorder`: records the target the attach command
/// resolves, in place of starting the stdio MCP proxy.
#[derive(Default)]
struct AttachCommandRecorder {
    calls: usize,
    addr: String,
    session_id: String,
}

/// The [`StartAttach`] seam behind the recorder (Go `flags.startAttach`).
#[derive(Default)]
struct RecordingStartAttach(Mutex<AttachCommandRecorder>);

#[async_trait]
impl StartAttach for RecordingStartAttach {
    async fn start(&self, _ctx: &Context, addr: &str, session_id: &str) -> Result<()> {
        let mut rec = self.0.lock().expect("recorder lock");
        rec.calls += 1;
        rec.addr = addr.to_string();
        rec.session_id = session_id.to_string();
        Ok(())
    }
}

/// Parses the real `serve mcp` command the way a user's arguments would.
fn parse_mcp(args: &[&str]) -> McpCmd {
    let matches = build_command()
        .try_get_matches_from(
            ["ruagent", "serve", "mcp"]
                .into_iter()
                .chain(args.iter().copied()),
        )
        .expect("parse serve mcp");
    let serve = matches.subcommand_matches("serve").expect("serve subcommand");
    match ServeCmd::from_arg_matches(serve).expect("serve args").command {
        ServeSubcommand::Mcp(c) => c,
        _ => unreachable!(),
    }
}

/// Go `newAttachTestCommand` + `cmd.ExecuteContext`: builds the real command
/// with the CLI lookup seams injected, then runs it exactly as a user would
/// (flags and positional arguments), so the advertised command form is
/// covered, not only [`resolve_attach_target`].
async fn run_attach_command(args: &[&str], wiring: McpWiring) -> Result<()> {
    let mut c = parse_mcp(args);
    c.validate()?;
    run_mcp_async(c, RuntimeConfig::default(), &wiring).await
}

// ---------------------------------------------------------------------------
// Go `TestMCPKeepAliveAcceptedForStdio`
// ---------------------------------------------------------------------------

#[test]
fn mcp_keepalive_accepted_for_stdio() {
    // An unparsable agent file makes the stdio path fail during config
    // loading, which is past flag validation: the keep-alive flag itself
    // must not be rejected without --http.
    let dir = tempfile::tempdir().expect("tempdir");
    let agent_file = dir.path().join("broken.yaml");
    std::fs::write(&agent_file, "not: [valid").expect("write broken yaml");

    let mut c = parse_mcp(&[agent_file.to_str().expect("utf-8 path"), "--mcp-keepalive", "30s"]);
    c.validate().expect("keep-alive is valid for stdio");
    let err = run_mcp(c, RuntimeConfig::default(), &McpWiring::default())
        .expect_err("the broken agent file must fail the stdio path")
        .to_string();
    assert!(
        !err.contains("--mcp-keepalive"),
        "the stdio path must reach config loading, got: {err}"
    );
}

// ---------------------------------------------------------------------------
// Go `TestAttachTargetIsSessionID`
// ---------------------------------------------------------------------------

#[test]
fn attach_target_is_session_id() {
    // Explicit session IDs are the only attach targets that must not be
    // silently redirected when the session's tab has closed.
    for target in ["abc123", "0f9a-session", "PerryLink/session"] {
        assert!(
            super::attach_target_is_session_id(target),
            "target {target:?} names a session"
        );
    }
    for target in [
        "",
        "latest",
        "4242",
        "http://127.0.0.1:8080",
        "https://example.test",
    ] {
        assert!(
            !super::attach_target_is_session_id(target),
            "target {target:?} discovers a run"
        );
    }
}

// ---------------------------------------------------------------------------
// Go `TestResolveAttachTarget_*`
// ---------------------------------------------------------------------------

/// Go `TestResolveAttachTarget_SelectsSpawnedTabBySessionID`: the regression
/// test for selecting a TUI tab spawned after startup through
/// `serve mcp --attach=<session-id>`: the run's discovery record only knows
/// the initial session, so the CLI lookup must find the spawned tab among the
/// run's live sessions instead of failing in the registry lookup first
/// (#4909 review).
#[tokio::test(flavor = "multi_thread")]
async fn resolve_attach_target_selects_spawned_tab_by_session_id() {
    let srv = attach_sessions_server(&["spawned-a", "spawned-b"]);
    let runs = FakeAttachRuns {
        records: vec![attach_test_record(srv.url(), "initial-closed")],
    };

    let (addr, session_id) = resolve_attach_target(&Context::background(), &runs, "spawned-b")
        .await
        .expect("a spawned tab must be selectable by its session ID");
    assert_eq!(srv.url(), addr);
    assert_eq!("spawned-b", session_id);
}

#[tokio::test(flavor = "multi_thread")]
async fn resolve_attach_target_selects_spawned_tab_by_unique_prefix() {
    let srv = attach_sessions_server(&["tab-alpha", "tab-beta"]);
    let runs = FakeAttachRuns {
        records: vec![attach_test_record(srv.url(), "initial-closed")],
    };

    let (_addr, session_id) = resolve_attach_target(&Context::background(), &runs, "tab-al")
        .await
        .expect("a unique prefix must select the tab");
    assert_eq!("tab-alpha", session_id);
}

#[tokio::test(flavor = "multi_thread")]
async fn resolve_attach_target_explicit_closed_tab_fails_clearly() {
    let srv = attach_sessions_server(&["spawned-a"]);
    let runs = FakeAttachRuns {
        records: vec![attach_test_record(srv.url(), "closed-initial")],
    };

    let err = resolve_attach_target(&Context::background(), &runs, "closed-initial")
        .await
        .expect_err("a closed tab must fail clearly")
        .to_string();
    assert!(err.contains("closed-initial"), "{err}");
    assert!(err.contains("no longer attached"), "{err}");
    assert!(err.contains("spawned-a"), "the error must list the live sessions: {err}");
}

/// Go `TestResolveAttachTarget_ClosedRecordedSessionIsNeverPrefixRedirected`
/// pins the explicit-selection rule: naming the run's recorded initial session
/// whose tab is closed fails, even when another live tab has that ID as a
/// prefix. An explicitly selected closed session must never be silently
/// swapped for a different tab.
#[tokio::test(flavor = "multi_thread")]
async fn resolve_attach_target_closed_recorded_session_is_never_prefix_redirected() {
    let srv = attach_sessions_server(&["closed-initial-2"]);
    let runs = FakeAttachRuns {
        records: vec![attach_test_record(srv.url(), "closed-initial")],
    };

    let err = resolve_attach_target(&Context::background(), &runs, "closed-initial")
        .await
        .expect_err("a closed recorded session must not be redirected")
        .to_string();
    assert!(err.contains("no longer attached"), "{err}");
    assert!(err.contains("closed-initial-2"), "{err}");
}

#[tokio::test(flavor = "multi_thread")]
async fn resolve_attach_target_unknown_session_fails_instead_of_redirecting() {
    let srv = attach_sessions_server(&["spawned-a"]);
    let runs = FakeAttachRuns {
        records: vec![attach_test_record(srv.url(), "closed-initial")],
    };

    let err = resolve_attach_target(&Context::background(), &runs, "dead-tab")
        .await
        .expect_err("an unknown session must fail")
        .to_string();
    assert!(err.contains("dead-tab"), "{err}");
    assert!(
        err.contains("not attached to any live docker-agent run"),
        "{err}"
    );
    assert!(err.contains("spawned-a"), "{err}");
}

/// Go `TestResolveAttachTarget_SelectsTabOnSecondRun` covers several
/// `--listen` runs: a tab that registry records do not know about must be
/// found on the run that actually serves it, not on whichever run the registry
/// lookup returns first.
#[tokio::test(flavor = "multi_thread")]
async fn resolve_attach_target_selects_tab_on_second_run() {
    let first = attach_sessions_server(&["tab-1"]);
    let second = attach_sessions_server(&["tab-2"]);
    let runs = FakeAttachRuns {
        records: vec![
            attach_test_record(first.url(), "initial-1"),
            attach_test_record(second.url(), "initial-2"),
        ],
    };

    let (addr, session_id) = resolve_attach_target(&Context::background(), &runs, "tab-2")
        .await
        .expect("the tab on the second run must be selectable");
    assert_eq!(second.url(), addr);
    assert_eq!("tab-2", session_id);
}

/// Go `TestResolveAttachTarget_StalledRunDoesNotDelayHealthyExactMatch` is
/// the regression test for the third #4931 review: a TUI suspended with
/// Ctrl+Z keeps its registry record but cannot answer HTTP, so a serial
/// discovery waited for the full request timeout on it before the healthy run
/// holding the requested session was even queried. Discovery probes
/// concurrently under a short overall deadline, so the healthy exact match is
/// selected promptly.
#[tokio::test(flavor = "multi_thread")]
async fn resolve_attach_target_stalled_run_does_not_delay_healthy_exact_match() {
    let stalled = attach_stalled_sessions_server();
    let healthy = attach_sessions_server(&["spawned-b"]);
    let runs = FakeAttachRuns {
        records: vec![
            // The suspended unrelated run comes first, so a serial scan would
            // stall on it before reaching the healthy run.
            attach_test_record(stalled.url(), "stalled-initial"),
            attach_test_record(healthy.url(), "initial-tab-spawned-b"),
        ],
    };

    let start = Instant::now();
    let (addr, session_id) = resolve_attach_target(&Context::background(), &runs, "spawned-b")
        .await
        .expect("the healthy exact match must be selected");
    let elapsed = start.elapsed();

    assert_eq!(healthy.url(), addr, "the healthy run must serve the selected tab");
    assert_eq!(
        "spawned-b", session_id,
        "the exact match on the healthy run must win"
    );
    assert!(
        elapsed < Duration::from_secs(5),
        "a stalled unrelated run must not delay a healthy exact match for the full request timeout"
    );
}

/// Go `TestResolveAttachTarget_StalledRunBlocksPartialMatchBinding` is the
/// regression test for the fourth #4931 review: the bounded discovery deadline
/// used to turn a partial match on the run that answered into a "unique"
/// match, even though the run that did not answer within
/// `attachDiscoveryTimeout` may serve another tab whose ID also contains the
/// target. A timed-out probe leaves a partial match unverified, so the lookup
/// must not bind the proxy to it; it must ask for the full session ID or a
/// retry.
#[tokio::test(flavor = "multi_thread")]
async fn resolve_attach_target_stalled_run_blocks_partial_match_binding() {
    let stalled = attach_stalled_sessions_server();
    let healthy = attach_sessions_server(&["ab12-spawned"]);
    let runs = FakeAttachRuns {
        records: vec![
            attach_test_record(stalled.url(), "stalled-initial"),
            attach_test_record(healthy.url(), "initial-tab"),
        ],
    };

    let err = resolve_attach_target(&Context::background(), &runs, "ab12")
        .await
        .expect_err("a timed-out probe must not turn a partial match into a unique one")
        .to_string();
    assert!(err.contains("full session ID"), "the error must ask for the full session ID: {err}");
    assert!(err.contains("retry"), "the error must offer a retry: {err}");
    assert!(
        err.contains("ab12-spawned"),
        "the partial match is reported to the caller: {err}"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn resolve_attach_target_stalled_run_still_allows_healthy_exact_match() {
    // Same two runs, but the target is the healthy run's complete session ID:
    // a full-ID match does not depend on the unanswered run, so it still binds.
    let stalled = attach_stalled_sessions_server();
    let healthy = attach_sessions_server(&["ab12-spawned"]);
    let runs = FakeAttachRuns {
        records: vec![
            attach_test_record(stalled.url(), "stalled-initial"),
            attach_test_record(healthy.url(), "initial-tab"),
        ],
    };

    let (addr, session_id) = resolve_attach_target(&Context::background(), &runs, "ab12-spawned")
        .await
        .expect("a full-ID match must not depend on the unanswered run");
    assert_eq!(healthy.url(), addr);
    assert_eq!("ab12-spawned", session_id);
}

#[tokio::test(flavor = "multi_thread")]
async fn resolve_attach_target_run_discovery_still_resolves_live_tab() {
    let srv = attach_sessions_server(&["spawned-a"]);
    let runs = FakeAttachRuns {
        records: vec![attach_test_record(srv.url(), "closed-initial")],
    };

    // Discovered by pid and by latest: both resolve the only live tab after
    // the run's initial tab was closed.
    for target in ["4242", "", "latest"] {
        let (addr, session_id) = resolve_attach_target(&Context::background(), &runs, target)
            .await
            .unwrap_or_else(|e| panic!("target {target:?}: {e}"));
        assert_eq!(srv.url(), addr, "target {target:?}");
        assert_eq!("spawned-a", session_id, "target {target:?}");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn resolve_attach_target_run_discovery_fails_when_ambiguous() {
    let srv = attach_sessions_server(&["tab-a", "tab-b"]);
    let runs = FakeAttachRuns {
        records: vec![attach_test_record(srv.url(), "closed-initial")],
    };

    let err = resolve_attach_target(&Context::background(), &runs, "4242")
        .await
        .expect_err("two live tabs must be ambiguous")
        .to_string();
    assert!(err.contains("tab-a"), "{err}");
    assert!(err.contains("tab-b"), "{err}");
    assert!(err.contains("--attach=<session-id>"), "{err}");
}

/// Go `TestResolveAttachTarget_LiveExactMatchWinsOverRecordedInitialTab` is
/// the regression test for the second #4931 review: the recorded initial tab
/// is live and its ID contains the spawned tab's full ID, so resolving the
/// recorded run first would silently bind the proxy to the initial tab even
/// though the caller named the spawned tab exactly. A live exact match must
/// win.
#[tokio::test(flavor = "multi_thread")]
async fn resolve_attach_target_live_exact_match_wins_over_recorded_initial_tab() {
    let srv = attach_sessions_server(&["initial-tab-spawned-xyz", "spawned-xyz"]);
    let runs = FakeAttachRuns {
        records: vec![attach_test_record(srv.url(), "initial-tab-spawned-xyz")],
    };

    let (addr, session_id) =
        resolve_attach_target(&Context::background(), &runs, "spawned-xyz")
            .await
            .expect("the live exact match must win");
    assert_eq!(srv.url(), addr);
    assert_eq!(
        "spawned-xyz", session_id,
        "the live exact match must win over the recorded initial tab's ID"
    );

    // Naming the live initial tab exactly still selects it.
    let (_addr, session_id) = resolve_attach_target(
        &Context::background(),
        &runs,
        "initial-tab-spawned-xyz",
    )
    .await
    .expect("the live initial tab must be selectable by its full ID");
    assert_eq!("initial-tab-spawned-xyz", session_id);
}

/// Go `TestResolveAttachTarget_AmbiguousPartialMatchIsReported` pins the
/// other half of the rule: when both the initial and the spawned tab are live
/// and a partial id matches both, the lookup must report the ambiguity instead
/// of silently selecting the recorded initial tab (#4931 review).
#[tokio::test(flavor = "multi_thread")]
async fn resolve_attach_target_ambiguous_partial_match_is_reported() {
    let srv = attach_sessions_server(&["initial-a1b2-tab", "a1b2-spawned"]);
    let runs = FakeAttachRuns {
        records: vec![attach_test_record(srv.url(), "initial-a1b2-tab")],
    };

    let err = resolve_attach_target(&Context::background(), &runs, "a1b2")
        .await
        .expect_err("a partial match on two live tabs must be ambiguous")
        .to_string();
    assert!(err.contains("ambiguous"), "{err}");
    assert!(err.contains("initial-a1b2-tab"), "{err}");
    assert!(err.contains("a1b2-spawned"), "{err}");
}

// ---------------------------------------------------------------------------
// Go `TestMCPAttach*` (command level)
// ---------------------------------------------------------------------------

/// Go `TestMCPAttachAdvertisedCommandSelectsNamedTab` covers the command the
/// CLI advertises in its errors and docs (`--attach=<session-id>`): it must
/// parse through the real command and select the named live tab. Earlier
/// coverage called `resolve_attach_target` directly, which hid pflag's
/// NoOptDefVal parsing (#4931 review).
#[tokio::test(flavor = "multi_thread")]
async fn mcp_attach_advertised_command_selects_named_tab() {
    // The recorded initial tab is live next to the spawned tab: a command
    // that ignores the explicit ID and resolves the most recent run would
    // select the initial tab and fail this test (#4931 review).
    let srv = attach_sessions_server(&["initial-tab", "spawned-b"]);
    let recorder = Arc::new(RecordingStartAttach::default());
    let wiring = McpWiring {
        attach_runs: Some(Arc::new(FakeAttachRuns {
            records: vec![attach_test_record(srv.url(), "initial-tab")],
        })),
        start_attach: Some(recorder.clone()),
    };

    run_attach_command(&["--attach=spawned-b"], wiring)
        .await
        .expect("the advertised command form must run");
    let rec = recorder.0.lock().expect("recorder lock");
    assert_eq!(1, rec.calls);
    assert_eq!(srv.url(), rec.addr);
    assert_eq!("spawned-b", rec.session_id);
}

/// Go `TestMCPAttachSpaceSeparatedValueSelectsNamedTab` keeps the
/// space-separated spelling working: pflag gives `--attach` its "latest"
/// default and leaves the value as a positional argument, so the command must
/// not drop it and attach to the most recent run instead (#4931 review).
#[tokio::test(flavor = "multi_thread")]
async fn mcp_attach_space_separated_value_selects_named_tab() {
    // Same two-live-tab fixture as the advertised spelling: with the recorded
    // initial tab also live, selecting anything but the named spawned tab
    // would mean the space-separated value was dropped and "latest" resolved
    // instead.
    let srv = attach_sessions_server(&["initial-tab", "spawned-b"]);
    let recorder = Arc::new(RecordingStartAttach::default());
    let wiring = McpWiring {
        attach_runs: Some(Arc::new(FakeAttachRuns {
            records: vec![attach_test_record(srv.url(), "initial-tab")],
        })),
        start_attach: Some(recorder.clone()),
    };

    run_attach_command(&["--attach", "spawned-b"], wiring)
        .await
        .expect("the space-separated value must select the named tab");
    let rec = recorder.0.lock().expect("recorder lock");
    assert_eq!(1, rec.calls);
    assert_eq!(srv.url(), rec.addr);
    assert_eq!("spawned-b", rec.session_id);
}

/// Go `TestMCPAttachDoesNotStartProxyOnUnverifiedPartialMatch` is the
/// command-level half of the fourth #4931 review: with a stalled run and a
/// healthy run whose only answered tab contains the requested partial ID, the
/// advertised command must fail with the "full session ID or retry" guidance
/// and must not start the stdio proxy at all.
#[tokio::test(flavor = "multi_thread")]
async fn mcp_attach_does_not_start_proxy_on_unverified_partial_match() {
    let stalled = attach_stalled_sessions_server();
    let healthy = attach_sessions_server(&["ab12-spawned"]);
    let recorder = Arc::new(RecordingStartAttach::default());
    let wiring = McpWiring {
        attach_runs: Some(Arc::new(FakeAttachRuns {
            records: vec![
                attach_test_record(stalled.url(), "stalled-initial"),
                attach_test_record(healthy.url(), "initial-tab"),
            ],
        })),
        start_attach: Some(recorder.clone()),
    };

    let err = run_attach_command(&["--attach=ab12"], wiring)
        .await
        .expect_err("an unverified partial match must fail instead of attaching")
        .to_string();
    assert_eq!(
        0,
        recorder.0.lock().expect("recorder lock").calls,
        "the stdio proxy must not be started on an unverified partial match"
    );
    assert!(err.contains("full session ID"), "the error must ask for the full session ID: {err}");
    assert!(err.contains("retry"), "the error must offer a retry: {err}");
}

/// Go `TestMCPAttachWithoutValueSelectsMostRecentRun` pins the bare `--attach`
/// meaning: the most recent run, whose live recorded initial tab is selected.
/// A spawned tab is live too, so a leaked value from the bare spelling would
/// select it instead (#4931 review).
#[tokio::test(flavor = "multi_thread")]
async fn mcp_attach_without_value_selects_most_recent_run() {
    let srv = attach_sessions_server(&["initial-tab", "spawned-b"]);
    let recorder = Arc::new(RecordingStartAttach::default());
    let wiring = McpWiring {
        attach_runs: Some(Arc::new(FakeAttachRuns {
            records: vec![attach_test_record(srv.url(), "initial-tab")],
        })),
        start_attach: Some(recorder.clone()),
    };

    run_attach_command(&["--attach"], wiring)
        .await
        .expect("bare --attach must run");
    let rec = recorder.0.lock().expect("recorder lock");
    assert_eq!(1, rec.calls);
    assert_eq!(srv.url(), rec.addr);
    assert_eq!(
        "initial-tab", rec.session_id,
        "bare --attach must select the most recent run's live initial tab, not a tab spawned after startup"
    );
}