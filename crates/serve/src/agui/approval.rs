//! Port of Go `pkg/agui/approval.go`: the tool-approval half of a run's
//! interrupts. A tool call that needs approval parks the run on a
//! `tool_call` interrupt whose response schema advertises the decision; the
//! client resumes with the decision, and the runtime runs (or skips) the
//! call.
//!
//! Deviations from the Go source:
//! - `liveRun`, `parkedRun` and the `approvals` registry (park, take, TTL
//!   expiry, janitor, shutdown) live on the server's run registry and need
//!   the runner seam, the event drain and `pausedCalls` from
//!   `translator.rs`; they land with `server.rs`. The self-contained
//!   halves — the constants, [`PauseGate`], [`ResumeError`] and
//!   [`PendingApproval`] — are ported here.
//! - Go's `permissions.ScopedPermissionPattern(ctx, call)` takes a context;
//!   the Rust port takes only the call.
//! - [`PauseGate`] waits on a `watch` channel — level-triggered like Go's
//!   closed `resumed` channel, so a late holder still passes — instead of
//!   `chan struct{}`.

use std::sync::Mutex;
use std::time::Duration;

use async_trait::async_trait;
use ruagent_core::chat::Message;
use ruagent_core::tools::ToolCall;
use ruagent_runtime::runtime::ResumeRequest;
use ruagent_runtime::toolapproval::{allowed_decisions, resume_request as decision_request};
use ruagent_tools::permissions::{pattern_label, scoped_permission_pattern};
use serde_json::{json, Map};
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use crate::agui::input::ResumeEntry;
use crate::agui::transforms::{MessageTransform, TransformInput};

/// Go `defaultApprovalTTL`: bounds how long a run waits for its interrupt to
/// be resolved before it is canceled.
pub const DEFAULT_APPROVAL_TTL: Duration = Duration::from_secs(60 * 60);

/// Go `approvalJanitorInterval`.
pub const APPROVAL_JANITOR_INTERVAL: Duration = Duration::from_secs(60);

/// Go `defaultInterruptHold`: bounds how long an interrupt waits for the
/// calls of its batch still running: one of them may itself wait for an
/// approval.
pub const DEFAULT_INTERRUPT_HOLD: Duration = Duration::from_secs(5);

/// Go `interruptReasonToolCall`.
pub const INTERRUPT_REASON_TOOL_CALL: &str = "tool_call";

/// Go `grantScope`: names where an approve-in-context grant applies.
pub const GRANT_SCOPE: &str = "thread (threadId)";

/// Go `toolExecutionKey`: marks a server-owned tool — the client must not
/// answer the call itself.
pub const TOOL_EXECUTION_KEY: &str = "ag-ui:tool-execution";

/// Go `pauseGate`: holds the model calls of a parked run's session until a
/// request streams it again — a tool that stops waiting while the client
/// sees the run paused must not let the run go on unseen.
///
/// The Go gate tolerates a nil receiver (`liveRun.gate` is nil when the
/// server has no gate); the Rust side wraps the gate in an `Option`.
#[derive(Debug)]
pub struct PauseGate {
    /// Go `sessionID`: the run's session; other sessions (background
    /// agents) go on.
    session_id: String,
    /// Go `resumed`: nil while the run streams; a channel while it is
    /// paused. A `watch` sender stands in for the closable channel:
    /// `subscribe` hands holders a level-triggered view, and `resume`
    /// drops the sender so late and current holders both pass.
    inner: Mutex<Option<tokio::sync::watch::Sender<bool>>>,
}

impl PauseGate {
    /// Go `newPauseGate` (the server builds it with the run's session ID).
    pub fn new(session_id: impl Into<String>) -> Self {
        Self {
            session_id: session_id.into(),
            inner: Mutex::new(None),
        }
    }

    /// Go `pause`.
    pub fn pause(&self) {
        let mut inner = self.inner.lock().unwrap();
        if inner.is_none() {
            *inner = Some(tokio::sync::watch::channel(false).0);
        }
    }

    /// Go `resume`.
    pub fn resume(&self) {
        let mut inner = self.inner.lock().unwrap();
        if let Some(sender) = inner.take() {
            // Send before dropping, so current holders wake; the drop
            // disconnects the channel for anyone subscribing later.
            let _ = sender.send(true);
        }
    }
}

/// Go `pauseGate.hold`: a message transform — the runtime runs it before
/// each model call. A canceled run is released and fails the call itself,
/// so waiting on the cancellation is enough here.
#[async_trait]
impl MessageTransform for PauseGate {
    async fn transform(
        &self,
        input: &TransformInput,
        cancel: &CancellationToken,
        msgs: Vec<Message>,
    ) -> anyhow::Result<Vec<Message>> {
        if input.session_id != self.session_id {
            return Ok(msgs);
        }
        // Snapshot the channel under the mutex, then wait, like Go.
        let resumed = self
            .inner
            .lock()
            .unwrap()
            .as_ref()
            .map(|sender| sender.subscribe());
        if let Some(mut resumed) = resumed {
            tokio::select! {
                _ = resumed.changed() => {}
                _ = cancel.cancelled() => {}
            }
        }
        Ok(msgs)
    }
}

/// Go `resumeError`: a resume the server refuses, with its HTTP status.
#[derive(Debug, Clone)]
pub struct ResumeError {
    pub status: u16,
    pub message: String,
}

impl std::fmt::Display for ResumeError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for ResumeError {}

/// Go `badResume`: a refused resume with HTTP 400.
pub fn bad_resume(message: impl Into<String>) -> ResumeError {
    ResumeError {
        status: 400,
        message: message.into(),
    }
}

/// Go `notAnswerable`: an interrupt whose tool stopped waiting.
pub fn not_answerable(interrupt_id: &str) -> ResumeError {
    bad_resume(format!(
        "resume: interrupt {interrupt_id} can no longer be answered: its tool stopped waiting; cancel it to continue"
    ))
}

/// Go `pendingApproval`: a tool call that needs approval.
#[derive(Debug, Clone)]
pub struct PendingApproval {
    pub interrupt_id: String,
    pub call: ToolCall,
    /// Go `toolCallID`: the wire ID of `call`.
    pub tool_call_id: String,
    /// Go `grant`: the permission pattern approve-in-context stores; ""
    /// disables it.
    pub grant: String,
}

/// Go `newApproval`: describes `call`, which needs approval, as an interrupt.
pub fn new_approval(call: ToolCall, tool_call_id: impl Into<String>) -> PendingApproval {
    let grant = scoped_permission_pattern(&call);
    PendingApproval {
        interrupt_id: format!("interrupt-{}", Uuid::new_v4()),
        call,
        tool_call_id: tool_call_id.into(),
        grant,
    }
}

impl PendingApproval {
    /// Go `pendingApproval.interrupt`: the interrupt the client sees.
    pub fn interrupt(
        &self,
        expires_at: &chrono::DateTime<chrono::Utc>,
    ) -> crate::agui::events::Interrupt {
        let mut schema = ruagent_runtime::toolapproval::response_schema(&self.grant, GRANT_SCOPE);
        // What is validated is what is advertised: no other field is
        // accepted.
        schema["additionalProperties"] = json!(false);
        let mut metadata = Map::new();
        metadata.insert(TOOL_EXECUTION_KEY.into(), json!("server"));
        metadata.insert("toolName".into(), json!(self.call.function.name));
        // Raw: the arguments may not decode, and some tools repair and run
        // them.
        metadata.insert("arguments".into(), json!(self.call.function.arguments));
        if !self.grant.is_empty() {
            let properties = schema["properties"]
                .as_object_mut()
                .expect("the response schema has properties");
            properties.insert(
                "grant".into(),
                json!({
                    "type": "string",
                    "const": self.grant,
                    "description": "Optional: the permission pattern approve-in-context stores",
                }),
            );
            metadata.insert("grant".into(), json!(self.grant));
            metadata.insert(
                "grantLabel".into(),
                json!(format!(
                    "allow {} in this thread",
                    pattern_label(&self.grant)
                )),
            );
        }
        crate::agui::events::Interrupt {
            id: self.interrupt_id.clone(),
            reason: INTERRUPT_REASON_TOOL_CALL.into(),
            message: format!("Tool {:?} requires approval", self.call.function.name),
            tool_call_id: self.tool_call_id.clone(),
            response_schema: Some(schema),
            expires_at: expires_at.to_rfc3339_opts(chrono::SecondsFormat::Secs, true),
            metadata: Some(metadata),
            subagent_run_id: String::new(),
        }
    }

    /// Go `pendingApproval.check`: validates a resume entry answering the
    /// tool approval.
    pub fn check(&self, entry: &ResumeEntry) -> Result<(), ResumeError> {
        if entry.cancelled {
            return Ok(());
        }
        if entry.elicitation.is_some() {
            return Err(bad_resume(format!(
                "resume: interrupt {} expects a tool approval decision",
                self.interrupt_id
            )));
        }
        let allowed = allowed_decisions(&self.grant);
        if !allowed.iter().any(|allowed| *allowed == entry.decision) {
            return Err(bad_resume(format!(
                "resume: decision {:?} not allowed for interrupt {}; expected [{}]",
                entry.decision,
                self.interrupt_id,
                allowed.join(", ")
            )));
        }
        match &entry.grant {
            None => {}
            Some(_) if self.grant.is_empty() => {
                // The schema of this interrupt has no grant property.
                return Err(bad_resume(format!(
                    "resume: interrupt {} offers no grant",
                    self.interrupt_id
                )));
            }
            Some(grant) if *grant != self.grant => {
                return Err(bad_resume(format!(
                    "resume: grant {:?} does not match the grant of interrupt {}",
                    grant, self.interrupt_id
                )));
            }
            Some(_) => {}
        }
        Ok(())
    }

    /// Go `pendingApproval.resumeRequest`: maps the entry resolving the tool
    /// approval to the runtime decision.
    pub fn resume_request(&self, entries: &[ResumeEntry]) -> ResumeRequest {
        for entry in entries {
            if entry.interrupt_id != self.interrupt_id {
                continue;
            }
            if entry.cancelled {
                return ResumeRequest::reject("the user cancelled the approval request");
            }
            return decision_request(&entry.decision, &entry.reason, &self.grant);
        }
        ResumeRequest::reject("")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ruagent_core::tools::FunctionCall;

    fn call(name: &str, arguments: &str) -> ToolCall {
        ToolCall {
            id: "c1".into(),
            kind: "function".into(),
            function: FunctionCall {
                name: name.into(),
                arguments: arguments.into(),
            },
            provider_id: String::new(),
        }
    }

    fn entry(interrupt_id: &str, decision: &str) -> ResumeEntry {
        ResumeEntry {
            interrupt_id: interrupt_id.into(),
            cancelled: false,
            decision: decision.into(),
            reason: String::new(),
            grant: None,
            elicitation: None,
        }
    }

    fn expires() -> chrono::DateTime<chrono::Utc> {
        chrono::DateTime::parse_from_rfc3339("2026-12-26T00:00:00Z")
            .unwrap()
            .with_timezone(&chrono::Utc)
    }

    #[test]
    fn bad_resume_carries_status_400() {
        let err = bad_resume("nope");
        assert_eq!(err.status, 400);
        assert_eq!(err.to_string(), "nope");
    }

    #[test]
    fn not_answerable_names_the_interrupt() {
        let err = not_answerable("interrupt-1");
        assert_eq!(
            err.message,
            "resume: interrupt interrupt-1 can no longer be answered: its tool stopped waiting; cancel it to continue"
        );
    }

    #[test]
    fn interrupt_advertises_the_decision_without_a_grant() {
        // A command call without a command argument cannot be scoped.
        let approval = new_approval(call("shell", "{}"), "wire-1");
        assert_eq!(approval.grant, "");
        let interrupt = approval.interrupt(&expires());
        assert_eq!(interrupt.reason, INTERRUPT_REASON_TOOL_CALL);
        assert_eq!(interrupt.message, "Tool \"shell\" requires approval");
        assert_eq!(interrupt.tool_call_id, "wire-1");
        assert_eq!(interrupt.id, approval.interrupt_id);
        assert!(interrupt.id.starts_with("interrupt-"));
        let schema = interrupt.response_schema.unwrap();
        assert_eq!(schema["additionalProperties"], json!(false));
        let decisions = schema["properties"]["decision"]["enum"]
            .as_array()
            .unwrap()
            .clone();
        assert_eq!(decisions, vec![json!("approve"), json!("reject")]);
        assert!(schema["properties"].get("grant").is_none());
        let metadata = interrupt.metadata.unwrap();
        assert_eq!(metadata[TOOL_EXECUTION_KEY], json!("server"));
        assert_eq!(metadata["toolName"], json!("shell"));
        // Raw arguments, undecoded or not.
        assert_eq!(metadata["arguments"], json!("{}"));
        assert!(metadata.get("grant").is_none());
        assert_eq!(interrupt.expires_at, "2026-12-26T00:00:00Z");
    }

    #[test]
    fn interrupt_offers_the_grant_when_scopable() {
        let approval = PendingApproval {
            interrupt_id: "interrupt-9".into(),
            call: call("shell", "{}"),
            tool_call_id: "wire-9".into(),
            grant: "exec:cmd=git status*".into(),
        };
        let interrupt = approval.interrupt(&expires());
        let schema = interrupt.response_schema.unwrap();
        let decisions = schema["properties"]["decision"]["enum"]
            .as_array()
            .unwrap()
            .clone();
        assert_eq!(
            decisions,
            vec![
                json!("approve"),
                json!("approve-in-context"),
                json!("reject")
            ]
        );
        assert_eq!(
            schema["properties"]["grant"]["const"],
            json!("exec:cmd=git status*")
        );
        let metadata = interrupt.metadata.unwrap();
        assert_eq!(metadata["grant"], json!("exec:cmd=git status*"));
        assert_eq!(
            metadata["grantLabel"],
            json!("allow git status* in this thread")
        );
    }

    #[test]
    fn approval_check_validates_decisions_and_grants() {
        let approval = PendingApproval {
            interrupt_id: "interrupt-9".into(),
            call: call("shell", "{}"),
            tool_call_id: "wire-9".into(),
            grant: "exec:cmd=git status*".into(),
        };
        // A cancel needs no decision.
        let mut cancelled = entry("interrupt-9", "");
        cancelled.cancelled = true;
        assert!(approval.check(&cancelled).is_ok());
        // An elicitation payload is not an approval decision.
        let with_elicitation = ResumeEntry {
            elicitation: Some(crate::agui::elicitation::ElicitationAnswer {
                action: "accept".into(),
                content: None,
            }),
            ..entry("interrupt-9", "approve")
        };
        assert!(approval.check(&with_elicitation).is_err());
        // A decision outside the allowed set.
        assert!(approval.check(&entry("interrupt-9", "maybe")).is_err());
        // approve-in-context is allowed because the interrupt has a grant.
        assert!(approval
            .check(&entry("interrupt-9", "approve-in-context"))
            .is_ok());
        // A matching grant passes; a mismatched one does not.
        let mut matching = entry("interrupt-9", "approve-in-context");
        matching.grant = Some("exec:cmd=git status*".into());
        assert!(approval.check(&matching).is_ok());
        let mut mismatched = entry("interrupt-9", "approve-in-context");
        mismatched.grant = Some("exec:cmd=rm*".into());
        assert!(approval.check(&mismatched).is_err());
        // An interrupt without a grant offers none.
        let plain = new_approval(call("shell", "{}"), "wire-1");
        let mut with_grant = entry(&plain.interrupt_id, "approve");
        with_grant.grant = Some("exec:cmd=ls*".into());
        let err = plain.check(&with_grant).unwrap_err();
        assert!(err.message.contains("offers no grant"), "{}", err.message);
        // approve-in-context without a grant is not an allowed decision.
        let err = plain
            .check(&entry(&plain.interrupt_id, "approve-in-context"))
            .unwrap_err();
        assert!(
            err.message.contains("expected [approve, reject]"),
            "{}",
            err.message
        );
    }

    #[test]
    fn resume_request_maps_the_decision() {
        let approval = PendingApproval {
            interrupt_id: "interrupt-9".into(),
            call: call("shell", "{}"),
            tool_call_id: "wire-9".into(),
            grant: "exec:cmd=git status*".into(),
        };
        // Another interrupt's entry is skipped; none matching rejects.
        let other = entry("interrupt-x", "approve");
        assert_eq!(approval.resume_request(&[other]), ResumeRequest::reject(""));
        // A cancel rejects with the cancel reason.
        let mut cancelled = entry("interrupt-9", "");
        cancelled.cancelled = true;
        assert_eq!(
            approval.resume_request(&[cancelled]),
            ResumeRequest::reject("the user cancelled the approval request")
        );
        // The decisions map onto the runtime request.
        assert_eq!(
            approval.resume_request(&[entry("interrupt-9", "approve")]),
            ResumeRequest::approve()
        );
        assert_eq!(
            approval.resume_request(&[entry("interrupt-9", "approve-in-context")]),
            ResumeRequest::approve_tool("exec:cmd=git status*")
        );
        let mut rejected = entry("interrupt-9", "reject");
        rejected.reason = "no".into();
        assert_eq!(
            approval.resume_request(&[rejected]),
            ResumeRequest::reject("no")
        );
    }

    #[tokio::test]
    async fn pause_gate_holds_the_run_session_until_resume() {
        use crate::agui::transforms::TransformInput;
        let gate = std::sync::Arc::new(PauseGate::new("sess-1"));
        gate.pause();
        // Another session goes on.
        let other = gate
            .transform(
                &TransformInput {
                    session_id: "sess-2".into(),
                    ..Default::default()
                },
                &CancellationToken::new(),
                Vec::new(),
            )
            .await
            .unwrap();
        assert!(other.is_empty());
        // The run's own session waits.
        let held_gate = std::sync::Arc::clone(&gate);
        let held = tokio::spawn(async move {
            held_gate
                .transform(
                    &TransformInput {
                        session_id: "sess-1".into(),
                        ..Default::default()
                    },
                    &CancellationToken::new(),
                    Vec::new(),
                )
                .await
        });
        // Give the task a chance to reach the wait.
        tokio::time::sleep(Duration::from_millis(50)).await;
        assert!(!held.is_finished(), "the gate holds while paused");
        // Resume releases it, and a late holder passes at once.
        gate.resume();
        held.await.unwrap().unwrap();
        gate.transform(
            &TransformInput {
                session_id: "sess-1".into(),
                ..Default::default()
            },
            &CancellationToken::new(),
            Vec::new(),
        )
        .await
        .unwrap();
    }

    #[tokio::test]
    async fn pause_gate_hold_wakes_on_cancellation() {
        use crate::agui::transforms::TransformInput;
        let gate = PauseGate::new("sess-1");
        gate.pause();
        let cancel = CancellationToken::new();
        let cancel2 = cancel.clone();
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(20)).await;
            cancel2.cancel();
        });
        tokio::time::timeout(
            Duration::from_secs(5),
            gate.transform(
                &TransformInput {
                    session_id: "sess-1".into(),
                    ..Default::default()
                },
                &cancel,
                Vec::new(),
            ),
        )
        .await
        .expect("the cancellation releases the hold")
        .unwrap();
    }
}
