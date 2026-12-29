//! Server-coupled half of Go `pkg/agui/elicitation.go`: runtime sinks,
//! decline/answer delivery, and parked-run answer ordering.

use std::sync::Arc;

use anyhow::Result;
use ruagent_runtime::runtime::event::Event as RuntimeEvent;
use ruagent_runtime::runtime::ElicitationAction;
use serde_json::{Map, Value};

use crate::agui::elicitation::{new_pending_elicitation, ElicitationRequest, Elicitations};
use crate::agui::input::ResumeEntry;

use super::approval::ParkedRun;

/// The live-run operations used by the elicitation sinks and resume path.
/// The concrete AG-UI run forwards this to its runtime with a context detached
/// from the HTTP request's cancellation, as Go's `context.WithoutCancel` does.
pub trait ElicitationRun: Send + Sync {
    fn session_id(&self) -> &str;

    /// Go `answerElicitation`. Implementations must not log `content`, which
    /// is user data.
    fn resume_elicitation(
        &self,
        action: ElicitationAction,
        content: Map<String, Value>,
        elicitation_id: &str,
    ) -> Result<()>;
}

/// Converts the Rust runtime event to the server's request shape.
///
/// The Rust event currently has no session ID or metadata. The reliable sink
/// is installed on this run, so its session is used here; foreground-only
/// runtime policy rejects background-agent elicitations before this point.
fn request_from_event(run_session_id: &str, event: &RuntimeEvent) -> Option<ElicitationRequest> {
    let RuntimeEvent::ElicitationRequest {
        message,
        mode,
        schema,
        url,
        elicitation_id,
        server_elicitation_id,
        ..
    } = event
    else {
        return None;
    };
    Some(ElicitationRequest {
        session_id: run_session_id.to_string(),
        message: message.clone(),
        mode: mode.clone(),
        schema: schema.clone(),
        url: url.clone(),
        elicitation_id: elicitation_id.clone(),
        server_elicitation_id: server_elicitation_id.clone(),
        meta: None,
    })
}

/// Runtime-event entry point for Go `server.onElicitation`.
pub fn on_elicitation<R: ElicitationRun>(
    run: &R,
    queue: &Elicitations,
    enabled: bool,
    event: &RuntimeEvent,
) {
    let Some(request) = request_from_event(run.session_id(), event) else {
        return;
    };
    on_elicitation_request(run, queue, enabled, request);
}

/// Go `server.onElicitation`, split at the decoded request for tests and for
/// remote runtimes that can preserve the request's session ID.
pub fn on_elicitation_request<R: ElicitationRun>(
    run: &R,
    queue: &Elicitations,
    enabled: bool,
    request: ElicitationRequest,
) {
    if enabled && request.session_id == run.session_id() {
        if let Some(pending) = new_pending_elicitation(&request).map(Arc::new) {
            if queue.add(pending) {
                return;
            }
        }
    }
    decline_elicitation(run, &request);
}

/// Go `onClosed`: retire a request whose tool stopped waiting.
pub fn on_closed(queue: &Elicitations, event: &RuntimeEvent) {
    if let RuntimeEvent::ElicitationClosed { elicitation_id, .. } = event {
        queue.retire(elicitation_id);
    }
}

/// Go `endElicitations`: decline requests the run will never raise.
pub fn end_elicitations<R: ElicitationRun>(run: &R, queue: &Elicitations) {
    for pending in queue.close() {
        decline_elicitation(run, &pending.request);
    }
}

/// Go `declineElicitation`. Failure means the tool already stopped waiting;
/// it is intentionally ignored and no request content is logged.
pub fn decline_elicitation<R: ElicitationRun>(run: &R, request: &ElicitationRequest) {
    let _ = run.resume_elicitation(
        ElicitationAction::Decline,
        Map::new(),
        &request.elicitation_id,
    );
}

/// Result of Go `parkedRun.answerElicitations`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AnsweredElicitations {
    /// Interrupts answered after their tool stopped waiting.
    pub lost: Vec<String>,
    /// Whether this attempt delivered any answer.
    pub delivered: bool,
}

/// Go `parkedRun.answerElicitations`: deliver answers that would be lost
/// before cancellations, stop at the first refused answer while nothing has
/// been delivered, and never deliver an answer twice.
pub fn answer_elicitations<R: ElicitationRun>(
    run: &ParkedRun<R>,
    entries: &[ResumeEntry],
) -> AnsweredElicitations {
    let mut ordered = entries.to_vec();
    // Stable sort keeps wire order inside each class. Non-cancellations go
    // first, matching Go's comparator: their failure can still reject the
    // resume as a whole, while a cancellation loses no user answer.
    ordered.sort_by_key(|entry| entry.cancelled);

    let mut result = AnsweredElicitations {
        lost: Vec::new(),
        delivered: false,
    };
    for entry in &ordered {
        let Some(elicitation) = run.elicitation(&entry.interrupt_id) else {
            continue;
        };
        if run.elicitation_queue.is_answered(elicitation) {
            continue;
        }
        let (action, content) = elicitation.result(entry);
        let content = content.unwrap_or_default();
        if run
            .live_run
            .resume_elicitation(action, content, &elicitation.request.elicitation_id)
            .is_err()
        {
            // The runtime closes refused requests. Reflect the closure now so
            // a retry cannot mistake the request for live.
            run.elicitation_queue
                .retire(&elicitation.request.elicitation_id);
            if !entry.cancelled {
                result.lost.push(entry.interrupt_id.clone());
                if !result.delivered {
                    return result;
                }
            }
            continue;
        }
        run.elicitation_queue.answer(elicitation);
        result.delivered = true;
    }
    result
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Mutex;

    use chrono::Utc;
    use serde_json::json;

    use super::*;
    use crate::agui::elicitation::{
        new_pending_elicitation, ElicitationAnswer, PendingElicitation,
    };
    use crate::agui::translator::PausedCalls;

    #[derive(Default)]
    struct TestRun {
        session_id: String,
        answers: Mutex<Vec<(ElicitationAction, String)>>,
        calls: AtomicUsize,
        fail_on_call: AtomicUsize,
    }

    impl ElicitationRun for TestRun {
        fn session_id(&self) -> &str {
            &self.session_id
        }

        fn resume_elicitation(
            &self,
            action: ElicitationAction,
            _content: Map<String, Value>,
            elicitation_id: &str,
        ) -> Result<()> {
            let call = self.calls.fetch_add(1, Ordering::SeqCst) + 1;
            if self.fail_on_call.load(Ordering::SeqCst) == call {
                anyhow::bail!("request closed");
            }
            self.answers
                .lock()
                .unwrap()
                .push((action, elicitation_id.to_string()));
            Ok(())
        }
    }

    fn request(session: &str, id: &str) -> ElicitationRequest {
        ElicitationRequest {
            session_id: session.into(),
            message: format!("Who is {id}?"),
            schema: Some(json!({
                "type": "object",
                "properties": {"name": {"type": "string"}},
                "required": ["name"],
            })),
            elicitation_id: id.into(),
            ..Default::default()
        }
    }

    fn pending(session: &str, id: &str) -> Arc<PendingElicitation> {
        Arc::new(new_pending_elicitation(&request(session, id)).expect("valid request"))
    }

    fn answer(interrupt_id: &str, cancelled: bool) -> ResumeEntry {
        ResumeEntry {
            interrupt_id: interrupt_id.into(),
            cancelled,
            decision: String::new(),
            reason: String::new(),
            grant: None,
            elicitation: (!cancelled).then_some(ElicitationAnswer {
                action: "decline".into(),
                content: None,
            }),
        }
    }

    fn parked(
        run: Arc<TestRun>,
        queue: Arc<Elicitations>,
        elicitations: Vec<Arc<PendingElicitation>>,
    ) -> ParkedRun<TestRun> {
        ParkedRun {
            live_run: run,
            thread_id: "thread-1".into(),
            approval: None,
            elicitations,
            elicitation_queue: queue,
            pending_calls: Arc::new(Mutex::new(PausedCalls::default())),
            expires_at: Utc::now(),
        }
    }

    #[test]
    fn elicitation_other_sessions_are_declined() {
        let run = TestRun {
            session_id: "root".into(),
            ..Default::default()
        };
        let queue = Elicitations::new();
        on_elicitation_request(&run, &queue, true, request("sub-agent", "e-1"));
        assert!(queue.take().is_empty());
        assert_eq!(
            run.answers.lock().unwrap().as_slice(),
            &[(ElicitationAction::Decline, "e-1".into())]
        );

        on_elicitation_request(&run, &queue, true, request("root", "e-2"));
        assert_eq!(queue.take().len(), 1);
    }

    #[test]
    fn elicitation_disabled_or_unsafe_requests_are_declined() {
        let run = TestRun {
            session_id: "root".into(),
            ..Default::default()
        };
        let queue = Elicitations::new();
        on_elicitation_request(&run, &queue, false, request("root", "e-1"));
        let mut unsafe_url = request("root", "e-2");
        unsafe_url.mode = "url".into();
        unsafe_url.url = "javascript:alert(1)".into();
        on_elicitation_request(&run, &queue, true, unsafe_url);
        assert!(queue.take().is_empty());
        assert_eq!(run.answers.lock().unwrap().len(), 2);
    }

    #[test]
    fn end_elicitations_declines_every_queued_request() {
        let run = TestRun {
            session_id: "root".into(),
            ..Default::default()
        };
        let queue = Elicitations::new();
        assert!(queue.add(pending("root", "e-1")));
        assert!(queue.add(pending("root", "e-2")));
        end_elicitations(&run, &queue);
        assert_eq!(run.answers.lock().unwrap().len(), 2);
        assert!(!queue.add(pending("root", "late")));
    }

    #[test]
    fn elicitation_answer_is_delivered_once() {
        let run = Arc::new(TestRun {
            session_id: "root".into(),
            ..Default::default()
        });
        let queue = Arc::new(Elicitations::new());
        let elicitation = pending("root", "e-1");
        assert!(queue.add(Arc::clone(&elicitation)));
        let parked = parked(
            Arc::clone(&run),
            Arc::clone(&queue),
            vec![Arc::clone(&elicitation)],
        );
        let entries = [answer(&elicitation.interrupt_id, false)];

        assert_eq!(
            answer_elicitations(&parked, &entries),
            AnsweredElicitations {
                lost: Vec::new(),
                delivered: true,
            }
        );
        queue.retire("e-1");
        assert!(!queue.is_retired(&elicitation));
        assert_eq!(
            answer_elicitations(&parked, &entries),
            AnsweredElicitations {
                lost: Vec::new(),
                delivered: false,
            }
        );
        assert_eq!(run.answers.lock().unwrap().len(), 1);
    }

    #[test]
    fn refused_first_answer_stops_before_other_answers() {
        let run = Arc::new(TestRun {
            session_id: "root".into(),
            fail_on_call: AtomicUsize::new(1),
            ..Default::default()
        });
        let queue = Arc::new(Elicitations::new());
        let first = pending("root", "e-1");
        let second = pending("root", "e-2");
        assert!(queue.add(Arc::clone(&first)));
        assert!(queue.add(Arc::clone(&second)));
        let parked = parked(
            Arc::clone(&run),
            queue,
            vec![Arc::clone(&first), second.clone()],
        );
        let result = answer_elicitations(
            &parked,
            &[
                answer(&first.interrupt_id, false),
                answer(&second.interrupt_id, false),
            ],
        );
        assert_eq!(
            result.lost.as_slice(),
            std::slice::from_ref(&first.interrupt_id)
        );
        assert!(!result.delivered);
        assert!(run.answers.lock().unwrap().is_empty());
        assert_eq!(run.calls.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn refused_later_answer_is_reported_after_an_answer_was_delivered() {
        let run = Arc::new(TestRun {
            session_id: "root".into(),
            fail_on_call: AtomicUsize::new(2),
            ..Default::default()
        });
        let queue = Arc::new(Elicitations::new());
        let first = pending("root", "e-1");
        let second = pending("root", "e-2");
        assert!(queue.add(Arc::clone(&first)));
        assert!(queue.add(Arc::clone(&second)));
        let parked = parked(Arc::clone(&run), queue, vec![first.clone(), second.clone()]);
        let result = answer_elicitations(
            &parked,
            &[
                answer(&first.interrupt_id, false),
                answer(&second.interrupt_id, false),
            ],
        );
        assert_eq!(
            result.lost.as_slice(),
            std::slice::from_ref(&second.interrupt_id)
        );
        assert!(result.delivered);
        assert_eq!(run.answers.lock().unwrap().len(), 1);
    }

    #[test]
    fn cancellations_follow_answers_and_a_failed_cancel_loses_nothing() {
        let run = Arc::new(TestRun {
            session_id: "root".into(),
            fail_on_call: AtomicUsize::new(2),
            ..Default::default()
        });
        let queue = Arc::new(Elicitations::new());
        let cancel = pending("root", "e-cancel");
        let answerable = pending("root", "e-answer");
        assert!(queue.add(Arc::clone(&cancel)));
        assert!(queue.add(Arc::clone(&answerable)));
        let parked = parked(
            Arc::clone(&run),
            queue,
            vec![cancel.clone(), answerable.clone()],
        );
        let result = answer_elicitations(
            &parked,
            &[
                answer(&cancel.interrupt_id, true),
                answer(&answerable.interrupt_id, false),
            ],
        );
        assert!(result.lost.is_empty());
        assert!(result.delivered);
        let answers = run.answers.lock().unwrap();
        assert_eq!(answers.len(), 1);
        assert_eq!(answers[0].1, "e-answer");
    }
}
