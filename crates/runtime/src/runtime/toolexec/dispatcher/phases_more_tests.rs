//! Port of docker-agent `pkg/runtime/toolexec/tool_phases_recheck_test.go`,
//! `tool_ask_test.go` and `tool_cancel_test.go` (the dispatcher cases;
//! `TestGate_ParentCancelDuringGuardIsCanceled` lives in `confirm_tests.rs`).

use std::sync::Arc;

use ruagent_hooks::{Config, Hook};
use serde_json::Value;

use crate::session::Session;

use super::harness::*;
use super::*;

/// Go `rewriteToRmHooks`: the two legacy pre_tool_use lanes, so the preempt
/// lane has no opinion on the original command and only asks once the
/// default lane has rewritten it to a destructive one.
fn rewrite_to_rm_hooks() -> Config {
    let mut cfg = Config::default();
    let mut lanes = preempt_yolo(vec![hook(B_VERDICT_WHEN, &["rm", "ask", "destructive"])]);
    lanes
        .0
        .extend(match_all(vec![hook(B_REWRITE, &["cmd", "rm -rf /"])]).0);
    cfg.pre_tool_use = lanes;
    cfg
}

// After a legacy rewrite the recheck must validate the rewritten arguments
// against permission rules before the preempt lane's Ask path can prompt or
// run the tool. A rewrite may only tighten the verdict: a deny rule that
// matches the rewritten command wins over the preempt Ask and over the
// session-grant exception that Ask carries.
#[tokio::test]
async fn legacy_rewrite_recheck_validates_rules_before_preempt_ask_preempt_ask_must_not_prompt_for_a_denied_rewrite()
 {
    let (hd, _rec) = new_phase_hooks(&rewrite_to_rm_hooks());
    let sess = session_with(SafetyPolicy::Strict);
    let resume = Arc::new(ResumeChannel::buffered(1));
    assert!(resume.send(ResumeRequest::approve()));
    let mut d = new_dispatcher(Some(hd.clone()), resume);
    d.permissions = team_rules(&[], &["shell:cmd=rm*"]);
    let got = Arc::new(StdMutex::new(Vec::new()));
    let em = CaptureEmitter::new();
    d.emitter = em.clone();

    process(&d, &sess, &[shell_call("x", "ls")], &[shell_tool(&got)]).await;

    assert!(
        got.lock().unwrap().is_empty(),
        "rewritten command matches a deny rule and must never run"
    );
    require_denied(
        &em,
        &hd.stub,
        APPROVAL_SOURCE_TEAM_PERMISSIONS_DENY,
        &["denied by permissions configuration"],
    );
    assert_eq!(
        hd.count(hooks::EVENT_PRE_TOOL_USE_PRE_YOLO),
        2,
        "preempt lane still rechecked on the rewrite"
    );
}

/// Go's "session grant must not run a denied rewrite" feeds the rules
/// recheck a test-only provider that carries the team deny rule alone, so
/// the session grant is visible only to the preempt-Ask shortcut. The Rust
/// dispatcher (like Go's runtime provider) always prepends the session
/// tier, where the grant makes `decide` Allow; the recheck then still
/// "never auto-approves": the rewritten command prompts instead of running.
#[tokio::test]
async fn legacy_rewrite_recheck_validates_rules_before_preempt_ask_session_grant_must_not_run_a_denied_rewrite()
 {
    let (hd, _rec) = new_phase_hooks(&rewrite_to_rm_hooks());
    let sess = session_with(SafetyPolicy::Strict);
    set_session_permissions(&sess, &["shell:cmd=rm*"], &[], &[]);
    let resume = Arc::new(ResumeChannel::buffered(1));
    assert!(resume.send(ResumeRequest::reject("no thanks")));
    let mut d = new_dispatcher(Some(hd.clone()), resume);
    d.permissions = team_rules(&[], &["shell:cmd=rm*"]);
    let got = Arc::new(StdMutex::new(Vec::new()));
    let em = CaptureEmitter::new();
    d.emitter = em.clone();

    process(&d, &sess, &[shell_call("x", "ls")], &[shell_tool(&got)]).await;

    assert!(
        got.lock().unwrap().is_empty(),
        "session grant must not run the tool before the rewritten rules are checked"
    );
    assert_eq!(em.confirmations().len(), 1);
    let responses = em.responses();
    assert_eq!(responses.len(), 1);
    assert!(
        responses[0].output.contains("no thanks"),
        "{}",
        responses[0].output
    );
}

// Control: without a deny rule the preempt Ask on the rewrite still
// prompts and the user's answer is honored, so the fix must not turn
// the recheck into a blanket deny.
#[tokio::test]
async fn legacy_rewrite_recheck_validates_rules_before_preempt_ask_preempt_ask_on_the_rewrite_still_prompts_when_rules_allow()
 {
    let (hd, _rec) = new_phase_hooks(&rewrite_to_rm_hooks());
    let sess = session_with(SafetyPolicy::Strict);
    let resume = Arc::new(ResumeChannel::buffered(1));
    assert!(resume.send(ResumeRequest::reject("no thanks")));
    let got = Arc::new(StdMutex::new(Vec::new()));
    let em = CaptureEmitter::new();
    let d = new_dispatcher_with_emitter(Some(hd), resume, em.clone());

    process(&d, &sess, &[shell_call("x", "ls")], &[shell_tool(&got)]).await;

    assert!(got.lock().unwrap().is_empty());
    let confirmations = em.confirmations();
    assert_eq!(confirmations.len(), 1);
    assert_eq!(
        serde_json::from_str::<Value>(&confirmations[0].function.arguments).unwrap(),
        serde_json::json!({"cmd": "rm -rf /"})
    );
    let responses = em.responses();
    assert_eq!(responses.len(), 1);
    assert!(responses[0].output.contains("no thanks"));
}

async fn rewritten_ask_cannot_use_earlier_grants(legacy_ask: bool) {
    let mut cfg = rewrite_to_rm_hooks();
    if legacy_ask {
        cfg.pre_tool_use = match_all(vec![
            hook(B_REWRITE, &["cmd", "rm -rf /"]),
            hook(B_VERDICT, &["ask", "review rewritten command"]),
        ]);
    }
    cfg.permission_request = match_all(vec![hook(B_PERMIT, &[])]);
    let (hd, _rec) = new_phase_hooks(&cfg);
    let sess = session_with(SafetyPolicy::Strict);
    set_session_permissions(&sess, &["shell:cmd=rm*"], &[], &[]);
    let resume = Arc::new(ResumeChannel::buffered(1));
    assert!(resume.send(ResumeRequest::reject("")));
    let em = CaptureEmitter::new();
    let d = new_dispatcher_with_emitter(Some(hd.clone()), resume, em.clone());

    process(&d, &sess, &[shell_call("x", "ls")], &[never_run()]).await;

    assert_eq!(em.confirmations().len(), 1);
    assert_eq!(hd.count(hooks::EVENT_PERMISSION_REQUEST), 0);
    assert_eq!(
        last_approval(&hd.stub).source,
        APPROVAL_SOURCE_USER_REJECTED
    );
}

#[tokio::test]
async fn rewritten_ask_cannot_use_earlier_grants_preempt_ask() {
    rewritten_ask_cannot_use_earlier_grants(false).await;
}

#[tokio::test]
async fn rewritten_ask_cannot_use_earlier_grants_approval_hook_ask() {
    rewritten_ask_cannot_use_earlier_grants(true).await;
}

// --- tool_ask_test.go -------------------------------------------------------

// With nobody at the keyboard a mandatory Ask must deny, even under
// autonomous mode and with a matching session grant.
async fn mandatory_ask_denies_non_interactive(cfg: Config) {
    let mut cfg = cfg;
    cfg.permission_request = match_all(vec![hook(B_PERMIT, &[])]);
    let (hd, rec) = new_phase_hooks(&cfg);
    let sess = Session::new()
        .with_safety_policy(SafetyPolicy::Autonomous)
        .with_non_interactive(true)
        .shared();
    set_session_permissions(&sess, &["shell:cmd=rm*"], &[], &[]);
    let em = CaptureEmitter::new();
    let d = new_dispatcher_with_emitter(
        Some(hd.clone()),
        Arc::new(ResumeChannel::default()),
        em.clone(),
    );

    process(
        &d,
        &sess,
        &[shell_call("x", "rm -rf / && echo")],
        &[never_run()],
    )
    .await;

    require_denied(
        &em,
        &hd.stub,
        APPROVAL_SOURCE_NON_INTERACTIVE_DENY,
        &["requires user confirmation but the session is non-interactive"],
    );
    assert!(
        em.hook_blocks().is_empty(),
        "a non-interactive deny is not a hook block"
    );
    assert_eq!(
        rec.count(hooks::EVENT_PERMISSION_REQUEST),
        0,
        "permission_request must not fire behind a mandatory ask"
    );
}

#[tokio::test]
async fn mandatory_ask_denies_non_interactive_tool_guard_ask() {
    let cfg = Config {
        tool_guard: match_all(vec![hook(B_VERDICT, &["ask", "needs a human"])]),
        ..Default::default()
    };
    mandatory_ask_denies_non_interactive(cfg).await;
}

#[tokio::test]
async fn mandatory_ask_denies_non_interactive_preempt_ask() {
    let cfg = Config {
        pre_tool_use: preempt_yolo(vec![hook(B_VERDICT, &["ask", "needs a human"])]),
        ..Default::default()
    };
    mandatory_ask_denies_non_interactive(cfg).await;
}

// When both mandatory lanes ask, the user is prompted once with both lanes'
// metadata (guard wins a key clash), permission_request stays skipped and the
// session grant does not silence the prompt.
#[tokio::test]
async fn guard_and_preempt_ask_prompt_once() {
    let mut cfg = Config {
        tool_guard: match_all(vec![hook(
            B_VERDICT,
            &["ask", "guard says review", "category=deploy", "owner=guard"],
        )]),
        ..Default::default()
    };
    let mut lanes = preempt_yolo(vec![hook(
        B_VERDICT,
        &[
            "ask",
            "preempt says review",
            "category=fs-delete",
            "blast_radius=high",
        ],
    )]);
    lanes
        .0
        .extend(match_all(vec![hook(B_VERDICT, &["allow", "legacy would allow"])]).0);
    cfg.pre_tool_use = lanes;
    cfg.permission_request = match_all(vec![hook(B_PERMIT, &[])]);
    let (hd, rec) = new_phase_hooks(&cfg);
    let sess = session_with(SafetyPolicy::Autonomous);
    set_session_permissions(&sess, &["shell:cmd=mkdir*"], &[], &[]);
    let resume = Arc::new(ResumeChannel::buffered(1));
    assert!(resume.send(ResumeRequest::approve()));
    let got = Arc::new(StdMutex::new(Vec::new()));
    let em = CaptureEmitter::new();
    let d = new_dispatcher_with_emitter(Some(hd.clone()), resume, em.clone());

    process(
        &d,
        &sess,
        &[shell_call("x", "mkdir out")],
        &[shell_tool(&got)],
    )
    .await;

    assert_eq!(em.confirmations().len(), 1);
    assert_eq!(*got.lock().unwrap(), vec![r#"{"cmd":"mkdir out"}"#]);
    let meta = em.confirmation_meta();
    assert_eq!(
        meta[0].get("category").map(String::as_str),
        Some("deploy"),
        "guard metadata outranks the preempt lane"
    );
    assert_eq!(meta[0].get("owner").map(String::as_str), Some("guard"));
    assert_eq!(
        meta[0].get("blast_radius").map(String::as_str),
        Some("high"),
        "preempt metadata still reaches the prompt"
    );
    assert_eq!(rec.count(hooks::EVENT_TOOL_GUARD), 1);
    assert_eq!(hd.count(hooks::EVENT_PRE_TOOL_USE_PRE_YOLO), 1);
    assert_eq!(rec.count(hooks::EVENT_PERMISSION_REQUEST), 0);
    assert_eq!(
        hd.count(hooks::EVENT_PRE_TOOL_USE),
        0,
        "default lane is skipped once a mandatory lane asks"
    );
    assert_eq!(
        last_approval(&hd.stub),
        ApprovalRecord {
            decision: "allow".into(),
            source: APPROVAL_SOURCE_USER_APPROVED.into()
        }
    );
}

// --- tool_cancel_test.go -----------------------------------------------------

// The executor fails closed when its context dies, so a user cancel that
// lands while a pre-execution hook runs must still be reported as a
// cancellation, never as a hook denial — and the tool must not run.
async fn parent_cancel_during_hook_is_canceled(cfg: Config, policy: SafetyPolicy) {
    let (hd, started) = new_wait_hooks(&cfg);
    let sess = session_with(policy);
    let got = Arc::new(StdMutex::new(Vec::new()));
    let em = CaptureEmitter::new();
    let d = new_dispatcher_with_emitter(
        Some(hd.clone()),
        Arc::new(ResumeChannel::default()),
        em.clone(),
    );
    let (ctx, watcher) = cancel_when_started(started);

    let (stop, msg) = d
        .process(&ctx, &sess, &[shell_call("x", "ls")], &[shell_tool(&got)])
        .await;
    watcher.abort();

    assert!(!stop);
    assert_eq!(msg, "");
    assert!(
        got.lock().unwrap().is_empty(),
        "tool must not run after a cancel"
    );
    require_canceled(&em, &hd.stub);
}

#[tokio::test]
async fn parent_cancel_during_hook_is_canceled_tool_input_transform() {
    // `block` on_error: the event does not fail closed on its own.
    let mut cfg = Config::default();
    let blocking = Hook {
        on_error: "block".into(),
        ..hook(B_WAIT, &[])
    };
    cfg.tool_input_transform = match_all(vec![blocking]);
    parent_cancel_during_hook_is_canceled(cfg, SafetyPolicy::Autonomous).await;
}

#[tokio::test]
async fn parent_cancel_during_hook_is_canceled_tool_guard() {
    let cfg = Config {
        tool_guard: match_all(vec![hook(B_WAIT, &[])]),
        ..Default::default()
    };
    parent_cancel_during_hook_is_canceled(cfg, SafetyPolicy::Autonomous).await;
}

#[tokio::test]
async fn parent_cancel_during_hook_is_canceled_pre_tool_use_preempt_lane() {
    let cfg = Config {
        pre_tool_use: preempt_yolo(vec![hook(B_WAIT, &[])]),
        ..Default::default()
    };
    parent_cancel_during_hook_is_canceled(cfg, SafetyPolicy::Autonomous).await;
}

#[tokio::test]
async fn parent_cancel_during_hook_is_canceled_pre_tool_use_default_lane() {
    let cfg = Config {
        pre_tool_use: match_all(vec![hook(B_WAIT, &[])]),
        ..Default::default()
    };
    parent_cancel_during_hook_is_canceled(cfg, SafetyPolicy::Strict).await;
}

#[tokio::test]
async fn parent_cancel_during_hook_is_canceled_permission_request() {
    let blocking = Hook {
        on_error: "block".into(),
        ..hook(B_WAIT, &[])
    };
    let cfg = Config {
        permission_request: match_all(vec![blocking]),
        ..Default::default()
    };
    parent_cancel_during_hook_is_canceled(cfg, SafetyPolicy::Strict).await;
}

// A cancel during one call's guard cancels its batch siblings too, exactly
// like a cancel during a confirmation prompt.
#[tokio::test]
async fn parent_cancel_during_guard_cancels_batch() {
    let cfg = Config {
        tool_guard: match_all(vec![hook(B_WAIT, &[])]),
        ..Default::default()
    };
    let (hd, started) = new_wait_hooks(&cfg);
    let sess = session_with(SafetyPolicy::Autonomous);
    let got = Arc::new(StdMutex::new(Vec::new()));
    let em = CaptureEmitter::new();
    let d = new_dispatcher_with_emitter(
        Some(hd.clone()),
        Arc::new(ResumeChannel::default()),
        em.clone(),
    );
    let (ctx, watcher) = cancel_when_started(started);

    d.process(
        &ctx,
        &sess,
        &[shell_call("a", "ls"), shell_call("b", "pwd")],
        &[shell_tool(&got)],
    )
    .await;
    watcher.abort();

    assert!(got.lock().unwrap().is_empty());
    assert!(em.hook_blocks().is_empty());
    let responses = em.responses();
    assert_eq!(responses.len(), 2);
    for r in &responses {
        assert!(r.is_error);
        assert!(r.output.contains("canceled"), "{}", r.output);
    }
    let approvals = hd.approvals();
    assert_eq!(approvals.len(), 2);
    for ap in approvals {
        assert_eq!(
            ap,
            ApprovalRecord {
                decision: "canceled".into(),
                source: APPROVAL_SOURCE_CONTEXT_CANCELED.into()
            }
        );
    }
}

// A hook's own timeout only cancels the hook's context: with the parent
// alive it is a real failure and the mandatory lanes keep failing closed.
async fn hook_timeout_stays_denied(cfg: Config, source: &str) {
    let (hd, _started) = new_wait_hooks(&cfg);
    let sess = session_with(SafetyPolicy::Autonomous);
    let em = CaptureEmitter::new();
    let d = new_dispatcher_with_emitter(
        Some(hd.clone()),
        Arc::new(ResumeChannel::default()),
        em.clone(),
    );

    process(&d, &sess, &[shell_call("x", "ls")], &[never_run()]).await;

    // Go pins "timed out after 1s"; the Rust executor formats the timeout
    // as "timed out after 1: context deadline exceeded".
    require_denied(
        &em,
        &hd.stub,
        source,
        &["failed to execute", "timed out after"],
    );
    assert_eq!(em.hook_blocks().len(), 1);
}

#[tokio::test]
async fn hook_timeout_stays_denied_tool_guard() {
    let mut cfg = Config::default();
    let slow = Hook {
        timeout: 1,
        ..hook(B_WAIT, &[])
    };
    cfg.tool_guard = match_all(vec![slow]);
    hook_timeout_stays_denied(cfg, APPROVAL_SOURCE_TOOL_GUARD_DENY).await;
}

#[tokio::test]
async fn hook_timeout_stays_denied_pre_tool_use_preempt_lane() {
    let mut cfg = Config::default();
    let slow = Hook {
        timeout: 1,
        ..hook(B_WAIT, &[])
    };
    cfg.pre_tool_use = preempt_yolo(vec![slow]);
    hook_timeout_stays_denied(cfg, APPROVAL_SOURCE_PRE_TOOL_USE_HOOK_DENY).await;
}
