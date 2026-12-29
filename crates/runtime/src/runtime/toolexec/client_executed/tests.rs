//! Port of docker-agent `pkg/runtime/toolexec/client_executed_test.go`, plus
//! port-added cases pinning `ClientExecutedApproval`'s decide/answer table
//! (Go exercises it only through `ahphost/chats` and `agui` tests).

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use ruagent_core::tools::{Tool, ToolCall};
use ruagent_core::Context;

use super::{ClientExecutedApproval, APPROVAL_SOURCE_CLIENT_EXECUTED};
use crate::agent::Agent;
use crate::runtime::toolexec::dispatcher::{
    Approval, ApprovalRequest, Dispatcher, Emitter, ResumeChannel,
};
use crate::runtime::toolexec::permissions::{
    PermissionDecision, PermissionOutcome, PermissionReason,
};
use crate::runtime::Event;
use crate::session::{self, SafetyPolicy, Session, SharedSession};

#[derive(Default)]
struct CaptureEmitter {
    events: Mutex<Vec<Event>>,
}

#[async_trait]
impl Emitter for CaptureEmitter {
    fn emit(&self, e: Event) {
        self.events.lock().unwrap().push(e);
    }
    async fn add_message(&self, _: &Context, sess: &SharedSession, msg: session::Message, _: &str) {
        sess.write().unwrap().add_message(msg);
    }
}

/// Go `TestDispatcher_ClientExecutedCallIsHandedToTheClient`: an allowed
/// client-executed call is handed to the client, which answers it: the
/// runtime records no result.
#[tokio::test]
async fn dispatcher_client_executed_call_is_handed_to_the_client() {
    let em = Arc::new(CaptureEmitter::default());
    let d = Dispatcher {
        agent: Agent::new("root", ""),
        emitter: em.clone(),
        hooks: None,
        permissions: Vec::new(),
        approval: None,
        handlers: HashMap::new(),
        resume: Arc::new(ResumeChannel::default()),
        prepare_confirmation: None,
        todo_lists: None,
        todo_order: Default::default(),
        append_thought: None,
        recall: None,
    };
    let sess = Session::new()
        .with_safety_policy(SafetyPolicy::Autonomous)
        .shared();
    let call = [ToolCall::function("c1", "pick_date", "{}")];
    let tool = Tool {
        name: "pick_date".into(),
        client_executed: true,
        ..Default::default()
    };

    d.process(&Context::background(), &sess, &call, &[tool])
        .await;

    let events = em.events.lock().unwrap();
    let calls: Vec<_> = events
        .iter()
        .filter_map(|e| match e {
            Event::ToolCall { tool_call, .. } => Some(tool_call.id.clone()),
            _ => None,
        })
        .collect();
    assert_eq!(calls, ["c1"]);
    assert!(!events
        .iter()
        .any(|e| matches!(e, Event::ToolCallResponse { .. })));
    assert!(sess.read().unwrap().own_messages().is_empty());
}

fn decision(outcome: PermissionOutcome, reason: PermissionReason) -> PermissionDecision {
    PermissionDecision {
        outcome,
        reason,
        source: "src".into(),
    }
}

fn tool(client_executed: bool) -> Tool {
    Tool {
        name: "t".into(),
        client_executed,
        ..Default::default()
    }
}

async fn decide(t: &Tool, d: PermissionDecision) -> PermissionDecision {
    let sess = Session::new().shared();
    let call = ToolCall::function("1", "t", "{}");
    ClientExecutedApproval
        .decide(
            &Context::background(),
            ApprovalRequest {
                session: &sess,
                tool: t,
                call: &call,
                decision: d,
            },
        )
        .await
}

async fn answer(t: &Tool, d: PermissionDecision) -> Option<PermissionDecision> {
    let sess = Session::new().shared();
    let call = ToolCall::function("1", "t", "{}");
    ClientExecutedApproval
        .answer(
            &Context::background(),
            ApprovalRequest {
                session: &sess,
                tool: t,
                call: &call,
                decision: d,
            },
        )
        .await
}

#[tokio::test]
async fn client_executed_approval_decide_asks_instead_of_the_mode() {
    use PermissionOutcome::*;
    use PermissionReason::*;
    // The mode does not decide client calls: they go on to be answered.
    for outcome in [Allow, Deny, Ask] {
        let got = decide(&tool(true), decision(outcome, Mode)).await;
        assert_eq!(got, decision(Ask, Mode), "mode {outcome:?}");
    }
    // Explicit rules still apply.
    let got = decide(&tool(true), decision(Deny, Checker)).await;
    assert_eq!(got, decision(Deny, Checker));
    // Server tools keep the mode's decision.
    let got = decide(&tool(false), decision(Allow, Mode)).await;
    assert_eq!(got, decision(Allow, Mode));
}

#[tokio::test]
async fn client_executed_approval_answers_client_calls_only() {
    use PermissionOutcome::*;
    use PermissionReason::*;
    let allow = PermissionDecision {
        outcome: Allow,
        reason: Approver,
        source: APPROVAL_SOURCE_CLIENT_EXECUTED.into(),
    };
    assert_eq!(
        answer(&tool(true), decision(Ask, Mode)).await,
        Some(allow.clone())
    );
    assert_eq!(
        answer(&tool(true), decision(Ask, Checker)).await,
        Some(allow)
    );
    // A permission rule's deny stands.
    assert_eq!(
        answer(&tool(true), decision(Deny, Checker)).await,
        Some(decision(Deny, Checker))
    );
    // The user is asked about server tools as usual.
    assert_eq!(answer(&tool(false), decision(Ask, Mode)).await, None);
}
