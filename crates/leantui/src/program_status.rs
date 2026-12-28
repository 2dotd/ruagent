//! Port of `docker-agent/pkg/leantui/program_status.go`.

use std::io::Write;

use ruagent_support::programstatus::{Reporter, Session};

use crate::leantui::Model;

impl Model {
    pub(crate) fn publish_program_status(&mut self) {
        publish_program_status(
            self.program_status_reporter.as_mut(),
            self.program_status_writer
                .as_deref_mut()
                .map(|w| w as &mut dyn Write),
            self.program_status_probe,
            self.program_status_unsupported,
            &self.ev.status_session,
        );
    }
}

/// Publishes the current program status via OSC 7501 when supported (`publishProgramStatus`).
///
/// Takes the output writer directly until `ui::terminal::Terminal` exposes a
/// public writer accessor.
pub fn publish_program_status(
    reporter: Option<&mut Reporter>,
    writer: Option<&mut dyn Write>,
    probe: bool,
    unsupported: bool,
    session: &Session,
) {
    let (Some(reporter), Some(writer)) = (reporter, writer) else {
        return;
    };
    if probe || unsupported {
        return;
    }
    reporter.set(session.status());
    let encoded = reporter.encode();
    if !encoded.is_empty() {
        let _ = writer.write_all(encoded.as_bytes());
        let _ = writer.flush();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    use ruagent_core::context::Context;
    use ruagent_core::tools::{Tool, ToolCall};
    use ruagent_runtime::runtime::event::{AgentContext, Event};
    use ruagent_runtime::runtime::resume::ResumeRequest;
    use tokio::sync::mpsc;
    use tokio_util::sync::CancellationToken;

    use crate::events::{LeanEvent, LeanEventInner};
    use crate::leantui::{read_keys, Model};
    use crate::ui::keys::KeyType;

    fn agent_ctx(name: &str) -> AgentContext {
        AgentContext {
            agent_name: name.into(),
            timestamp: Default::default(),
        }
    }

    fn status_model() -> Model {
        let mut m = Model::bare(24);
        m.ev.root_session_id = "root".to_string();
        m.ev.program_status = true;
        m.program_status_reporter = Some(Reporter::new());
        m
    }

    fn rt_ev(ev: Event) -> LeanEvent {
        LeanEvent {
            generation: 0,
            inner: LeanEventInner::Runtime(Box::new(ev)),
            valid: None,
        }
    }

    #[test]
    fn publish_program_status_skips_when_probing_or_unsupported() {
        let mut reporter = Reporter::new();
        let mut session = Session::new();
        session.start("root");

        let mut buf = Vec::new();
        publish_program_status(Some(&mut reporter), Some(&mut buf), true, false, &session);
        assert!(buf.is_empty());

        publish_program_status(Some(&mut reporter), Some(&mut buf), false, true, &session);
        assert!(buf.is_empty());

        publish_program_status(Some(&mut reporter), Some(&mut buf), false, false, &session);
        assert!(!buf.is_empty());
    }

    // TestProgramStatusTurn
    #[test]
    fn program_status_turn() {
        let ctx = Context::background();
        let mut m = status_model();
        m.handle_event(
            &ctx,
            rt_ev(Event::StreamStarted {
                session_id: "root".into(),
                ctx: agent_ctx("root"),
            }),
        );
        assert_eq!(m.ev.status_session.status().state, "working");

        m.handle_event(
            &ctx,
            rt_ev(Event::StreamStarted {
                session_id: "child".into(),
                ctx: agent_ctx("child"),
            }),
        );
        m.handle_event(
            &ctx,
            rt_ev(Event::StreamStopped {
                session_id: "child".into(),
                reason: "normal".into(),
                ctx: agent_ctx("child"),
                stream_id: String::new(),
                finish_reason: None,
            }),
        );
        assert_eq!(m.ev.status_session.status().state, "working");

        m.handle_event(
            &ctx,
            rt_ev(Event::ToolCallConfirmation {
                tool_call: ToolCall::default(),
                tool_definition: Tool::default(),
                ctx: agent_ctx("root"),
                metadata: Default::default(),
            }),
        );
        assert_eq!(m.ev.status_session.status().kind, "permission");

        m.resolve_confirm(ResumeRequest::approve());
        assert_eq!(m.ev.status_session.status().state, "working");

        m.handle_event(
            &ctx,
            rt_ev(Event::StreamStopped {
                session_id: "root".into(),
                reason: "normal".into(),
                ctx: agent_ctx("root"),
                stream_id: String::new(),
                finish_reason: None,
            }),
        );
        assert_eq!(m.ev.status_session.status().state, "done");

        m.reset_conversation();
        assert_eq!(m.ev.status_session.status().state, "idle");
    }

    // TestProgramStatusFork
    #[test]
    fn program_status_fork() {
        let ctx = Context::background();
        for reason in ["normal", "error", "canceled"] {
            let mut m = status_model();
            m.ev.status_session.start("root");
            m.handle_event(
                &ctx,
                rt_ev(Event::StreamStarted {
                    session_id: "fork".into(),
                    ctx: agent_ctx("worker"),
                }),
            );
            assert_eq!(m.ev.status_session.status().state, "working");

            m.handle_event(
                &ctx,
                rt_ev(Event::StreamStopped {
                    session_id: "fork".into(),
                    reason: reason.into(),
                    ctx: agent_ctx("worker"),
                    stream_id: String::new(),
                    finish_reason: None,
                }),
            );
            let want = match reason {
                "error" => "error",
                "canceled" => "idle",
                _ => "done",
            };
            assert_eq!(m.ev.status_session.status().state, want);
        }
    }

    // TestProgramStatusSkippedCompaction
    #[test]
    fn program_status_skipped_compaction() {
        let ctx = Context::background();
        let mut m = status_model();
        m.ev.status_session.start("root");
        m.ev.busy = true;
        m.handle_event(
            &ctx,
            rt_ev(Event::SessionCompaction {
                session_id: "root".into(),
                status: "completed".into(),
                outcome: "skipped".into(),
                ctx: agent_ctx("root"),
            }),
        );
        assert!(!m.ev.busy);
        assert_eq!(m.ev.status_session.status().state, "done");
    }

    // TestProgramStatusStaleEvent
    #[test]
    fn program_status_stale_event() {
        let ctx = Context::background();
        let mut m = status_model();
        m.handle_event(
            &ctx,
            LeanEvent {
                generation: 1,
                inner: LeanEventInner::Runtime(Box::new(Event::StreamStarted {
                    session_id: "root".into(),
                    ctx: agent_ctx("root"),
                })),
                valid: None,
            },
        );
        assert_eq!(m.ev.status_session.status().state, "idle");
    }

    // TestProgramStatusProbeEscapeHandoff
    #[test]
    fn program_status_probe_escape_handoff() {
        let (reader, mut writer) = std::io::pipe().unwrap();
        writer.write_all(b"\x1b[A").unwrap();
        drop(writer);

        let (keys_tx, mut keys_rx) = mpsc::channel(4);
        let done = CancellationToken::new();
        read_keys(Box::new(reader), None, keys_tx, done);
        let k = keys_rx.try_recv().unwrap();
        assert_eq!(k.typ, KeyType::Up);
        assert!(keys_rx.try_recv().is_err());
    }

    // TestProgramStatusEarlyForkFailure
    #[test]
    fn program_status_early_fork_failure() {
        let ctx = Context::background();
        let mut m = status_model();
        m.ev.busy = true;
        m.ev.status_session.start("root");
        m.handle_event(
            &ctx,
            rt_ev(Event::Error {
                session_id: "fork".into(),
                error: "failed to get tools".into(),
                code: String::new(),
            }),
        );
        m.handle_event(
            &ctx,
            rt_ev(Event::StreamStopped {
                session_id: "fork".into(),
                reason: String::new(),
                ctx: agent_ctx("worker"),
                stream_id: String::new(),
                finish_reason: None,
            }),
        );
        m.handle_event(
            &ctx,
            rt_ev(Event::Error {
                session_id: String::new(),
                error: "Skill failed".into(),
                code: String::new(),
            }),
        );
        assert!(!m.ev.busy);
        assert_eq!(m.ev.status_session.status().state, "error");
    }

    // TestProgramStatusInterruptLateNormalStop
    #[test]
    fn program_status_interrupt_late_normal_stop() {
        let ctx = Context::background();
        let mut m = status_model();
        m.handle_event(
            &ctx,
            rt_ev(Event::StreamStarted {
                session_id: "root".into(),
                ctx: agent_ctx("root"),
            }),
        );
        m.handle_interrupt();
        m.handle_event(
            &ctx,
            rt_ev(Event::StreamStopped {
                session_id: "root".into(),
                reason: "normal".into(),
                ctx: agent_ctx("root"),
                stream_id: String::new(),
                finish_reason: None,
            }),
        );
        assert_eq!(m.ev.status_session.status().state, "idle");
    }
}
