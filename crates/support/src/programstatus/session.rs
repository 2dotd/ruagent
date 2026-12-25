//! Session state machine for tracking conversation status.
//! Ported from `docker-agent/pkg/programstatus/session.go`.
//!
//! The Go code uses `tea.Msg` (Bubble Tea messages) and type-switches on
//! `runtime.*Event` types. In Rust we model those as a `SessionEvent` enum
//! since the session module only needs to pattern-match on them.

use super::status::Status;

/// Runtime event types consumed by Session::apply.
/// Mirrors the subset of docker-agent/pkg/runtime events used in programstatus.
#[derive(Clone, Debug)]
pub enum SessionEvent {
    StreamStarted { session_id: String },
    StreamStopped { session_id: String, reason: String },
    SessionRecovered { session_id: String },
    Error { session_id: String, error: String },
    ElicitationClosed { elicitation_id: String },
    ToolCallConfirmation { tool_call_id: String },
    MaxIterationsReached,
    ElicitationRequest { session_id: String, elicitation_id: String, meta: std::collections::HashMap<String, serde_json::Value> },
    ToolCall { tool_call_id: String },
    SessionCompaction { session_id: String, status: String, outcome: String },
}

/// Compaction outcome constants (from runtime/event.go).
pub const COMPACTION_OUTCOME_APPLIED: &str = "applied";
pub const COMPACTION_OUTCOME_SKIPPED: &str = "skipped";
pub const COMPACTION_OUTCOME_FAILED: &str = "failed";

/// Session tracks a conversation independently of whether its UI is visible.
#[derive(Debug, Default)]
pub struct Session {
    status: Status,
    failed: bool,
    canceled: bool,
    accepted: bool,
    streaming: bool,
    foreground: String,
    children: std::collections::HashSet<String>,
    pending: Vec<SessionEvent>,
}

impl Session {
    pub fn new() -> Self {
        Self::default()
    }

    /// Status returns the oldest unanswered prompt, or the conversation's state.
    pub fn status(&self) -> Status {
        if let Some(pending) = self.pending.first() {
            return prompt_status(pending);
        }
        if self.status.state.is_empty() {
            return Status { state: "idle".to_string(), ..Default::default() };
        }
        self.status.clone()
    }

    /// Apply consumes accepted runtime events. Only the outer foreground stream
    /// finishes a turn; detached prompts survive foreground boundaries.
    pub fn apply(&mut self, session_id: &str, event: SessionEvent) {
        let is_root = |id: &str| id.is_empty() || id == session_id;

        match event {
            SessionEvent::StreamStarted { session_id: ref ev_sid } => {
                if self.canceled {
                    return;
                }
                if is_root(ev_sid) || !self.streaming {
                    if !self.accepted {
                        self.start(session_id);
                    }
                    self.foreground = ev_sid.clone();
                    self.streaming = true;
                } else {
                    self.children.insert(ev_sid.clone());
                }
            }
            SessionEvent::StreamStopped { session_id: ref ev_sid, ref reason } => {
                self.pending.retain(|msg| {
                    !matches!(msg, SessionEvent::ElicitationRequest { session_id, .. } if session_id == ev_sid)
                });
                if !is_root(ev_sid) && (!self.streaming || ev_sid != &self.foreground) {
                    return;
                }
                self.finish(session_id, reason);
            }
            SessionEvent::SessionRecovered { session_id: ref ev_sid } => {
                if is_root(ev_sid) {
                    self.cancel(session_id);
                    self.canceled = false;
                }
            }
            SessionEvent::Error { session_id: ref ev_sid, .. } => {
                if self.canceled {
                    return;
                }
                if is_root(ev_sid) || ev_sid == &self.foreground || (self.accepted && !self.streaming) {
                    self.failed = true;
                    if self.status.state != "working" {
                        self.status = Status { state: "error".to_string(), ..Default::default() };
                    }
                }
            }
            SessionEvent::ElicitationClosed { ref elicitation_id } => {
                self.pending.retain(|msg| {
                    !matches!(msg, SessionEvent::ElicitationRequest { elicitation_id: eid, .. } if eid == elicitation_id)
                });
            }
            SessionEvent::ToolCallConfirmation { .. } | SessionEvent::MaxIterationsReached | SessionEvent::ElicitationRequest { .. } => {
                self.pending.push(event);
            }
            SessionEvent::ToolCall { ref tool_call_id } => {
                self.pending.retain(|msg| {
                    !matches!(msg, SessionEvent::ToolCallConfirmation { tool_call_id: tcid, .. } if tcid == tool_call_id)
                });
            }
            SessionEvent::SessionCompaction { session_id: ref ev_sid, ref status, ref outcome } => {
                if !is_root(ev_sid) {
                    return;
                }
                if status == "started" && !self.streaming && !self.canceled {
                    if !self.accepted {
                        self.start(session_id);
                    }
                } else if status == "completed" && !self.streaming {
                    if outcome == COMPACTION_OUTCOME_FAILED {
                        self.failed = true;
                    }
                    self.finish(session_id, "normal");
                }
            }
        }
    }

    /// Start marks new foreground work before its first runtime event arrives.
    pub fn start(&mut self, session_id: &str) {
        self.retire_foreground(session_id);
        self.failed = false;
        self.canceled = false;
        self.accepted = true;
        self.streaming = false;
        self.foreground = String::new();
        self.status = Status { state: "working".to_string(), ..Default::default() };
    }

    /// Resolve retires an answered prompt without acknowledging other prompts.
    pub fn resolve(&mut self, event: &SessionEvent) {
        // Remove the first matching event from pending.
        if let Some(idx) = self.pending.iter().position(|p| events_equal(p, event)) {
            self.pending.remove(idx);
        }
    }

    /// Cancel marks an interrupted foreground run idle, not successfully completed.
    pub fn cancel(&mut self, session_id: &str) {
        self.canceled = true;
        self.accepted = false;
        self.status = Status { state: "idle".to_string(), ..Default::default() };
        self.failed = false;
        self.streaming = false;
        self.retire_foreground(session_id);
    }

    /// Acknowledge dismisses a result when the user interacts with its conversation.
    pub fn acknowledge(&mut self) {
        if self.status.state == "done" || self.status.state == "error" {
            self.status = Status { state: "idle".to_string(), ..Default::default() };
        }
    }

    /// Finish marks the outer UI operation complete, including pre-stream failures.
    pub fn finish(&mut self, session_id: &str, reason: &str) {
        self.retire_foreground(session_id);
        self.streaming = false;
        self.accepted = false;
        if self.canceled || reason == "canceled" {
            self.canceled = true;
            self.status = Status { state: "idle".to_string(), ..Default::default() };
        } else if reason.is_empty() || reason == "normal" || reason == "continue" || reason == "steered" {
            self.status = Status { state: "done".to_string(), ..Default::default() };
            if self.failed {
                self.status = Status { state: "error".to_string(), ..Default::default() };
            }
        } else {
            self.status = Status { state: "error".to_string(), ..Default::default() };
        }
    }

    /// FinishSetup handles a fork that stopped before its first stream started.
    pub fn finish_setup(&mut self, session_id: &str, reason: &str) {
        if self.accepted && !self.streaming {
            self.finish(session_id, reason);
        }
    }

    fn retire_foreground(&mut self, session_id: &str) {
        let fg = &self.foreground;
        let children = &self.children;
        // Remove pending events for this session, the foreground, or any children.
        // Keep only events for other sessions (detached background jobs).
        self.pending.retain(|msg| {
            match msg {
                SessionEvent::ElicitationRequest { session_id: ev_sid, .. } => {
                    // Keep only if NOT this session, NOT foreground, NOT a child, and NOT empty
                    !(ev_sid.is_empty() || ev_sid == session_id || ev_sid == fg || children.contains(ev_sid))
                }
                _ => false, // Non-elicitation events are removed during retire
            }
        });
        self.children.clear();
    }
}

fn prompt_status(event: &SessionEvent) -> Status {
    match event {
        SessionEvent::ToolCallConfirmation { .. } => Status {
            state: "blocked".to_string(),
            kind: "permission".to_string(),
            msg: "Approve tool execution".to_string(),
        },
        SessionEvent::MaxIterationsReached => Status {
            state: "blocked".to_string(),
            kind: "question".to_string(),
            msg: "Continue after maximum iterations?".to_string(),
        },
        SessionEvent::ElicitationRequest { meta, .. } => {
            if meta.get("docker-agent/type").and_then(|v| v.as_str()) == Some("oauth_flow") {
                Status {
                    state: "blocked".to_string(),
                    kind: "auth".to_string(),
                    msg: "Authentication required".to_string(),
                }
            } else {
                Status {
                    state: "blocked".to_string(),
                    kind: "question".to_string(),
                    msg: "Answer the pending question".to_string(),
                }
            }
        }
        _ => Status { state: "idle".to_string(), ..Default::default() },
    }
}

fn events_equal(a: &SessionEvent, b: &SessionEvent) -> bool {
    match (a, b) {
        (SessionEvent::StreamStarted { session_id: a }, SessionEvent::StreamStarted { session_id: b }) => a == b,
        (SessionEvent::StreamStopped { session_id: a, reason: ar }, SessionEvent::StreamStopped { session_id: b, reason: br }) => a == b && ar == br,
        (SessionEvent::SessionRecovered { session_id: a }, SessionEvent::SessionRecovered { session_id: b }) => a == b,
        (SessionEvent::Error { session_id: a, error: ae }, SessionEvent::Error { session_id: b, error: be }) => a == b && ae == be,
        (SessionEvent::ElicitationClosed { elicitation_id: a }, SessionEvent::ElicitationClosed { elicitation_id: b }) => a == b,
        (SessionEvent::ToolCallConfirmation { tool_call_id: a }, SessionEvent::ToolCallConfirmation { tool_call_id: b }) => a == b,
        (SessionEvent::MaxIterationsReached, SessionEvent::MaxIterationsReached) => true,
        (SessionEvent::ElicitationRequest { session_id: a, elicitation_id: ae, .. }, SessionEvent::ElicitationRequest { session_id: b, elicitation_id: be, .. }) => a == b && ae == be,
        (SessionEvent::ToolCall { tool_call_id: a }, SessionEvent::ToolCall { tool_call_id: b }) => a == b,
        (SessionEvent::SessionCompaction { session_id: a, status: as_, outcome: ao }, SessionEvent::SessionCompaction { session_id: b, status: bs, outcome: bo }) => a == b && as_ == bs && ao == bo,
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    fn stream_started(sid: &str) -> SessionEvent {
        SessionEvent::StreamStarted { session_id: sid.to_string() }
    }
    fn stream_stopped(sid: &str, reason: &str) -> SessionEvent {
        SessionEvent::StreamStopped { session_id: sid.to_string(), reason: reason.to_string() }
    }
    fn elicitation(sid: &str, eid: &str) -> SessionEvent {
        SessionEvent::ElicitationRequest {
            session_id: sid.to_string(),
            elicitation_id: eid.to_string(),
            meta: HashMap::new(),
        }
    }
    fn compaction(sid: &str, status: &str, outcome: &str) -> SessionEvent {
        SessionEvent::SessionCompaction {
            session_id: sid.to_string(),
            status: status.to_string(),
            outcome: outcome.to_string(),
        }
    }

    #[test]
    fn test_session_lifecycle() {
        for reason in &["", "normal", "continue", "steered", "canceled", "error", "budget_exceeded", "hook_blocked"] {
            let mut s = Session::new();
            assert_eq!(s.status().state, "idle");
            s.apply("root", stream_started("root"));
            s.apply("root", stream_started("child"));
            s.apply("root", stream_stopped("child", "error"));
            assert_eq!(s.status().state, "working");
            s.apply("root", stream_stopped("root", reason));
            let want = match *reason {
                "canceled" => "idle",
                "error" | "budget_exceeded" | "hook_blocked" => "error",
                _ => "done",
            };
            assert_eq!(s.status().state, want, "reason={}", reason);
            s.acknowledge();
            assert_eq!(s.status().state, "idle");
        }
    }

    #[test]
    fn test_session_prompts() {
        struct TestCase {
            event: SessionEvent,
            kind: &'static str,
        }
        let cases = vec![
            TestCase {
                event: SessionEvent::ToolCallConfirmation { tool_call_id: "tool".to_string() },
                kind: "permission",
            },
            TestCase {
                event: SessionEvent::MaxIterationsReached,
                kind: "question",
            },
            TestCase {
                event: elicitation("", ""),
                kind: "question",
            },
            TestCase {
                event: SessionEvent::ElicitationRequest {
                    session_id: String::new(),
                    elicitation_id: String::new(),
                    meta: {
                        let mut m = HashMap::new();
                        m.insert("docker-agent/type".to_string(), serde_json::Value::String("oauth_flow".to_string()));
                        m
                    },
                },
                kind: "auth",
            },
        ];
        for tc in cases {
            let mut s = Session::new();
            s.start("root");
            s.apply("root", tc.event.clone());
            s.apply("root", stream_stopped("child", "normal"));
            s.acknowledge();
            assert_eq!(s.status().state, "blocked");
            assert_eq!(s.status().kind, tc.kind);
            assert!(!s.status().msg.is_empty());
            s.resolve(&tc.event);
            assert_eq!(s.status().state, "working");
        }
    }

    #[test]
    fn test_session_detached_prompts() {
        let mut s = Session::new();
        s.start("root");
        let foreground = elicitation("root", "");
        let detached = elicitation("job", "");
        s.apply("root", foreground.clone());
        s.apply("root", detached.clone());
        s.apply("root", stream_stopped("root", "normal"));
        assert_eq!(s.status().state, "blocked");
        s.resolve(&foreground);
        assert_eq!(s.status().state, "blocked");
        s.resolve(&detached);
        assert_eq!(s.status().state, "done");
    }

    #[test]
    fn test_session_error_and_recovery() {
        let mut s = Session::new();
        s.start("root");
        s.apply("root", SessionEvent::Error { session_id: "root".to_string(), error: String::new() });
        assert_eq!(s.status().state, "working", "don't mark an active run finished");
        s.apply("root", stream_stopped("root", "normal"));
        assert_eq!(s.status().state, "error");
        s.apply("root", SessionEvent::SessionRecovered { session_id: "root".to_string() });
        assert_eq!(s.status().state, "idle");
        s.apply("root", stream_started("root"));
        s.apply("root", SessionEvent::Error { session_id: "child".to_string(), error: String::new() });
        s.apply("root", stream_stopped("root", "normal"));
        assert_eq!(s.status().state, "done");
    }

    #[test]
    fn test_session_compaction() {
        for nested in [false, true] {
            let mut s = Session::new();
            s.start("root");
            if nested {
                s.apply("root", stream_started("root"));
            }
            s.apply("root", compaction("root", "started", ""));
            assert_eq!(s.status().state, "working");
            s.apply("root", compaction("root", "completed", ""));
            let want = if nested { "working" } else { "done" };
            assert_eq!(s.status().state, want);
        }
    }

    #[test]
    fn test_session_standalone_fork() {
        for reason in &["normal", "error", "canceled"] {
            let mut s = Session::new();
            s.apply("root", stream_started("fork"));
            assert_eq!(s.status().state, "working");
            s.apply("root", stream_started("nested"));
            s.apply("root", stream_stopped("nested", "normal"));
            assert_eq!(s.status().state, "working");
            s.apply("root", stream_stopped("fork", reason));
            let want = match *reason {
                "error" => "error",
                "canceled" => "idle",
                _ => "done",
            };
            assert_eq!(s.status().state, want);
        }
    }

    #[test]
    fn test_session_compaction_without_start() {
        let mut s = Session::new();
        s.start("root");
        s.apply("root", compaction("root", "completed", COMPACTION_OUTCOME_SKIPPED));
        assert_eq!(s.status().state, "done");
    }

    #[test]
    fn test_session_cancels_fork_prompts() {
        for direct in [false, true] {
            let mut s = Session::new();
            s.apply("root", stream_started("fork"));
            s.apply("root", elicitation("fork", ""));
            assert_eq!(s.status().state, "blocked");
            if direct {
                s.cancel("root");
            } else {
                s.apply("root", stream_stopped("fork", "canceled"));
            }
            assert_eq!(s.status().state, "idle");
        }
    }

    #[test]
    fn test_session_cancellation_retires_nested_prompts() {
        let mut s = Session::new();
        s.apply("root", stream_started("root"));
        s.apply("root", stream_started("child"));
        s.apply("root", elicitation("child", ""));
        s.apply("root", stream_stopped("child", "canceled"));
        s.apply("root", stream_stopped("root", "canceled"));
        assert_eq!(s.status().state, "idle");
    }

    #[test]
    fn test_session_canceled_late_completion() {
        for compact in [false, true] {
            let mut s = Session::new();
            s.start("root");
            s.cancel("root");
            if compact {
                s.apply("root", SessionEvent::SessionCompaction {
                    session_id: "root".to_string(),
                    status: "completed".to_string(),
                    outcome: COMPACTION_OUTCOME_APPLIED.to_string(),
                });
            } else {
                s.apply("root", stream_stopped("root", "normal"));
            }
            assert_eq!(s.status().state, "idle");
            s.start("root");
            s.apply("root", stream_stopped("root", "normal"));
            assert_eq!(s.status().state, "done");
        }
    }

    #[test]
    fn test_session_early_child_prompt_and_failure() {
        let mut s = Session::new();
        s.start("root");
        s.apply("root", elicitation("child", "oauth"));
        s.apply("root", stream_stopped("child", "canceled"));
        assert_eq!(s.status().state, "working");
        s.apply("root", stream_stopped("root", "canceled"));
        assert_eq!(s.status().state, "idle");

        s.start("root");
        s.apply("root", SessionEvent::Error { session_id: "fork".to_string(), error: "tool startup failed".to_string() });
        s.finish("root", "");
        assert_eq!(s.status().state, "error");
    }

    #[test]
    fn test_session_closed_detached_prompt() {
        let mut s = Session::new();
        let first = SessionEvent::ElicitationRequest {
            session_id: "job".to_string(),
            elicitation_id: "first".to_string(),
            meta: HashMap::new(),
        };
        let second = SessionEvent::ElicitationRequest {
            session_id: "job".to_string(),
            elicitation_id: "second".to_string(),
            meta: HashMap::new(),
        };
        s.apply("root", first.clone());
        s.apply("root", second.clone());
        s.apply("root", SessionEvent::ElicitationClosed { elicitation_id: "first".to_string() });
        assert_eq!(s.status().state, "blocked");
        s.apply("root", SessionEvent::ElicitationClosed { elicitation_id: "second".to_string() });
        assert_eq!(s.status().state, "idle");
    }
}