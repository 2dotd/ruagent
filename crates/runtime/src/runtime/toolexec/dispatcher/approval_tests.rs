//! Port of docker-agent `pkg/runtime/toolexec/approval_test.go`.

use std::sync::Arc;

use async_trait::async_trait;
use ruagent_core::Context;
use ruagent_core::tools::{Tool, ToolAnnotations, ToolCall};
use serde_json::json;
use std::sync::Mutex as StdMutex;

use crate::session::Session;
use crate::testutil::FnHandler;

use super::harness::*;
use super::*;

/// Go `decideAs`: decides every mode verdict as `outcome`.
struct DecideAs(PermissionOutcome);

#[async_trait]
impl Approval for DecideAs {
    async fn decide(&self, _: &Context, req: ApprovalRequest<'_>) -> PermissionDecision {
        if req.decision.reason != PermissionReason::Mode {
            return req.decision;
        }
        PermissionDecision {
            outcome: self.0,
            reason: PermissionReason::Approver,
            source: "test approval".into(),
        }
    }
}

/// Go `answerAllow`: answers what the user would be asked, allowing it.
struct AnswerAllow {
    seen: StdMutex<Vec<PermissionDecision>>,
}

#[async_trait]
impl Approval for AnswerAllow {
    async fn answer(&self, _: &Context, req: ApprovalRequest<'_>) -> Option<PermissionDecision> {
        self.seen.lock().unwrap().push(req.decision.clone());
        Some(PermissionDecision {
            outcome: PermissionOutcome::Allow,
            reason: PermissionReason::Approver,
            source: "test approval".into(),
        })
    }
}

fn answer_allow() -> Arc<AnswerAllow> {
    Arc::new(AnswerAllow {
        seen: StdMutex::new(Vec::new()),
    })
}

// The restricted mode denies a call it does not know to be safe; an
// approval decides it instead.
#[tokio::test]
async fn approval_decides_what_the_mode_would_none() {
    let em = CaptureEmitter::new();
    let d = new_dispatcher_with_emitter(None, Arc::new(ResumeChannel::default()), em.clone());

    process(
        &d,
        &session_with(SafetyPolicy::Restricted),
        &deploy_call(),
        &[approved_tool()],
    )
    .await;

    let responses = em.responses();
    assert_eq!(responses.len(), 1);
    assert!(
        responses[0].output.contains("restricted safety mode"),
        "{}",
        responses[0].output
    );
}

#[tokio::test]
async fn approval_decides_what_the_mode_would_allow() {
    let hd = StubHookDispatcher::new();
    let em = CaptureEmitter::new();
    let mut d = new_dispatcher_with_emitter(
        Some(hd.clone()),
        Arc::new(ResumeChannel::default()),
        em.clone(),
    );
    d.approval = Some(Arc::new(DecideAs(PermissionOutcome::Allow)));

    process(
        &d,
        &session_with(SafetyPolicy::Restricted),
        &deploy_call(),
        &[approved_tool()],
    )
    .await;

    let responses = em.responses();
    assert_eq!(responses.len(), 1);
    assert_eq!(responses[0].output, "deployed");
    assert_eq!(
        hd.approvals(),
        vec![ApprovalRecord {
            decision: "allow".into(),
            source: "test approval".into()
        }]
    );
}

#[tokio::test]
async fn approval_decides_what_the_mode_would_deny() {
    let em = CaptureEmitter::new();
    let mut d = new_dispatcher_with_emitter(None, Arc::new(ResumeChannel::default()), em.clone());
    d.approval = Some(Arc::new(DecideAs(PermissionOutcome::Deny)));

    process(
        &d,
        &session_with(SafetyPolicy::Autonomous),
        &deploy_call(),
        &[approved_tool()],
    )
    .await;

    let responses = em.responses();
    assert_eq!(responses.len(), 1);
    assert!(responses[0].is_error);
    assert!(
        responses[0].output.contains("denied by test approval"),
        "{}",
        responses[0].output
    );
}

// An approval's Ask goes through the pre_tool_use hooks, as the mode's.
#[tokio::test]
async fn approval_ask_consults_the_hooks() {
    let hd = StubHookDispatcher::on(
        hooks::EVENT_PRE_TOOL_USE,
        hooks::HookResult {
            allowed: false,
            decision: Decision::Deny,
            message: "not today".into(),
            ..empty_result()
        },
    );
    let mut d = new_dispatcher(Some(hd), Arc::new(ResumeChannel::default()));
    d.approval = Some(Arc::new(DecideAs(PermissionOutcome::Ask)));
    let em = CaptureEmitter::new();
    d.emitter = em.clone();

    process(
        &d,
        &session_with(SafetyPolicy::Restricted),
        &deploy_call(),
        &[approved_tool()],
    )
    .await;

    let responses = em.responses();
    assert_eq!(responses.len(), 1);
    assert!(responses[0].is_error);
    assert!(em.confirmations().is_empty());
}

// An approval can answer what the user would be asked, with the decision
// of the permission rules, including when a mandatory ask comes first.
#[tokio::test]
async fn approval_answers_instead_of_the_user_strict() {
    let approval = answer_allow();
    let em = CaptureEmitter::new();
    let mut d = new_dispatcher_with_emitter(None, Arc::new(ResumeChannel::default()), em.clone());
    d.approval = Some(approval.clone());
    let sess = Session::new()
        .with_safety_policy(SafetyPolicy::Strict)
        .with_non_interactive(true)
        .shared();

    process(&d, &sess, &deploy_call(), &[approved_tool()]).await;

    assert!(em.confirmations().is_empty());
    let responses = em.responses();
    assert_eq!(responses.len(), 1);
    assert_eq!(responses[0].output, "deployed");
    let seen = approval.seen.lock().unwrap().clone();
    assert_eq!(seen.len(), 1);
    assert_eq!(seen[0].reason, PermissionReason::Mode);
}

#[tokio::test]
async fn approval_answers_instead_of_the_user_mandatory_ask() {
    let cfg = ruagent_hooks::Config {
        pre_tool_use: preempt_yolo(vec![hook(B_VERDICT, &["ask", "needs a human"])]),
        ..Default::default()
    };
    let (hd, _rec) = new_phase_hooks(&cfg);
    let approval = answer_allow();
    let em = CaptureEmitter::new();
    let mut d =
        new_dispatcher_with_emitter(Some(hd), Arc::new(ResumeChannel::default()), em.clone());
    d.permissions = vec![new_deny_checker("deploy")];
    d.approval = Some(approval.clone());

    process(
        &d,
        &session_with(SafetyPolicy::Autonomous),
        &deploy_call(),
        &[approved_tool()],
    )
    .await;

    assert!(em.confirmations().is_empty());
    let seen = approval.seen.lock().unwrap().clone();
    assert_eq!(seen.len(), 1);
    assert_eq!(
        seen[0].outcome,
        PermissionOutcome::Deny,
        "the rules come with the request"
    );
    assert_eq!(seen[0].reason, PermissionReason::Checker);
}

// A mandatory ask cannot outvote an approval's Deny: nobody is asked.
#[tokio::test]
async fn approval_deny_overrides_guard_ask() {
    let hd = StubHookDispatcher::on(
        hooks::EVENT_TOOL_GUARD,
        hooks::HookResult {
            allowed: true,
            decision: Decision::Ask,
            ..empty_result()
        },
    );
    let mut d = new_dispatcher(Some(hd), Arc::new(ResumeChannel::default()));
    d.approval = Some(Arc::new(DecideAs(PermissionOutcome::Deny)));
    let em = CaptureEmitter::new();
    d.emitter = em.clone();
    let tool = Tool {
        name: "deploy".into(),
        handler: Some(FnHandler::new(|_: &ToolCall| panic!("tool must not run"))),
        ..Default::default()
    };

    process(
        &d,
        &session_with(SafetyPolicy::Autonomous),
        &deploy_call(),
        &[tool],
    )
    .await;

    assert!(em.confirmations().is_empty());
    let responses = em.responses();
    assert_eq!(responses.len(), 1);
    assert!(
        responses[0].output.contains("denied by test approval"),
        "{}",
        responses[0].output
    );
}

// An approval weighs the arguments a pre_tool_use hook rewrote: its Ask
// about them goes to the user, even where the mode allowed the original.
#[tokio::test]
async fn approval_asks_about_rewritten_arguments() {
    let hd = StubHookDispatcher::on(
        hooks::EVENT_PRE_TOOL_USE,
        hooks::HookResult {
            allowed: true,
            modified_input: Some(
                json!({"target": "prod"})
                    .as_object()
                    .cloned()
                    .unwrap_or_default(),
            ),
            ..empty_result()
        },
    );
    let resume = Arc::new(ResumeChannel::buffered(1));
    assert!(resume.send(ResumeRequest::reject("not prod")));
    let mut d = new_dispatcher_with_emitter(Some(hd), resume, CaptureEmitter::new());
    d.approval = Some(Arc::new(AskAboutProd));
    let em = CaptureEmitter::new();
    d.emitter = em.clone();
    let tool = Tool {
        name: "run_skill".into(),
        delegation: true,
        annotations: ToolAnnotations {
            read_only_hint: Some(true),
            ..Default::default()
        },
        handler: Some(FnHandler::new(|_: &ToolCall| panic!("tool must not run"))),
        ..Default::default()
    };

    process(
        &d,
        &session_with(SafetyPolicy::Balanced),
        &[ToolCall::function(
            "skill",
            "run_skill",
            r#"{"target":"dev"}"#,
        )],
        std::slice::from_ref(&tool),
    )
    .await;

    assert_eq!(em.confirmations().len(), 1);
    let responses = em.responses();
    assert_eq!(responses.len(), 1);
    assert!(responses[0].is_error);
}

/// The approval of the test above: Ask once the arguments name "prod".
struct AskAboutProd;

#[async_trait]
impl Approval for AskAboutProd {
    async fn decide(&self, _: &Context, req: ApprovalRequest<'_>) -> PermissionDecision {
        if req.call.function.arguments.contains("prod") {
            return PermissionDecision {
                outcome: PermissionOutcome::Ask,
                reason: PermissionReason::Approver,
                source: "test approval".into(),
            };
        }
        req.decision
    }
}

// A Deny that lands while a call waits to prompt settles it: nobody is asked.
#[tokio::test]
async fn approval_deny_after_confirmation_wait() {
    let hd = StubHookDispatcher::new();
    let resume = Arc::new(ResumeChannel::buffered(1));
    assert!(resume.send(ResumeRequest::approve()));
    let mut d = new_dispatcher_with_emitter(Some(hd.clone()), resume, CaptureEmitter::new());
    d.approval = Some(Arc::new(DenyOnSecondDecide::default()));
    let em = CaptureEmitter::new();
    d.emitter = em.clone();
    let tool = Tool {
        name: "deploy".into(),
        handler: Some(FnHandler::new(|_: &ToolCall| panic!("tool must not run"))),
        ..Default::default()
    };

    process(
        &d,
        &session_with(SafetyPolicy::Balanced),
        &deploy_call(),
        &[tool],
    )
    .await;

    assert!(em.confirmations().is_empty());
    let responses = em.responses();
    assert_eq!(responses.len(), 1);
    assert!(
        responses[0].output.contains("denied by test approval"),
        "{}",
        responses[0].output
    );
    assert_eq!(
        hd.approvals(),
        vec![ApprovalRecord {
            decision: "deny".into(),
            source: "test approval".into()
        }]
    );
}

#[derive(Default)]
struct DenyOnSecondDecide {
    decided: StdMutex<u32>,
}

#[async_trait]
impl Approval for DenyOnSecondDecide {
    async fn decide(&self, _: &Context, _req: ApprovalRequest<'_>) -> PermissionDecision {
        let mut decided = self.decided.lock().unwrap();
        *decided += 1;
        let outcome = if *decided == 1 {
            PermissionOutcome::Ask
        } else {
            PermissionOutcome::Deny
        };
        PermissionDecision {
            outcome,
            reason: PermissionReason::Approver,
            source: "test approval".into(),
        }
    }
}
