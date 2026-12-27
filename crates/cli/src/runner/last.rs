//! Port of `pkg/cli/last.go`: tracks the final assistant answer of a
//! `--last` run across the event stream.
//!
//! Deviations: Go's `chat.VisibleAssistantContent` cut is inlined (the
//! shared helper lives in `ruagent_runtime::sessiontitle`, which is title
//! machinery, not chat text). Write errors surface as strings rather than
//! the typed `io.ErrClosedPipe` Go returns.

use std::io::Write;

use ruagent_core::chat::{FinishReason, MessageRole};
use ruagent_runtime::runtime::{loop_steps::TURN_END_REASON_NORMAL, Event};

/// Go `lastResponse`.
#[derive(Debug, Default)]
pub struct LastResponse {
    session_id: String,
    message_id: String,
    agent_name: String,
    content: String,
    stop_reason: String,
    finish_reason: Option<FinishReason>,
}

impl LastResponse {
    /// Go `lastResponse{sessionID: sess.ID}` — resets the tracker at the
    /// start of each turn so only the final turn's answer prints.
    pub fn new(session_id: impl Into<String>) -> Self {
        Self {
            session_id: session_id.into(),
            ..Default::default()
        }
    }

    /// Go `(*lastResponse).observe`.
    pub fn observe(&mut self, event: &Event) {
        // Go: the SessionScoped filter — events belonging to another
        // session are ignored. Events without a session id (e.g.
        // MaxIterationsReached, which is not SessionScoped) pass through.
        let sid = event_session_id(event);
        if !sid.is_empty() && sid != self.session_id {
            return;
        }

        let agent_name = event.agent_name().to_string();
        match event {
            Event::AgentChoice { content, message_id, .. } => {
                if message_id != &self.message_id || agent_name != self.agent_name {
                    self.content.clear();
                }
                self.message_id = message_id.clone();
                self.agent_name = agent_name;
                self.content.push_str(content);
            }
            Event::AgentChoiceReasoning { message_id, .. }
                if message_id != &self.message_id || agent_name != self.agent_name =>
            {
                self.content.clear();
                self.message_id = message_id.clone();
                self.agent_name = agent_name;
            }
            Event::MessageAdded { message, assistant_message_empty, has_tool_calls, .. } => {
                if *assistant_message_empty || *has_tool_calls {
                    self.content.clear();
                }
                let Some(msg) = message.as_ref() else {
                    return;
                };
                if msg.implicit || msg.message.role != MessageRole::Assistant {
                    return;
                }
                self.content.clear();
                self.message_id = msg.message.message_id.clone();
                self.agent_name = agent_name;
                if msg.message.tool_calls.is_empty() && msg.message.function_call.is_none() {
                    // Go chat.VisibleAssistantContent: cut at the first
                    // tool-call marker so hidden payloads never print.
                    if let Some((visible, _)) = msg.message.content.split_once("<tool_call>") {
                        self.content.push_str(visible);
                    } else {
                        self.content.push_str(&msg.message.content);
                    }
                }
            }
            Event::StreamStopped { reason, finish_reason, .. } => {
                self.stop_reason = reason.clone();
                self.finish_reason = finish_reason.clone();
                if !agent_name.is_empty() && agent_name != self.agent_name {
                    self.content.clear();
                }
            }
            Event::MaxIterationsReached { .. } => {
                self.content.clear();
            }
            Event::TokenUsage { usage, assistant_message_empty, .. } => {
                if *assistant_message_empty {
                    self.content.clear();
                }
                let tool_calls = usage
                    .last_message
                    .as_ref()
                    .and_then(|m| m.finish_reason.clone())
                    .is_some_and(|r| r == FinishReason::ToolCalls);
                if tool_calls {
                    self.content.clear();
                }
            }
            _ => {}
        }
    }

    /// Go `(*lastResponse).validate`.
    pub fn validate(&self) -> Result<(), String> {
        if !self.stop_reason.is_empty() && self.stop_reason != TURN_END_REASON_NORMAL {
            return Err(format!("agent stopped without a final answer: {}", self.stop_reason));
        }
        if self.finish_reason == Some(FinishReason::Length) {
            return Err("agent answer was truncated by the token limit".into());
        }
        if self.content.trim().is_empty() {
            return Err("agent produced no final answer".into());
        }
        Ok(())
    }

    /// Go `(*lastResponse).print`.
    pub fn print(&self, out: &mut dyn Write, output_json: bool) -> Result<(), String> {
        self.validate()?;
        let content = &self.content;
        let encoded = if output_json {
            // Keep structured answers as JSON values, not quoted JSON
            // strings (Go json.RawMessage: verbatim bytes when valid).
            if serde_json::from_str::<serde_json::Value>(content).is_ok() {
                content.clone()
            } else {
                serde_json::to_string(content)
                    .map_err(|e| format!("encoding answer: {e}"))?
            }
        } else {
            content.clone()
        };
        writeln!(out, "{encoded}").map_err(|e| e.to_string())
    }
}

/// Go `runtime.SessionScoped.GetSessionID` for the events `observe`
/// consumes; `""` means the event is not session-scoped.
fn event_session_id(event: &Event) -> &str {
    match event {
        Event::AgentChoice { session_id, .. }
        | Event::AgentChoiceReasoning { session_id, .. }
        | Event::MessageAdded { session_id, .. }
        | Event::StreamStopped { session_id, .. }
        | Event::TokenUsage { session_id, .. } => session_id,
        _ => "",
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ruagent_core::chat::Message as ChatMessage;
    use ruagent_runtime::runtime::event::{AgentContext, MessageUsage, Usage};
    use ruagent_runtime::session::Message;

    /// Go `lastResponse{sessionID: "sess"}`.
    fn tracker() -> LastResponse {
        LastResponse::new("sess")
    }

    /// Observes every event and returns the printed output (Go
    /// `TestRunLast` drives this through `Run` + a mock runtime; the
    /// observe/validate/print logic is exercised directly here).
    fn run_events(events: &[Event], json: bool) -> Result<String, String> {
        let mut r = tracker();
        for e in events {
            r.observe(e);
        }
        let mut out: Vec<u8> = Vec::new();
        r.print(&mut out, json)?;
        Ok(String::from_utf8(out).unwrap())
    }

    /// Go `TestRunLast` table rows.
    #[test]
    fn last_response_table() {
        // "streamed final message"
        assert_eq!(
            run_events(
                &[
                    Event::agent_choice_reasoning("root", "sess", "thinking", "first"),
                    Event::agent_choice("root", "sess", "intermediate", "first"),
                    Event::agent_choice("root", "sess", "final ", "final"),
                    Event::agent_choice("root", "sess", "answer", "final"),
                    Event::warning("cache miss", "root"),
                ],
                false
            )
            .unwrap(),
            "final answer\n"
        );

        // "agent handoff and sub-session filtering"
        assert_eq!(
            run_events(
                &[
                    Event::agent_choice("root", "sess", "draft", "first"),
                    Event::agent_choice("reviewer", "sess", "reviewed", "final"),
                    Event::agent_choice("child", "child-session", "child answer", "child"),
                    Event::stream_stopped("child-session", "child", "error", None),
                    Event::stream_stopped("sess", "reviewer", TURN_END_REASON_NORMAL, None),
                ],
                false
            )
            .unwrap(),
            "reviewed\n"
        );

        // "legacy events without message IDs"
        assert_eq!(
            run_events(
                &[
                    Event::agent_choice("root", "sess", "draft", ""),
                    Event::agent_choice("reviewer", "sess", "reviewed ", ""),
                    Event::agent_choice("reviewer", "sess", "answer", ""),
                ],
                false
            )
            .unwrap(),
            "reviewed answer\n"
        );

        // "JSON text is encoded as a string"
        assert_eq!(
            run_events(
                &[Event::agent_choice("root", "sess", "final\n\"answer\"", "final")],
                true
            )
            .unwrap(),
            "\"final\\n\\\"answer\\\"\"\n"
        );

        // "structured JSON is not double encoded"
        assert_eq!(
            run_events(
                &[Event::agent_choice(
                    "root",
                    "sess",
                    "{\n  \"answer\": 9007199254740993\n}",
                    "final"
                )],
                true
            )
            .unwrap(),
            "{\n  \"answer\": 9007199254740993\n}\n"
        );

        // "structured output in text mode stays unchanged"
        assert_eq!(
            run_events(
                &[Event::agent_choice("root", "sess", "{\n  \"answer\": 4\n}", "final")],
                false
            )
            .unwrap(),
            "{\n  \"answer\": 4\n}\n"
        );
    }

    /// A MessageAdded carrying a final assistant answer replaces the
    /// streamed preamble (Go observe's MessageAdded branch).
    #[test]
    fn message_added_final_answer_wins() {
        let msg = Message::agent(
            "root",
            ChatMessage { message_id: "m1".into(), role: MessageRole::Assistant, content: "4".into(), ..Default::default() },
        );
        assert_eq!(
            run_events(
                &[
                    Event::agent_choice("root", "sess", "calling tool", "id"),
                    Event::message_added("sess", &msg, "root"),
                ],
                false
            )
            .unwrap(),
            "4\n"
        );
    }

    /// Go `TestRunLastDoesNotPrintUnfinishedAnswers` table rows, reduced
    /// to the observe/validate logic (the Run-level rows are covered by
    /// `runner::tests`).
    #[test]
    fn unfinished_answer_rows() {
        // "empty"
        assert_eq!(run_events(&[], false).unwrap_err(), "agent produced no final answer");
        // "reasoning only"
        assert_eq!(
            run_events(&[Event::agent_choice_reasoning("root", "sess", "thinking", "id")], false)
                .unwrap_err(),
            "agent produced no final answer"
        );
        // "canceled"
        assert_eq!(
            run_events(
                &[
                    Event::agent_choice("root", "sess", "partial", "id"),
                    Event::stream_stopped("sess", "root", "canceled", None),
                ],
                false
            )
            .unwrap_err(),
            "agent stopped without a final answer: canceled"
        );
        // "empty final response"
        assert_eq!(
            run_events(
                &[
                    Event::agent_choice("root", "sess", "draft", "draft"),
                    Event::agent_choice("root", "sess", "", "final"),
                ],
                false
            )
            .unwrap_err(),
            "agent produced no final answer"
        );
        // "reasoning only final response"
        assert_eq!(
            run_events(
                &[
                    Event::agent_choice("root", "sess", "draft", "draft"),
                    Event::agent_choice_reasoning("reviewer", "sess", "thinking", "final"),
                ],
                false
            )
            .unwrap_err(),
            "agent produced no final answer"
        );
        // "remote tool preamble without usage" (Go: MessageAdded with
        // HasToolCalls and a nil message; Rust constructs the same shape).
        assert_eq!(
            run_events(
                &[
                    Event::agent_choice("root", "sess", "calling tool", "id"),
                    Event::MessageAdded {
                        ctx: AgentContext::new("root"),
                        session_id: "sess".into(),
                        message: Box::new(None),
                        assistant_message_empty: false,
                        has_tool_calls: true,
                    },
                ],
                false
            )
            .unwrap_err(),
            "agent produced no final answer"
        );
        // "empty completion without usage"
        assert_eq!(
            run_events(
                &[
                    Event::agent_choice("root", "sess", "draft", "id"),
                    Event::TokenUsage {
                        ctx: AgentContext::new("root"),
                        session_id: "sess".into(),
                        usage: Usage::default(),
                        assistant_message_empty: true,
                    },
                ],
                false
            )
            .unwrap_err(),
            "agent produced no final answer"
        );
        // "remote empty completion" (Go: MessageAdded with
        // AssistantMessageEmpty and a nil message).
        assert_eq!(
            run_events(
                &[
                    Event::agent_choice("root", "sess", "draft", "id"),
                    Event::MessageAdded {
                        ctx: AgentContext::new("root"),
                        session_id: "sess".into(),
                        message: Box::new(None),
                        assistant_message_empty: true,
                        has_tool_calls: false,
                    },
                ],
                false
            )
            .unwrap_err(),
            "agent produced no final answer"
        );
        // "truncated"
        assert_eq!(
            run_events(
                &[
                    Event::agent_choice("root", "sess", "partial", "id"),
                    Event::stream_stopped(
                        "sess",
                        "root",
                        TURN_END_REASON_NORMAL,
                        Some(FinishReason::Length)
                    ),
                ],
                false
            )
            .unwrap_err(),
            "agent answer was truncated by the token limit"
        );
        // "tool preamble"
        let usage = Usage {
            last_message: Some(MessageUsage {
                finish_reason: Some(FinishReason::ToolCalls),
                ..Default::default()
            }),
            ..Default::default()
        };
        assert_eq!(
            run_events(
                &[
                    Event::agent_choice("root", "sess", "calling tool", "id"),
                    Event::token_usage("sess", "root", usage),
                ],
                false
            )
            .unwrap_err(),
            "agent produced no final answer"
        );
    }

    /// Go `TestLastResponseWriteFailure` (deviation: the typed
    /// `io.ErrClosedPipe` surfaces as its message).
    #[test]
    fn write_failure() {
        struct FailingWriter;
        impl Write for FailingWriter {
            fn write(&mut self, _: &[u8]) -> std::io::Result<usize> {
                Err(std::io::Error::from(std::io::ErrorKind::BrokenPipe))
            }
            fn flush(&mut self) -> std::io::Result<()> {
                Ok(())
            }
        }
        for json in [false, true] {
            let mut r = LastResponse::default();
            r.content.push_str("answer");
            let err = r.print(&mut FailingWriter, json).unwrap_err();
            assert!(err.contains("broken pipe"), "{err}");
        }
    }

    /// The tool-call marker cut (Go `chat.VisibleAssistantContent` via the
    /// MessageAdded branch).
    #[test]
    fn tool_call_marker_is_cut() {
        let msg = Message::agent(
            "root",
            ChatMessage {
                message_id: "m1".into(),
                role: MessageRole::Assistant,
                content: "visible<tool_call>{\"hidden\":true}".into(),
                tool_calls: vec![],
                ..Default::default()
            },
        );
        // has_tool_calls is false for an empty tool_calls vec, so the
        // content is written — but cut at the marker.
        assert_eq!(
            run_events(&[Event::message_added("sess", &msg, "root")], false).unwrap(),
            "visible\n"
        );
    }

    /// `observe` ignores events scoped to other sessions but keeps
    /// unscoped ones (Go SessionScoped filter).
    #[test]
    fn session_filter() {
        let mut r = tracker();
        r.observe(&Event::agent_choice("root", "other", "noise", "id"));
        r.observe(&Event::agent_choice("root", "", "kept", "id"));
        let mut out: Vec<u8> = Vec::new();
        r.print(&mut out, false).unwrap();
        assert_eq!(String::from_utf8(out).unwrap(), "kept\n");

        // MaxIterationsReached carries no session id: it passes the
        // filter and clears the tracked answer (Go observe).
        r.observe(&Event::max_iterations_reached(3));
        assert_eq!(r.validate().unwrap_err(), "agent produced no final answer");
    }

    /// `LastResponse::new` seeds only the session id (Go
    /// `lastResponse{sessionID: sess.ID}`).
    #[test]
    fn new_seeds_session_id() {
        let r = LastResponse::new("sess");
        assert_eq!(r.session_id, "sess");
        assert!(r.message_id.is_empty());
        assert!(r.agent_name.is_empty());
        assert!(r.content.is_empty());
        assert!(r.stop_reason.is_empty());
        assert_eq!(r.finish_reason, None);
    }
}