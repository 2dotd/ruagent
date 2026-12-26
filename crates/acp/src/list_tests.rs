//! Port of the pure unit cases from docker-agent `pkg/acp/list_test.go`.
//!
//! Skipped — Agent RPC / corrupt-store wiring, pending on the unported
//! Agent layer (noted in docs/port/acp.md):
//! - `TestListSessionsWireMetadata` (JSON-RPC wire assertions).
//! - `TestListSessionsDoesNotLoadCorruptMessageHistory` (corrupt sqlite
//!   item payload; the SQLite summary SQL already never reads message_json).
//! - `TestListSessionsRejectsInvalidParams` store-error propagation and
//!   context-cancellation cases; the validation/cursor half is ported.
//! - `TestListSessionsCursorRejectsChangedFilterOnWire` is ported at the
//!   pure level (`changed_filter_rejected`); the transport half stays with
//!   the wire tests above.
//! - `TestListSessionsStoreSummariesExcludeChildren` uses the in-memory
//!   sqlite store instead of Go's on-disk temp-file one (same schema and
//!   query); the store `Close` cleanup has no observable assertion here.

use std::collections::HashMap;
use std::path::Path;
use std::sync::Arc;

use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine;
use chrono::{DateTime, Duration, Utc};
use ruagent_runtime::session::store::{
    InMemorySessionStore, SqliteSessionStore, Store, Summary,
};
use ruagent_runtime::session::Session;
use serde_json::json;

use super::{
    encode_session_list_cursor, list_sessions_page, parse_session_list_cursor,
    valid_list_working_dir, SessionListCursor, SESSION_LIST_PAGE_SIZE,
};
use crate::sdk::types_gen::ListSessionsResponse;

fn path_str(path: &Path) -> &str {
    path.to_str().expect("tempdir paths are UTF-8")
}

/// Go's zero `time.Time` (year 1), which `Summary` has no richer
/// representation for.
fn zero() -> DateTime<Utc> {
    super::zero_utc()
}

fn ts(rfc3339: &str) -> DateTime<Utc> {
    DateTime::parse_from_rfc3339(rfc3339)
        .unwrap()
        .with_timezone(&Utc)
}

fn make_summary(id: &str, title: &str, working_dir: &str, created_at: DateTime<Utc>) -> Summary {
    Summary {
        id: id.into(),
        title: title.into(),
        created_at,
        starred: false,
        num_messages: 0,
        cost: 0.0,
        working_dir: working_dir.into(),
        attributes: Default::default(),
    }
}

/// Go `listIDs`: the session ids of a response, in order.
fn list_ids(response: &ListSessionsResponse) -> Vec<String> {
    response
        .sessions
        .iter()
        .map(|s| s.session_id.clone())
        .collect()
}

/// Go's `sessionListPaths` fallback for summaries with no live session:
/// `(summary.WorkingDir, nil)`.
fn fallback_paths(s: &Summary) -> (String, Vec<String>) {
    (s.working_dir.clone(), Vec::new())
}

/// The runtime `stores()` helper shape: memory + in-memory sqlite.
fn stores() -> Vec<(&'static str, Arc<dyn Store>)> {
    vec![
        ("memory", Arc::new(InMemorySessionStore::new())),
        ("sqlite", Arc::new(SqliteSessionStore::in_memory().unwrap())),
    ]
}

// Go TestListCursorRoundTripsZeroTimestamp (list_test.go:267).
#[test]
fn cursor_round_trips_zero_timestamp() {
    let cursor = SessionListCursor {
        version: 1,
        cwd: String::new(),
        created_at: zero(),
        id: "last".into(),
    };
    let raw = URL_SAFE_NO_PAD.encode(serde_json::to_vec(&cursor).unwrap());
    let parsed = parse_session_list_cursor(&raw, "").unwrap();
    assert_eq!(parsed.created_at, zero());
    assert_eq!(parsed.id, "last");
    assert!(parse_session_list_cursor(&"!".repeat(1024), "").is_err());
    // Addendum: the page encoder round-trips through the parser.
    let encoded = encode_session_list_cursor(&cursor).unwrap();
    assert_eq!(parse_session_list_cursor(&encoded, "").unwrap(), cursor);
}

// Go TestListSessionsWorkspaceMetadata (list_test.go:53).
#[test]
fn workspace_metadata() {
    let wd = tempfile::tempdir().unwrap();
    let extra = tempfile::tempdir().unwrap();
    let wd_str = path_str(wd.path()).to_string();
    let wd_dot = wd.path().join(".");
    let other = wd.path().join("other");
    let deleted = wd.path().join("no-longer-exists");
    let absent = wd.path().join("absent");
    let extra_str = path_str(extra.path()).to_string();
    let zero = zero();
    let summaries = vec![
        make_summary("other", "other", path_str(&other), zero),
        make_summary("relative", "", "relative", zero),
        make_summary("unknown", "", "", zero),
        make_summary("deleted", "", path_str(&deleted), zero),
        make_summary("clean", "clean", path_str(&wd_dot), zero),
        make_summary("active", "active", &wd_str, zero),
        make_summary("active-unknown", "", "", zero),
    ];
    // Go's live-session map: `active` carries an additional dir,
    // `active-unknown` is registered with a zero workspace.
    let live: HashMap<String, (String, Vec<String>)> = HashMap::from([
        (
            "active".to_string(),
            (wd_str.clone(), vec![extra_str.clone()]),
        ),
        ("active-unknown".to_string(), (String::new(), Vec::new())),
    ]);
    let snapshot = |s: &Summary| {
        live.get(&s.id)
            .cloned()
            .unwrap_or_else(|| (s.working_dir.clone(), Vec::new()))
    };
    let response = list_sessions_page(&summaries, None, None, snapshot).unwrap();
    assert_eq!(list_ids(&response), ["active", "clean", "deleted", "other"]);
    assert_eq!(response.sessions[0].additional_directories, [extra_str.as_str()]);
    assert!(response.sessions[0].updated_at.is_none());
    assert!(response.next_cursor.is_none());
    for info in &response.sessions {
        assert!(crate::filesystem::is_abs(&info.cwd));
        assert!(info.updated_at.is_none());
    }
    // Mutating the response must not leak into the live workspace snapshot.
    let mut response = list_sessions_page(&summaries, None, None, snapshot).unwrap();
    response.sessions[0].additional_directories[0] = "mutated".into();
    let active = summaries.iter().find(|s| s.id == "active").unwrap();
    assert_eq!(snapshot(active).1, [extra_str.as_str()]);
    for (cwd, ids) in [
        (wd_str.as_str(), vec!["active", "clean"]),
        (path_str(&wd_dot), vec!["active", "clean"]),
        (path_str(&deleted), vec!["deleted"]),
        (path_str(&absent), Vec::<&str>::new()),
    ] {
        let response = list_sessions_page(&summaries, Some(cwd), None, snapshot).unwrap();
        assert_eq!(list_ids(&response), ids, "cwd {cwd}");
    }
    assert_eq!(
        summaries[0].id, "other",
        "listing must not reorder store-owned summaries"
    );
}

// Go TestListSessionsFilterIsLexical (list_test.go:100).
#[test]
fn filter_is_lexical() {
    let wd = tempfile::tempdir().unwrap();
    let upper = wd.path().join("Project");
    let lower = wd.path().join("project");
    let zero = zero();
    let summaries = vec![
        make_summary("upper", "", path_str(&upper), zero),
        make_summary("lower", "", path_str(&lower), zero),
    ];
    let result =
        list_sessions_page(&summaries, Some(path_str(&upper)), None, fallback_paths).unwrap();
    assert_eq!(list_ids(&result), ["upper"]);
}

// Go TestListSessionsPagination (list_test.go:111).
#[test]
fn pagination() {
    let wd = tempfile::tempdir().unwrap();
    let other = tempfile::tempdir().unwrap();
    let wd_str = path_str(wd.path()).to_string();
    let other_str = path_str(other.path()).to_string();
    let timestamp = ts("2026-09-22T12:00:00.123456789Z");
    for count in [
        0usize,
        1,
        SESSION_LIST_PAGE_SIZE,
        SESSION_LIST_PAGE_SIZE + 1,
        SESSION_LIST_PAGE_SIZE * 2,
        SESSION_LIST_PAGE_SIZE * 2 + 1,
    ] {
        let mut summaries: Vec<Summary> = (0..count)
            .map(|i| make_summary(&format!("id-{i:03}"), "", &wd_str, timestamp))
            .collect();
        let want: Vec<String> = (0..count).map(|i| format!("id-{i:03}")).collect();
        // A newer summary in another workspace: the cwd filter must exclude
        // it without consuming page slots.
        summaries.push(make_summary(
            "filtered",
            "",
            &other_str,
            timestamp + Duration::hours(1),
        ));
        summaries.reverse();
        let mut got: Vec<String> = Vec::new();
        let mut cursor: Option<String> = None;
        let mut pages = 0;
        loop {
            let result =
                list_sessions_page(&summaries, Some(&wd_str), cursor.as_deref(), fallback_paths)
                    .unwrap();
            assert!(result.sessions.len() <= SESSION_LIST_PAGE_SIZE, "count {count}");
            got.extend(list_ids(&result));
            pages += 1;
            assert!(pages <= 3, "count {count}");
            match result.next_cursor {
                Some(next) => {
                    assert_eq!(result.sessions.len(), SESSION_LIST_PAGE_SIZE, "count {count}");
                    cursor = Some(next);
                }
                None => break,
            }
        }
        assert_eq!(got, want, "count {count}");
    }
}

// Go TestListSessionsCursorSurvivesDeletedAnchor (list_test.go:150).
#[test]
fn cursor_survives_deleted_anchor() {
    let wd = tempfile::tempdir().unwrap();
    let wd_str = path_str(wd.path()).to_string();
    // Go builds the timestamp in a +01:00 zone; the instant is 11:00 UTC.
    let timestamp = ts("2026-09-22T12:00:00.123456789+01:00");
    let mut summaries: Vec<Summary> = (0..SESSION_LIST_PAGE_SIZE + 2)
        .map(|i| {
            make_summary(
                &format!("id-{i:03}"),
                "",
                &wd_str,
                timestamp - Duration::nanoseconds(i as i64),
            )
        })
        .collect();
    summaries.push(make_summary("zero", "", &wd_str, zero()));
    let first = list_sessions_page(&summaries, None, None, fallback_paths).unwrap();
    let next = first.next_cursor.clone().expect("page overflowed");
    let anchor = first.sessions.last().unwrap().session_id.clone();
    // The anchor session is deleted and a newer one appears.
    summaries.retain(|s| s.id != anchor);
    summaries.push(make_summary(
        "newer",
        "",
        &wd_str,
        timestamp + Duration::hours(1),
    ));
    let second =
        list_sessions_page(&summaries, None, Some(&next), fallback_paths).unwrap();
    assert_eq!(list_ids(&second), ["id-050", "id-051", "zero"]);
    assert!(second.next_cursor.is_none());
}

// Go TestListSessionsRejectsInvalidParams (list_test.go:172), pure half.
#[test]
fn rejects_invalid_params() {
    let wd = tempfile::tempdir().unwrap();
    let wd_str = path_str(wd.path()).to_string();
    // Go rejects before touching the store; here validation precedes any
    // summary access, so an empty slice stands in for the store.
    let nul_cwd = format!("{wd_str}\u{0}");
    for cwd in ["", "relative", nul_cwd.as_str()] {
        let err = list_sessions_page(&[], Some(cwd), None, fallback_paths).unwrap_err();
        assert_eq!(err.code, -32602, "cwd {cwd:?}");
    }
    let err = list_sessions_page(&[], Some("relative"), None, fallback_paths).unwrap_err();
    assert_eq!(err.data, Some(json!("cwd must be an absolute path")));
    for raw in [
        "",
        "not-base64!",
        "null",
        "{}",
        r#"{"cwd":"","createdAt":"0001-01-01T00:00:00Z","id":"a"}"#,
        r#"{"v":1,"createdAt":"0001-01-01T00:00:00Z","id":"a"}"#,
        r#"{"v":1,"cwd":"","id":"a"}"#,
        r#"{"v":1,"cwd":"","createdAt":"0001-01-01T00:00:00Z"}"#,
        r#"{"v":1,"v":1,"cwd":"","createdAt":"0001-01-01T00:00:00Z","id":"a"}"#,
        r#"{"v":1,"cwd":"","createdAt":"0001-01-01T00:00:00Z","id":"a","id":"b"}"#,
        r#"{"v":2,"cwd":"","createdAt":"0001-01-01T00:00:00Z","id":"a"}"#,
        r#"{"v":1,"cwd":"","createdAt":"invalid","id":"a"}"#,
        r#"{"v":1,"cwd":"","createdAt":"0001-01-01T00:00:00Z","id":""}"#,
        r#"{"v":1,"cwd":"","createdAt":"0001-01-01T00:00:00Z","id":"a","extra":true}"#,
        r#"{"v":1,"cwd":"","createdAt":"0001-01-01T00:00:00Z","id":"a"} {}"#,
    ] {
        let cursor = URL_SAFE_NO_PAD.encode(raw.as_bytes());
        let err = list_sessions_page(&[], None, Some(&cursor), fallback_paths).unwrap_err();
        assert_eq!(err.code, -32602, "raw {raw}");
    }
    // A canonical cursor pinned to another cwd is rejected as mismatched.
    let cursor = encode_session_list_cursor(&SessionListCursor {
        version: 1,
        cwd: wd_str.clone(),
        created_at: zero(),
        id: "a".into(),
    })
    .unwrap();
    let err = list_sessions_page(&[], None, Some(&cursor), fallback_paths).unwrap_err();
    assert!(err.to_string().contains("mismatched cwd"), "{err}");
    // Addendum: the pure path-validation helper.
    assert!(valid_list_working_dir(&wd_str));
    assert!(!valid_list_working_dir("relative"));
    assert!(!valid_list_working_dir(""));
    assert!(!valid_list_working_dir(&nul_cwd));
}

// Go TestListSessionsCursorRejectsChangedFilterOnWire (list_test.go:299),
// pure half.
#[test]
fn changed_filter_rejected() {
    let wd = tempfile::tempdir().unwrap();
    let wd_str = path_str(wd.path()).to_string();
    let zero = zero();
    let summaries: Vec<Summary> = (0..SESSION_LIST_PAGE_SIZE + 1)
        .map(|i| make_summary(&format!("s-{i:03}"), "", &wd_str, zero))
        .collect();
    let first = list_sessions_page(&summaries, Some(&wd_str), None, fallback_paths).unwrap();
    let next = first.next_cursor.clone().expect("page overflowed");
    // Reusing the cursor without the cwd filter changes the cursor's cwd
    // contract: the second request must be rejected.
    let err = list_sessions_page(&summaries, None, Some(&next), fallback_paths).unwrap_err();
    assert_eq!(err.code, -32602);
}

// Go TestListSessionsStoreSummariesExcludeChildren (list_test.go:211).
//
// Go adds the child standalone (`AddSession` with `ParentID` set) and both
// stores filter it in `GetSessionSummaries`. The Rust SQLite store does the
// same (1:1 below); the Rust in-memory store has a documented gap there
// (docs/port/runtime.md — no `parent_id` filter, "harmless" because the
// runtime keeps sub-sessions embedded in the parent), so the memory variant
// links the child via `add_sub_session`, the shape the runtime actually
// stores.
#[tokio::test]
async fn store_summaries_exclude_children() {
    for (name, store) in stores() {
        let wd = tempfile::tempdir().unwrap();
        let wd_str = path_str(wd.path()).to_string();
        let root = Session::new()
            .with_working_dir(&wd_str)
            .with_title("root title");
        store.add_session(&root).await.unwrap();
        let child = Session::new()
            .with_working_dir(&wd_str)
            .with_parent_id(root.id.clone());
        if name == "memory" {
            store.add_sub_session(&root.id, &child).await.unwrap();
        } else {
            store.add_session(&child).await.unwrap();
        }
        let summaries = store.get_session_summaries().await.unwrap();
        let result = list_sessions_page(&summaries, None, None, fallback_paths).unwrap();
        assert_eq!(list_ids(&result), [root.id.as_str()], "{name}");
        assert_eq!(result.sessions[0].title.as_deref(), Some("root title"), "{name}");
        assert!(result.sessions[0].updated_at.is_none(), "{name}");
        store.close().await.unwrap();
    }
}