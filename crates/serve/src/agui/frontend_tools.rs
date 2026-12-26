//! Port of Go `pkg/agui/frontend_tools.go`: the frontend tool calls — the
//! calls the client (not the runtime) answers. Only the session-record half
//! is here; the server methods (`trackCalls`, `callSaver`, `storeAnswers`,
//! `checkToolNames`, `sessionToolNames`, `routeTargets`) need the server,
//! team and store seams and land with `server.rs`, and `matchToolResults`
//! needs `toolMessage`/`materialize` from `input.rs`/`content.rs` (blocked
//! on `promptattach`, qw-d3) — see `docs/port/serve-agui.md`.
//!
//! Deviations from the Go source:
//! - Go declares `callRecord` in `translator.go`; it lives here until
//!   `translator.rs` lands, then moves (same shape, same wire names).
//! - Go's `slog.Warn` on an unreadable record becomes a `tracing::warn!`.
//! - `storedCalls` returns the decoded records; Go returns nil on a parse
//!   error (same: an empty vec).

use std::collections::{HashMap, HashSet};

use ruagent_core::chat::{Message as ChatMessage, MessageRole};
use ruagent_runtime::session::{Message as SessionMessage, Session};
use serde::{Deserialize, Serialize};

/// Go `callsAttribute`: holds the tool calls of the last run that streamed
/// any: a later run maps the wire IDs the client answers to runtime calls.
/// Threads created before it existed lack it, even when empty.
pub const CALLS_ATTRIBUTE: &str = "ag-ui.tool-calls";

/// Go `unansweredToolResult`.
pub const UNANSWERED_TOOL_RESULT: &str = "the application did not answer this tool call";

/// Go `translator.go` `callRecord` (placed here until `translator.rs`
/// lands — see the module doc).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CallRecord {
    pub wire: String,
    /// Agent and id are the runtime call: each agent numbers its own calls.
    pub agent: String,
    pub id: String,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub frontend: bool,
}

/// Go `markRecorded`: marks a new thread as one whose streamed calls are
/// recorded.
pub fn mark_recorded(sess: &mut Session) {
    sess.set_attribute(CALLS_ATTRIBUTE, "[]");
}

/// Go `recordsCalls`: reports whether the thread records its streamed
/// calls. Older servers streamed calls they never stored: sub-session
/// calls, retracted or unanswered calls.
pub fn records_calls(sess: &Session) -> bool {
    sess.attributes.contains_key(CALLS_ATTRIBUTE)
}

/// Go `storedCalls`: returns the tool calls the thread recorded.
pub fn stored_calls(sess: &Session) -> Vec<CallRecord> {
    let Some(raw) = sess.attributes.get(CALLS_ATTRIBUTE) else {
        return Vec::new();
    };
    match serde_json::from_str::<Vec<CallRecord>>(raw) {
        Ok(records) => records,
        Err(err) => {
            tracing::warn!(
                session_id = %sess.id,
                error = %err,
                "Ignoring unreadable AG-UI tool calls"
            );
            Vec::new()
        }
    }
}

/// Go `legacyWireIDs`: returns the wire IDs a server without call records
/// may have streamed for the calls of the thread: X for the first call X of
/// a run, then X-2, X-3... Counting over the whole thread covers every
/// run.
pub fn legacy_wire_ids(sess: &Session) -> Vec<String> {
    let mut seen: HashMap<String, usize> = HashMap::new();
    let mut out = Vec::new();
    for m in sess.get_all_messages() {
        for tc in &m.message.tool_calls {
            if tc.id.is_empty() {
                continue;
            }
            let n = {
                let count = seen.entry(tc.id.clone()).or_insert(0);
                *count += 1;
                *count
            };
            if n == 1 {
                out.push(tc.id.clone());
            } else {
                out.push(format!("{}-{n}", tc.id));
            }
        }
    }
    out
}

/// Go `turnAgent`: returns the agent of the last assistant message of the
/// thread.
pub fn turn_agent(sess: &Session) -> String {
    for m in sess.own_messages().iter().rev() {
        if m.message.role == MessageRole::Assistant {
            return m.agent_name.clone();
        }
    }
    String::new()
}

/// Go `frontendResult`: the stored tool result of a frontend call.
pub fn frontend_result(
    agent_name: &str,
    call_id: &str,
    content: &str,
    is_error: bool,
) -> SessionMessage {
    SessionMessage::agent(
        agent_name,
        ChatMessage {
            role: MessageRole::Tool,
            tool_call_id: call_id.into(),
            content: content.into(),
            is_error,
            ..Default::default()
        },
    )
}

/// Go `pendingCall`: a frontend call that waits for the client's result.
#[derive(Debug, Clone, PartialEq)]
pub struct PendingCall {
    pub wire: String,
    pub id: String,
    pub name: String,
    pub agent: String,
    /// The stored result of a call that has one.
    pub result: String,
}

/// Go `answers`: the tool results of a run, matched against the frontend
/// calls pending on the thread. The `results`/`warnings` production halves
/// (`matchToolResults`) land with `input.rs`.
#[derive(Debug, Clone, Default)]
pub struct Answers {
    /// Results answer every pending call: an unanswered call gets an error.
    /// The client's answers come last, so a failed write always leaves one
    /// of them pending for the retry.
    pub results: Vec<SessionMessage>,
    pub unanswered: Vec<PendingCall>,
    /// The wire IDs of the pending calls the client answered.
    pub answered: Vec<String>,
    /// Counts the pending calls the client answered.
    pub given: usize,
    /// The input had tool messages, all already stored.
    pub history: bool,
    /// Continues the turn when the run has no new prompt: the agent whose
    /// calls the results answer.
    pub agent: String,
    /// The calls of the turn whose stored result the client may not have:
    /// an earlier attempt stored it, then failed.
    pub restream: Vec<PendingCall>,
    /// Names the content parts of the input the run skips.
    pub warnings: Vec<String>,
}

/// Go `pendingFrontendCalls`: returns the frontend calls of the last
/// assistant message of the thread that have no result, those that have
/// one, and the IDs of every stored tool result.
pub fn pending_frontend_calls(
    sess: &Session,
) -> (Vec<PendingCall>, Vec<PendingCall>, HashSet<String>) {
    let mut answered: HashMap<String, String> = HashMap::new();
    let mut stored: HashSet<String> = HashSet::new();
    // Sub-sessions hold no frontend call: their results are in the records.
    let msgs = sess.own_messages();
    let mut last: Option<usize> = None;
    for (i, m) in msgs.iter().enumerate() {
        match m.message.role {
            MessageRole::Assistant => {
                last = Some(i);
                answered.clear();
            }
            MessageRole::Tool => {
                answered.insert(m.message.tool_call_id.clone(), m.message.content.clone());
                stored.insert(m.message.tool_call_id.clone());
            }
            _ => {}
        }
    }
    let Some(last) = last else {
        return (Vec::new(), Vec::new(), stored);
    };
    // A runtime ID may come back in a later turn: the latest record wins.
    let owner = msgs[last].agent_name.clone();
    let mut frontend: HashMap<String, String> = HashMap::new();
    for r in stored_calls(sess) {
        if r.agent != owner {
            continue;
        }
        if r.frontend {
            frontend.insert(r.id.clone(), r.wire.clone());
        } else {
            frontend.remove(&r.id);
        }
    }
    let mut pending = Vec::new();
    let mut done = Vec::new();
    for tc in &msgs[last].message.tool_calls {
        let Some(wire) = frontend.get(&tc.id) else {
            continue;
        };
        let mut call = PendingCall {
            wire: wire.clone(),
            id: tc.id.clone(),
            name: tc.function.name.clone(),
            agent: owner.clone(),
            result: String::new(),
        };
        if let Some(result) = answered.get(&tc.id) {
            call.result = result.clone();
            done.push(call);
            continue;
        }
        pending.push(call);
    }
    (pending, done, stored)
}

/// Go `frontendResult`'s role check, kept for the wire tests: a stored
/// result is a tool message with a call ID.
#[cfg(test)]
fn stored_result_is_tool(msg: &SessionMessage) -> bool {
    msg.message.role == MessageRole::Tool && !msg.message.tool_call_id.is_empty()
}

#[cfg(test)]
mod tests {
    use super::*;
    use ruagent_core::tools::{FunctionCall, ToolCall};

    fn assistant_with_calls(agent: &str, calls: Vec<ToolCall>) -> SessionMessage {
        SessionMessage::agent(
            agent,
            ChatMessage {
                role: MessageRole::Assistant,
                tool_calls: calls,
                ..Default::default()
            },
        )
    }

    fn call(id: &str, name: &str) -> ToolCall {
        ToolCall {
            id: id.into(),
            kind: "function".into(),
            function: FunctionCall {
                name: name.into(),
                arguments: "{}".into(),
            },
            provider_id: String::new(),
        }
    }

    fn tool_result(agent: &str, call_id: &str, content: &str) -> SessionMessage {
        frontend_result(agent, call_id, content, false)
    }

    fn record(wire: &str, agent: &str, id: &str, frontend: bool) -> CallRecord {
        CallRecord {
            wire: wire.into(),
            agent: agent.into(),
            id: id.into(),
            frontend,
        }
    }

    fn stored(sess: &mut Session, records: Vec<CallRecord>) {
        sess.set_attribute(CALLS_ATTRIBUTE, serde_json::to_string(&records).unwrap());
    }

    #[test]
    fn mark_records_and_stored_calls_round_trip() {
        let mut sess = Session::new();
        assert!(!records_calls(&sess));
        mark_recorded(&mut sess);
        assert!(records_calls(&sess));
        assert!(stored_calls(&sess).is_empty());
        stored(&mut sess, vec![record("w1", "main", "c1", true)]);
        let records = stored_calls(&sess);
        assert_eq!(records.len(), 1);
        assert_eq!(records[0].wire, "w1");
        assert!(records[0].frontend);
    }

    #[test]
    fn stored_calls_ignores_unreadable_records() {
        let mut sess = Session::new();
        sess.set_attribute(CALLS_ATTRIBUTE, "not json");
        assert!(stored_calls(&sess).is_empty());
        // A valid empty array is records, not unreadable.
        sess.set_attribute(CALLS_ATTRIBUTE, "[]");
        assert!(records_calls(&sess));
        assert!(stored_calls(&sess).is_empty());
    }

    #[test]
    fn call_record_omits_a_backend_call_flag() {
        let backend = record("w1", "main", "c1", false);
        let json = serde_json::to_value(&backend).unwrap();
        assert!(json.get("frontend").is_none());
        let frontend = record("w1", "main", "c1", true);
        let json = serde_json::to_value(&frontend).unwrap();
        assert_eq!(json["frontend"], serde_json::json!(true));
        // The wire names are exactly Go's.
        assert_eq!(
            json.as_object().unwrap().keys().collect::<Vec<_>>(),
            vec!["wire", "agent", "id", "frontend"]
        );
    }

    #[test]
    fn legacy_wire_ids_counts_over_the_whole_thread() {
        let mut sess = Session::new();
        sess.add_message(assistant_with_calls(
            "main",
            vec![call("x", "a"), call("", "b"), call("x", "a")],
        ));
        sess.add_message(assistant_with_calls("main", vec![call("x", "a")]));
        assert_eq!(
            legacy_wire_ids(&sess),
            vec!["x".to_string(), "x-2".into(), "x-3".into()]
        );
    }

    #[test]
    fn turn_agent_returns_the_last_assistant_agent() {
        let mut sess = Session::new();
        sess.add_message(SessionMessage::user("hi"));
        sess.add_message(assistant_with_calls("worker", vec![]));
        assert_eq!(turn_agent(&sess), "worker");
        let empty = Session::new();
        assert_eq!(turn_agent(&empty), "");
    }

    #[test]
    fn frontend_result_is_a_stored_tool_message() {
        let msg = frontend_result("main", "c1", "out", true);
        assert!(stored_result_is_tool(&msg));
        assert_eq!(msg.message.content, "out");
        assert!(msg.message.is_error);
        assert_eq!(msg.agent_name, "main");
    }

    #[test]
    fn pending_calls_split_on_stored_results() {
        let mut sess = Session::new();
        mark_recorded(&mut sess);
        stored(
            &mut sess,
            vec![
                record("w1", "main", "c1", true),
                record("w2", "main", "c2", true),
                record("w3", "main", "c3", false),
            ],
        );
        sess.add_message(assistant_with_calls(
            "main",
            vec![
                call("c1", "frontend_a"),
                call("c2", "frontend_b"),
                call("c3", "server"),
            ],
        ));
        sess.add_message(tool_result("main", "c2", "done"));
        let (pending, done, stored_ids) = pending_frontend_calls(&sess);
        // c1 is pending, c2 done with its stored result, c3 is a server
        // call (not frontend): never pending.
        assert_eq!(pending.len(), 1);
        assert_eq!(pending[0].wire, "w1");
        assert_eq!(pending[0].name, "frontend_a");
        assert_eq!(pending[0].agent, "main");
        assert_eq!(done.len(), 1);
        assert_eq!(done[0].result, "done");
        assert!(stored_ids.contains("c2"));
        assert!(!stored_ids.contains("c1"));
    }

    #[test]
    fn pending_calls_ignore_threads_without_an_assistant_message() {
        let mut sess = Session::new();
        mark_recorded(&mut sess);
        sess.add_message(SessionMessage::user("hi"));
        let (pending, done, stored_ids) = pending_frontend_calls(&sess);
        assert!(pending.is_empty());
        assert!(done.is_empty());
        assert!(stored_ids.is_empty());
    }

    #[test]
    fn the_latest_record_wins_over_an_earlier_frontend_flag() {
        let mut sess = Session::new();
        mark_recorded(&mut sess);
        stored(
            &mut sess,
            vec![
                record("w1", "main", "c1", true),
                // The same runtime ID came back as a server call: the
                // latest record removes it from the frontend set.
                record("w4", "main", "c1", false),
            ],
        );
        sess.add_message(assistant_with_calls("main", vec![call("c1", "t")]));
        let (pending, _, _) = pending_frontend_calls(&sess);
        assert!(pending.is_empty());
    }

    #[test]
    fn answers_of_other_agents_do_not_make_calls_pending() {
        let mut sess = Session::new();
        mark_recorded(&mut sess);
        stored(&mut sess, vec![record("w1", "worker", "c1", true)]);
        // The last assistant message belongs to "main": the worker's
        // record does not count.
        sess.add_message(assistant_with_calls("main", vec![call("c1", "t")]));
        let (pending, _, _) = pending_frontend_calls(&sess);
        assert!(pending.is_empty());
    }
}
