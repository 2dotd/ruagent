//! Port of docker-agent `pkg/acp/list.go` (all 137 lines): the pure
//! pagination / cursor / path-validation core of `Agent.ListSessions`,
//! which lists metadata only, never conversation histories.
//!
//! Go's RPC wrapper — the `session/list` span, `beginOperation` /
//! `finishOperation` accounting, the `ctx.Err()` cancellation checks and the
//! `GetSessionSummaries` store call (wrapped as `failed to list sessions:
//! %w`) — belongs to the unported Agent layer and stays pending;
//! [`list_sessions_page`] is the metadata-only computation over summaries
//! the caller already fetched.
//!
//! Deviations:
//! - Go's `sessionListPaths` reads the agent's live session map under a
//!   mutex and falls back to `summary.WorkingDir`; here the caller supplies
//!   the `active_paths` closure returning Go's snapshot pair
//!   (active sessions) or `(summary.working_dir, vec![])`.
//! - Go tracks the page anchor `last` as a zero-valued `session.Summary`;
//!   the page is only full after at least one session was appended, so
//!   `Option<Summary>` + `expect` is the faithful stand-in.
//! - Base64: `URL_SAFE_NO_PAD` (base64 0.22) matches Go's
//!   `base64.RawURLEncoding.Strict()` — URL alphabet, no padding in either
//!   direction, non-canonical trailing bits rejected.
//! - Cursor JSON: chrono's `DateTime<Utc>` serde output is RFC3339 with
//!   `AutoSi` precision (trailing zeros trimmed), the shape Go's
//!   `time.Time` JSON produces; Go's zero `time.Time` maps to
//!   `0001-01-01T00:00:00Z`. Go's `json.Unmarshal` of `null` into a struct
//!   value is a no-op (the zero cursor then fails the canonical check), so
//!   the payload decodes through `Option` and `None` rebuilds the zero
//!   cursor — same rejection, same message.

use std::cmp::Ordering;

use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine;
use chrono::{DateTime, Utc};
use ruagent_runtime::session::store::Summary;
use serde::{Deserialize, Serialize};
use serde_json::json;

use crate::filesystem::{clean, is_abs};
use crate::sdk::errors::RequestError;
use crate::sdk::types_gen::{ListSessionsResponse, SessionInfo};

/// Go `sessionListPageSize` (list.go:20).
pub const SESSION_LIST_PAGE_SIZE: usize = 50;

/// Go `sessionListCursor` (list.go:22-27). Field declaration order is the
/// canonical wire order: the parse check re-marshals and byte-compares, and
/// serde emits struct fields in declaration order exactly like Go's
/// `json.Marshal`. Every field defaults so a payload missing fields reaches
/// the canonical byte check with Go's message instead of failing
/// deserialization first.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SessionListCursor {
    /// Go `Version` (json `"v"`); only `1` is accepted.
    #[serde(default, rename = "v")]
    pub version: i64,
    #[serde(default)]
    pub cwd: String,
    #[serde(default = "zero_utc", rename = "createdAt")]
    pub created_at: DateTime<Utc>,
    #[serde(default)]
    pub id: String,
}

/// Go's zero `time.Time` (`0001-01-01T00:00:00Z`), which serde serializes
/// identically (chrono formats years 0-9999 zero-padded and drops a zero
/// nanosecond fraction).
fn zero_utc() -> DateTime<Utc> {
    DateTime::parse_from_rfc3339("0001-01-01T00:00:00Z")
        .expect("year 1 RFC3339 is valid")
        .with_timezone(&Utc)
}

fn zero_cursor() -> SessionListCursor {
    SessionListCursor {
        version: 0,
        cwd: String::new(),
        created_at: zero_utc(),
        id: String::new(),
    }
}

/// Go `parseSessionListCursor` (list.go:29-44): accepts only the canonical
/// shape we emit — strict base64url (no padding), exact JSON bytes after
/// re-marshal (all fields, no extras, no duplicates, no trailing data),
/// version 1, non-empty id, and `cwd` equal to the request's filter.
pub fn parse_session_list_cursor(raw: &str, cwd: &str) -> Result<SessionListCursor, String> {
    let data = URL_SAFE_NO_PAD
        .decode(raw)
        .map_err(|_| "invalid session list cursor")?;
    let cursor = serde_json::from_slice::<Option<SessionListCursor>>(&data)
        .map_err(|_| "invalid session list cursor")?
        .unwrap_or_else(zero_cursor);
    // Accept only the canonical shape we emit, including all fields and no extras.
    let canonical = serde_json::to_vec(&cursor).map_err(|_| "invalid session list cursor")?;
    if data != canonical || cursor.version != 1 || cursor.id.is_empty() || cursor.cwd != cwd {
        return Err("invalid session list cursor or mismatched cwd filter".to_string());
    }
    Ok(cursor)
}

/// Go's inline cursor encoding in `ListSessions` (list.go:112-117):
/// canonical JSON → strict unpadded base64url.
pub fn encode_session_list_cursor(cursor: &SessionListCursor) -> Result<String, String> {
    let data =
        serde_json::to_vec(cursor).map_err(|err| format!("encoding session list cursor: {err}"))?;
    Ok(URL_SAFE_NO_PAD.encode(data))
}

/// Go `validListWorkingDir` (list.go:46-48).
pub fn valid_list_working_dir(cwd: &str) -> bool {
    is_abs(cwd) && !cwd.contains('\0')
}

fn invalid_params(msg: &str) -> RequestError {
    // Go: `acp.NewInvalidParams(msg)` — the message stays "Invalid params"
    // and the text rides along as the plain-string `data`.
    RequestError::invalid_params(Some(json!(msg)))
}

/// Go `(*Agent).ListSessions` (list.go:51-127), the metadata-only core:
/// sort the summaries newest-first (id ascending as the tie-break), apply
/// the cursor anchor, the cwd filter and the page cap, and emit the next
/// cursor when the page overflowed. `active_paths` supplies Go's
/// `sessionListPaths` snapshot pair per summary.
pub fn list_sessions_page(
    summaries: &[Summary],
    cwd: Option<&str>,
    cursor: Option<&str>,
    active_paths: impl Fn(&Summary) -> (String, Vec<String>),
) -> Result<ListSessionsResponse, RequestError> {
    let mut cwd_filter = String::new();
    if let Some(cwd) = cwd {
        if !valid_list_working_dir(cwd) {
            return Err(invalid_params("cwd must be an absolute path"));
        }
        cwd_filter = clean(cwd);
    }
    let cursor = match cursor {
        Some(raw) => {
            Some(parse_session_list_cursor(raw, &cwd_filter).map_err(|err| invalid_params(&err))?)
        }
        None => None,
    };

    // Go clones the store's slice before sorting (list.go:82-89): stores need
    // not break timestamp ties and callers may own the returned slice, so
    // listing must not reorder it. Here the input is borrowed; the sorted
    // clone carries the reordering.
    let mut sorted: Vec<Summary> = summaries.to_vec();
    sorted.sort_by(|a, b| {
        b.created_at
            .cmp(&a.created_at)
            .then_with(|| a.id.cmp(&b.id))
    });

    let mut result = ListSessionsResponse {
        meta: None,
        next_cursor: None,
        // Go: `make([]acp.SessionInfo, 0, sessionListPageSize)` — always a
        // non-nil slice; Rust's `Vec` serializes as `[]` when empty.
        sessions: Vec::with_capacity(SESSION_LIST_PAGE_SIZE),
    };
    let mut last: Option<Summary> = None;
    for summary in &sorted {
        if let Some(cursor) = &cursor {
            // Skip everything the anchor has passed: strictly newer
            // timestamps, or the same timestamp at an id <= the anchor.
            let order = summary.created_at.cmp(&cursor.created_at);
            if order == Ordering::Greater || (order == Ordering::Equal && summary.id <= cursor.id) {
                continue;
            }
        }
        let (working_dir, additional_dirs) = active_paths(summary);
        if summary.id.is_empty() || !valid_list_working_dir(&working_dir) {
            continue;
        }
        let working_dir = clean(&working_dir);
        if !cwd_filter.is_empty() && working_dir != cwd_filter {
            continue;
        }
        if result.sessions.len() == SESSION_LIST_PAGE_SIZE {
            // Go's `last` is the zero-valued `session.Summary` until a
            // session is appended; a full page always has one.
            let last = last.expect("a full page always has a previous session");
            let next = encode_session_list_cursor(&SessionListCursor {
                version: 1,
                cwd: cwd_filter.clone(),
                created_at: last.created_at,
                id: last.id,
            })
            .map_err(RequestError::internal)?;
            result.next_cursor = Some(next);
            break;
        }
        // Go: `Title: &summary.Title` — always a non-nil pointer, so an
        // empty title still serializes as `"title": ""`.
        result.sessions.push(SessionInfo {
            meta: None,
            additional_directories: additional_dirs,
            cwd: working_dir,
            session_id: summary.id.clone(),
            title: Some(summary.title.clone()),
            // Go never sets `UpdatedAt` (the wire test asserts its absence).
            updated_at: None,
        });
        last = Some(summary.clone());
    }
    Ok(result)
}

#[cfg(test)]
#[path = "list_tests.rs"]
mod list_tests;

#[cfg(test)]
#[path = "list_rpc_tests.rs"]
mod list_rpc_tests;
