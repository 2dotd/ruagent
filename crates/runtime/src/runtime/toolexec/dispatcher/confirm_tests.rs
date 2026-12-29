//! Port of docker-agent `pkg/runtime/toolexec/confirm_test.go`, plus the
//! gate cases of `tool_phases_test.go` (`TransformReachesGate`) and
//! `tool_cancel_test.go` (`ParentCancelDuringGuardIsCanceled`).
//!
//! Go's `Gate.Mu` is the port's confirmation lock inside
//! [`ResumeChannel`]; tests hold it through
//! [`ResumeChannel::hold_confirmation_lock`].

use std::collections::HashMap;
use std::sync::Arc;
use std::sync::Mutex as StdMutex;
use std::time::Duration;

use ruagent_core::tools::{ConfirmedExec, ConfirmedRun};
use ruagent_core::{Context, Error};
use ruagent_support::safety;
use serde_json::json;

use super::super::confirm::{ActionError, ConfirmationDeniedError};
use super::harness::*;
use super::*;
use crate::session::Session;

/// Go `newGate`.
fn new_gate(sess: SharedSession, em: Arc<CaptureEmitter>, resume: Arc<ResumeChannel>) -> Gate {
    Gate {
        sess,
        agent: Agent::new(TEST_AGENT_NAME, "test agent"),
        emitter: em,
        resume,
        hooks: None,
        permissions: Vec::new(),
        approval: None,
    }
}

fn resume() -> Arc<ResumeChannel> {
    Arc::new(ResumeChannel::default())
}

fn exec_returns(r: Result<String>) -> ConfirmedExec {
    Box::new(move |_: Context, _: ConfirmedRun| Box::pin(async move { r }))
}

/// Go `exec` that records the run it was handed and returns `out`.
fn exec_capturing(out: &'static str) -> (ConfirmedExec, Arc<StdMutex<Option<ConfirmedRun>>>) {
    let captured = Arc::new(StdMutex::new(None));
    let captured2 = captured.clone();
    let exec: ConfirmedExec = Box::new(move |_: Context, run: ConfirmedRun| {
        let captured = captured2.clone();
        Box::pin(async move {
            *captured.lock().unwrap() = Some(run);
            Ok(out.to_string())
        })
    });
    (exec, captured)
}

/// Go `staticCheckers(toolexec.NamedChecker{Checker: newDenyChecker(name),
/// Source: "permissions configuration", Tier: toolexec.TierTeam})`.
fn team_deny_checker(tool_name: &str) -> Vec<NamedChecker> {
    let deny = new_deny_checker(tool_name);
    vec![NamedChecker {
        checker: deny.checker,
        source: "permissions configuration".into(),
        tier: Tier::Team,
    }]
}

/// Go `staticCheckers(toolexec.NamedChecker{Checker:
/// permissions.NewCheckerFromRules([]string{name}, nil, nil), Source:
/// "session permissions", Tier: toolexec.TierSession})`.
fn session_allow_checker(tool_name: &str) -> Vec<NamedChecker> {
    let mut checkers = team_rules(&[tool_name], &[]);
    checkers[0].source = "session permissions".into();
    checkers[0].tier = Tier::Session;
    checkers
}

async fn confirm_and_run(g: &Gate, run: ConfirmedRun, exec: ConfirmedExec) -> Result<String> {
    g.confirm_and_run(&Context::background(), run, exec).await
}

/// Waits for a spawned gate so a deadlocked test fails instead of hanging.
async fn finish(task: tokio::task::JoinHandle<Result<String>>) -> Result<String> {
    tokio::time::timeout(Duration::from_secs(5), task)
        .await
        .expect("gate deadlocked")
        .expect("gate task panicked")
}

/// Go `require.ErrorIs(t, err, tools.ErrConfirmationDenied)`: the bare
/// denial or the one carrying the dispatcher's last error text.
fn assert_denied(res: &Result<String>) {
    match res {
        Err(Error::ConfirmationDenied) => {}
        Err(Error::Other(e)) if e.is::<ConfirmationDeniedError>() => {}
        other => panic!("expected a confirmation denial, got {other:?}"),
    }
}

fn denied_detail(res: &Result<String>) -> String {
    match res {
        Err(Error::Other(e)) => match e.downcast_ref::<ConfirmationDeniedError>() {
            Some(d) => d.detail.clone(),
            None => panic!("expected a confirmation denial, got {res:?}"),
        },
        other => panic!("expected a detailed confirmation denial, got {other:?}"),
    }
}

/// Go `require.EqualError(t, err, msg)` + `require.ErrorIs(t, err, cause)`
/// on the gate's `ActionError`: the transformed message and the original
/// cause's text.
fn action_error(res: &Result<String>) -> (String, String) {
    let action = match res {
        Err(Error::Other(e)) => match e.downcast_ref::<ActionError>() {
            Some(action) => action,
            None => panic!("expected an action error, got {res:?}"),
        },
        other => panic!("expected an action error, got {other:?}"),
    };
    (action.message.clone(), action.cause.to_string())
}

fn action_cause_is_cancelled(res: &Result<String>) -> bool {
    match res {
        Err(Error::Other(e)) => match e.downcast_ref::<ActionError>() {
            Some(action) => matches!(action.cause.downcast_ref::<Error>(), Some(Error::Cancelled)),
            None => false,
        },
        _ => false,
    }
}

#[tokio::test]
async fn pre_tool_use_deny_blocks_nested_action() {
    let sess = session_with(SafetyPolicy::Autonomous);
    let em = CaptureEmitter::new();
    let hd = StubHookDispatcher::on(
        hooks::EVENT_PRE_TOOL_USE_PRE_YOLO,
        hooks::HookResult {
            allowed: false,
            decision: Decision::Deny,
            decision_reason: "blocked by policy".into(),
            ..empty_result()
        },
    );
    let mut g = new_gate(sess, em.clone(), resume());
    g.hooks = Some(hd.clone());

    let (exec, captured) = exec_capturing("");
    let res = confirm_and_run(&g, echo_command(), exec).await;

    assert_denied(&res);
    assert!(captured.lock().unwrap().is_none());
    assert!(
        hd.dispatched()
            .contains(&hooks::EVENT_PRE_TOOL_USE_PRE_YOLO.to_string())
    );
    assert!(
        em.responses().is_empty(),
        "an unprompted policy denial has no synthetic call lifecycle"
    );
    assert!(em.messages().is_empty());
}

#[tokio::test]
async fn pre_tool_use_rewrite_is_executed() {
    let sess = session_with(SafetyPolicy::Balanced);
    let em = CaptureEmitter::new();
    let hd = StubHookDispatcher::on(
        hooks::EVENT_PRE_TOOL_USE,
        hooks::HookResult {
            allowed: true,
            decision: Decision::Allow,
            modified_input: Some(
                json!({"cmd": "git status", "cwd": "/tmp"})
                    .as_object()
                    .cloned()
                    .unwrap_or_default(),
            ),
            ..empty_result()
        },
    );
    let mut g = new_gate(sess, em.clone(), resume());
    g.hooks = Some(hd);

    let (exec, captured) = exec_capturing("ok");
    let res = confirm_and_run(&g, echo_command(), exec).await;

    assert_eq!(res.unwrap(), "ok");
    let approved = captured.lock().unwrap().clone().unwrap();
    assert_eq!(approved.args["cmd"], "git status");
    assert_eq!(approved.args["cwd"], "/tmp");
}

#[tokio::test]
async fn transforms_output_before_returning() {
    let sess = session_with(SafetyPolicy::Autonomous);
    let em = CaptureEmitter::new();
    let hd = StubHookDispatcher::on(
        hooks::EVENT_TOOL_RESPONSE_TRANSFORM,
        hooks::HookResult {
            allowed: true,
            updated_tool_response: Some("[REDACTED]".into()),
            ..empty_result()
        },
    );
    let mut g = new_gate(sess, em.clone(), resume());
    g.hooks = Some(hd.clone());

    let output = confirm_and_run(&g, echo_command(), exec_returns(Ok("secret".into()))).await;

    assert_eq!(output.unwrap(), "[REDACTED]");
    let responses = em.responses();
    assert_eq!(responses.len(), 1);
    assert_eq!(responses[0].output, "[REDACTED]");
    assert!(
        hd.dispatched()
            .contains(&hooks::EVENT_TOOL_RESPONSE_TRANSFORM.to_string())
    );
}

// Go `TestGate_InvalidArgumentsFailClosed` feeds an argument that cannot be
// marshaled (`func() {}`). `ConfirmedRun::args` is a JSON map, so every
// argument serializes; the fail-closed branch has no input left to take.

#[tokio::test]
async fn uses_shared_confirmation_mutex() {
    let sess = Session::new().shared();
    let em = CaptureEmitter::new();
    let confirmed = em.arm_confirmed();
    let resume = Arc::new(ResumeChannel::buffered(1));
    let g = Arc::new(new_gate(sess, em.clone(), resume.clone()));

    let held = resume
        .hold_confirmation_lock()
        .expect("confirmation lock free");
    let g2 = g.clone();
    let task = tokio::spawn(async move { confirm_and_run(&g2, echo_command(), exec_done()).await });

    tokio::time::sleep(Duration::from_millis(20)).await;
    assert!(
        !*confirmed.borrow(),
        "confirmation emitted before the shared mutex was released"
    );
    drop(held);
    assert!(resume.send(ResumeRequest::approve()));
    assert_eq!(finish(task).await.unwrap(), "done");
}

#[tokio::test]
async fn autonomous_runs_without_prompting() {
    let em = CaptureEmitter::new();

    let output = confirm_and_run(
        &new_gate(session_with(SafetyPolicy::Autonomous), em.clone(), resume()),
        echo_command(),
        exec_done(),
    )
    .await;

    assert_eq!(output.unwrap(), "done");
    assert!(em.confirmations().is_empty());
    assert_eq!(
        em.calls().len(),
        1,
        "an approved action must show up in the transcript"
    );
    let responses = em.responses();
    assert_eq!(responses.len(), 1);
    assert!(!responses[0].is_error);
    assert!(
        em.messages().is_empty(),
        "an out-of-band action must not be recorded in the conversation"
    );
}

#[tokio::test]
async fn denied_by_permission_rule_skips_exec() {
    let sess = Session::new().shared();
    let em = CaptureEmitter::new();
    let mut g = new_gate(sess, em.clone(), resume());
    g.permissions = team_deny_checker(safety::SHELL_TOOL_NAME);

    let (exec, captured) = exec_capturing("");
    let res = confirm_and_run(&g, echo_command(), exec).await;

    assert_denied(&res);
    assert!(captured.lock().unwrap().is_none());
    assert!(em.confirmations().is_empty());
    assert!(
        em.responses().is_empty(),
        "an unprompted policy denial has no synthetic call lifecycle"
    );
}

#[tokio::test]
async fn non_interactive_session_denies() {
    let em = CaptureEmitter::new();
    let sess = Session::new().with_non_interactive(true).shared();

    let res = confirm_and_run(
        &new_gate(sess, em.clone(), resume()),
        echo_command(),
        exec_done(),
    )
    .await;

    assert_denied(&res);
    assert!(
        em.confirmations().is_empty(),
        "nobody is there to answer a prompt"
    );
}

#[tokio::test]
async fn user_approval_runs_the_action() {
    let em = CaptureEmitter::new();
    let resume = Arc::new(ResumeChannel::buffered(1));
    assert!(resume.send(ResumeRequest::approve()));

    let output = confirm_and_run(
        &new_gate(Session::new().shared(), em.clone(), resume),
        echo_command(),
        exec_done(),
    )
    .await;

    assert_eq!(output.unwrap(), "done");
    let confirmations = em.confirmations();
    assert_eq!(confirmations.len(), 1);
    assert_eq!(confirmations[0].function.name, safety::SHELL_TOOL_NAME);
    assert_eq!(
        serde_json::from_str::<serde_json::Value>(&confirmations[0].function.arguments).unwrap(),
        json!({"cmd": "rm -rf build"})
    );
    let meta = em.confirmation_meta();
    assert_eq!(meta.len(), 1);
    assert_eq!(
        meta[0].get("skill").map(String::as_str),
        Some("builder"),
        "the prompt must name the skill the command comes from"
    );
    assert_eq!(
        meta[0].get(safety::META_SAFETY_LABEL).map(String::as_str),
        Some(safety::Class::Destructive.as_str())
    );
}

#[tokio::test]
async fn user_rejection_skips_exec() {
    let em = CaptureEmitter::new();
    let resume = Arc::new(ResumeChannel::buffered(1));
    assert!(resume.send(ResumeRequest::reject("not now")));

    let (exec, captured) = exec_capturing("");
    let res = confirm_and_run(
        &new_gate(Session::new().shared(), em.clone(), resume),
        echo_command(),
        exec,
    )
    .await;

    assert_denied(&res);
    assert!(denied_detail(&res).contains("not now"), "{res:?}");
    assert!(captured.lock().unwrap().is_none());
    let responses = em.responses();
    assert_eq!(responses.len(), 1);
    assert!(responses[0].is_error);
    assert_eq!(
        em.calls().len(),
        1,
        "the refused action still shows up in the transcript"
    );
}

#[tokio::test]
async fn approve_tool_grants_session_permission() {
    let em = CaptureEmitter::new();
    let resume = Arc::new(ResumeChannel::buffered(1));
    assert!(resume.send(ResumeRequest::approve_tool("")));
    let sess = Session::new().shared();

    let res = confirm_and_run(
        &new_gate(sess.clone(), em, resume),
        echo_command(),
        exec_done(),
    )
    .await;

    assert_eq!(res.unwrap(), "done");
    let perms = sess.read().unwrap().permissions.clone();
    assert!(perms.is_some());
    assert!(
        perms
            .unwrap()
            .allow
            .contains(&safety::SHELL_TOOL_NAME.to_string())
    );
}

/// Go's `TestGate_RechecksPolicyAfterWaitingForTheLock`: a grant made while
/// a gate was queued behind another prompt takes effect instead of being
/// asked about again. The gate is given time to reach the lock first.
#[tokio::test]
async fn rechecks_policy_after_waiting_for_the_lock() {
    let sess = Session::new().shared();
    let em = CaptureEmitter::new();
    let resume = resume();
    let g = Arc::new(new_gate(sess.clone(), em.clone(), resume.clone()));

    let held = resume
        .hold_confirmation_lock()
        .expect("confirmation lock free");
    let g2 = g.clone();
    let task = tokio::spawn(async move { confirm_and_run(&g2, echo_command(), exec_done()).await });

    // The queued gate must observe the escalation that lands while it waits.
    tokio::time::sleep(Duration::from_millis(20)).await;
    sess.write()
        .unwrap()
        .set_safety_policy(SafetyPolicy::Autonomous);
    drop(held);

    assert_eq!(finish(task).await.unwrap(), "done");
    assert!(em.confirmations().is_empty());
}

/// Go's `TestGate_RechecksPermissionsAfterWaitingForTheLock`: an "always
/// allow this tool" grant made while a gate was queued behind another prompt
/// is honoured instead of prompting again.
#[tokio::test]
async fn rechecks_permissions_after_waiting_for_the_lock() {
    let sess = Session::new().shared();
    let em = CaptureEmitter::new();
    let resume = resume();
    let g = Arc::new(new_gate(sess.clone(), em.clone(), resume.clone()));

    let held = resume
        .hold_confirmation_lock()
        .expect("confirmation lock free");
    let g2 = g.clone();
    let task = tokio::spawn(async move { confirm_and_run(&g2, echo_command(), exec_done()).await });

    tokio::time::sleep(Duration::from_millis(20)).await;
    sess.write()
        .unwrap()
        .append_permission_allow(safety::SHELL_TOOL_NAME);
    drop(held);

    assert_eq!(finish(task).await.unwrap(), "done");
    assert!(em.confirmations().is_empty());
}

#[tokio::test]
async fn execution_error_is_transformed() {
    let sess = session_with(SafetyPolicy::Autonomous);
    let em = CaptureEmitter::new();
    let hd = StubHookDispatcher::on(
        hooks::EVENT_TOOL_RESPONSE_TRANSFORM,
        hooks::HookResult {
            allowed: true,
            updated_tool_response: Some("redacted error".into()),
            ..empty_result()
        },
    );
    let mut g = new_gate(sess, em.clone(), resume());
    g.hooks = Some(hd.clone());

    let cause = Error::Other(anyhow::anyhow!("secret error"));
    let res = confirm_and_run(&g, echo_command(), exec_returns(Err(cause))).await;

    let (message, cause) = action_error(&res);
    assert_eq!(message, "redacted error");
    assert_eq!(cause, "secret error");
    let responses = em.responses();
    assert_eq!(responses.len(), 1);
    assert_eq!(responses[0].output, "redacted error");
    assert!(responses[0].is_error);
    assert!(
        hd.dispatched()
            .contains(&hooks::EVENT_POST_TOOL_USE.to_string())
    );
}

#[tokio::test]
async fn preserves_execution_cancellation() {
    let em = CaptureEmitter::new();

    let res = confirm_and_run(
        &new_gate(session_with(SafetyPolicy::Autonomous), em.clone(), resume()),
        echo_command(),
        exec_returns(Err(Error::Cancelled)),
    )
    .await;

    assert!(action_cause_is_cancelled(&res), "{res:?}");
    let responses = em.responses();
    assert_eq!(responses.len(), 1);
    assert!(responses[0].is_error);
}

#[tokio::test]
async fn shell_action_carries_shell_category() {
    let em = CaptureEmitter::new();
    let hd = StubHookDispatcher::new();
    let mut g = new_gate(session_with(SafetyPolicy::Autonomous), em.clone(), resume());
    g.hooks = Some(hd.clone());

    let res = confirm_and_run(&g, echo_command(), exec_done()).await;

    assert_eq!(res.unwrap(), "done");
    let last = hd
        .last_transform_input()
        .expect("a tool_response_transform dispatch");
    assert_eq!(last.tool_category, "shell");
}

#[tokio::test]
async fn post_tool_use_stop_aborts_expansion() {
    let em = CaptureEmitter::new();
    let hd = StubHookDispatcher::on(
        hooks::EVENT_POST_TOOL_USE,
        hooks::HookResult {
            allowed: false,
            message: "stop requested".into(),
            ..empty_result()
        },
    );
    let mut g = new_gate(session_with(SafetyPolicy::Autonomous), em.clone(), resume());
    g.hooks = Some(hd);

    let res = confirm_and_run(&g, echo_command(), exec_done()).await;

    match res {
        Err(Error::Other(e)) => {
            let stop = e.downcast_ref::<StopRunError>().expect("a StopRunError");
            assert_eq!(stop.message, "stop requested");
        }
        other => panic!("expected a StopRunError, got {other:?}"),
    }
}

#[tokio::test]
async fn exec_failure_propagates() {
    let em = CaptureEmitter::new();

    let res = confirm_and_run(
        &new_gate(session_with(SafetyPolicy::Autonomous), em.clone(), resume()),
        echo_command(),
        exec_returns(Err(Error::Other(anyhow::anyhow!("assert.AnError")))),
    )
    .await;

    let (message, cause) = action_error(&res);
    assert_eq!(message, "assert.AnError");
    assert_eq!(cause, "assert.AnError");
    let responses = em.responses();
    assert_eq!(responses.len(), 1);
    assert!(responses[0].is_error);
}

#[tokio::test]
async fn safe_command_is_allowed_under_balanced() {
    let em = CaptureEmitter::new();
    let safe_command = ConfirmedRun {
        tool_name: safety::SHELL_TOOL_NAME.into(),
        args: HashMap::from([("cmd".to_string(), json!("git status"))]),
        metadata: HashMap::new(),
    };

    let res = confirm_and_run(
        &new_gate(session_with(SafetyPolicy::Balanced), em.clone(), resume()),
        safe_command,
        exec_done(),
    )
    .await;

    assert_eq!(res.unwrap(), "done");
    assert!(
        em.confirmations().is_empty(),
        "balanced mode does not prompt for a read-only command"
    );
}

/// Go's `TestGate_HonoursSessionAllowRule`: the gate goes through the same
/// permission layers as a real tool call, so a session-scoped grant covers
/// the commands a skill embeds too.
#[tokio::test]
async fn honours_session_allow_rule() {
    let em = CaptureEmitter::new();
    let mut g = new_gate(Session::new().shared(), em.clone(), resume());
    g.permissions = session_allow_checker(safety::SHELL_TOOL_NAME);

    let res = confirm_and_run(&g, echo_command(), exec_done()).await;

    assert_eq!(res.unwrap(), "done");
    assert!(em.confirmations().is_empty());
}

// --- gate cases of the lane suites -----------------------------------------

/// Go `TestToolPhases_TransformReachesGate`.
#[tokio::test]
async fn transform_reaches_gate() {
    let cfg = ruagent_hooks::Config {
        tool_input_transform: match_all(vec![hook(B_REWRITE, &["cmd", "make build"])]),
        tool_guard: match_all(vec![hook(B_VERDICT, &["allow", "fine"])]),
        ..Default::default()
    };
    let (hd, rec) = new_phase_hooks(&cfg);
    let mut g = new_gate(
        session_with(SafetyPolicy::Autonomous),
        CaptureEmitter::new(),
        resume(),
    );
    g.hooks = Some(hd);

    let (exec, captured) = exec_capturing("built");
    let out = confirm_and_run(&g, echo_command(), exec).await;

    assert_eq!(out.unwrap(), "built");
    let executed = captured.lock().unwrap().clone().unwrap();
    assert_eq!(
        executed.args["cmd"], "make build",
        "gate must execute the transformed command"
    );
    assert_eq!(executed.metadata, echo_command().metadata);
    assert_eq!(rec.cmds(hooks::EVENT_TOOL_GUARD), vec!["make build"]);
}

/// Go `TestGate_ParentCancelDuringGuardIsCanceled`.
#[tokio::test]
async fn parent_cancel_during_guard_is_canceled() {
    let cfg = ruagent_hooks::Config {
        tool_guard: match_all(vec![hook(B_WAIT, &[])]),
        ..Default::default()
    };
    let (hd, started) = new_wait_hooks(&cfg);
    let em = CaptureEmitter::new();
    let mut g = new_gate(session_with(SafetyPolicy::Autonomous), em.clone(), resume());
    g.hooks = Some(hd.clone());
    let (ctx, watcher) = cancel_when_started(started);

    let (exec, captured) = exec_capturing("");
    let res = g.confirm_and_run(&ctx, echo_command(), exec).await;
    watcher.abort();

    assert!(matches!(res, Err(Error::Cancelled)), "{res:?}");
    assert!(captured.lock().unwrap().is_none());
    assert!(em.hook_blocks().is_empty());
    assert!(
        em.responses().is_empty(),
        "an unprompted cancellation has no synthetic call lifecycle"
    );
    assert_eq!(
        last_approval(&hd.stub),
        ApprovalRecord {
            decision: "canceled".into(),
            source: APPROVAL_SOURCE_CONTEXT_CANCELED.into()
        }
    );
}
