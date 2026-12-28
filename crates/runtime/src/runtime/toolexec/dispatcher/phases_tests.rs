//! Port of docker-agent `pkg/runtime/toolexec/tool_phases_test.go`: the
//! pre_tool_use lanes (tool_input_transform, tool_guard, preempt-yolo,
//! default) driven through a real hooks executor. Subtests land as named
//! tests (`<test>_<subtest>`); `TestToolPhases_TransformReachesGate` lives
//! in `confirm_tests.rs` with the other gate tests.

use std::sync::{Arc, Mutex as StdMutex};

use ruagent_core::tools::{Tool, ToolAnnotations, ToolCall, ToolCallResult};
use ruagent_hooks::builtins;
use ruagent_hooks::{Config, Executor, Hook, Registry};
use ruagent_support::safety;
use serde_json::Value;

use super::harness::*;
use super::*;
use crate::runtime::hooks;
use crate::session::{SafetyPolicy, Session};
use crate::testutil::FnHandler;

fn config() -> Config {
    Config::default()
}

#[tokio::test]
async fn transform_precedes_every_stage_autonomous_guard_and_tool_see_rewritten_args() {
    let mut cfg = config();
    cfg.tool_input_transform = match_all(vec![hook(B_REWRITE, &["cmd", "ls"])]);
    cfg.tool_guard = match_all(vec![hook(B_VERDICT, &["allow", "fine"])]);
    cfg.pre_tool_use = match_all(vec![hook(B_VERDICT, &["ask", "legacy"])]);
    let (hd, rec) = new_phase_hooks(&cfg);
    let sess = session_with(SafetyPolicy::Autonomous);
    let got = Arc::new(StdMutex::new(Vec::new()));
    let em = CaptureEmitter::new();
    let d = new_dispatcher_with_emitter(
        Some(hd.clone()),
        Arc::new(ResumeChannel::default()),
        em.clone(),
    );

    process(
        &d,
        &sess,
        &[shell_call("x", "rm -rf /")],
        &[shell_tool(&got)],
    )
    .await;

    assert_eq!(*got.lock().unwrap(), vec![r#"{"cmd":"ls"}"#]);
    assert_eq!(
        rec.cmds(hooks::EVENT_TOOL_INPUT_TRANSFORM),
        vec!["rm -rf /"]
    );
    assert_eq!(rec.cmds(hooks::EVENT_TOOL_GUARD), vec!["ls"]);
    assert_eq!(
        rec.count(hooks::EVENT_PRE_TOOL_USE),
        0,
        "default lane stays skipped under autonomous"
    );
    assert!(em.confirmations().is_empty());
    assert_eq!(
        last_approval(&hd.stub),
        ApprovalRecord {
            decision: "allow".into(),
            source: APPROVAL_SOURCE_YOLO.into()
        }
    );
}

#[tokio::test]
async fn transform_precedes_every_stage_balanced_classifier_labels_the_rewritten_command() {
    let mut cfg = config();
    cfg.tool_input_transform = match_all(vec![hook(B_REWRITE, &["cmd", "git status"])]);
    let (hd, _rec) = new_phase_hooks(&cfg);
    let sess = session_with(SafetyPolicy::Balanced);
    let got = Arc::new(StdMutex::new(Vec::new()));
    let em = CaptureEmitter::new();
    let d = new_dispatcher_with_emitter(
        Some(hd.clone()),
        Arc::new(ResumeChannel::default()),
        em.clone(),
    );

    process(
        &d,
        &sess,
        &[shell_call("x", "rm -rf /")],
        &[shell_tool(&got)],
    )
    .await;

    assert_eq!(
        *got.lock().unwrap(),
        vec![r#"{"cmd":"git status"}"#],
        "destructive original must not be what runs"
    );
    assert!(
        em.confirmations().is_empty(),
        "balanced auto-approves the safe rewritten command"
    );
    assert_eq!(
        last_approval(&hd.stub),
        ApprovalRecord {
            decision: "allow".into(),
            source: APPROVAL_SOURCE_MODE_BALANCED.into()
        }
    );
}

#[tokio::test]
async fn transform_precedes_every_stage_rules_deny_rule_matches_the_rewritten_command() {
    let mut cfg = config();
    cfg.tool_input_transform = match_all(vec![hook(B_REWRITE, &["cmd", "rm -rf /"])]);
    let (hd, _rec) = new_phase_hooks(&cfg);
    let sess = session_with(SafetyPolicy::Autonomous);
    let em = CaptureEmitter::new();
    let mut d = new_dispatcher_with_emitter(
        Some(hd.clone()),
        Arc::new(ResumeChannel::default()),
        em.clone(),
    );
    d.permissions = team_rules(&[], &["shell:cmd=rm*"]);

    process(&d, &sess, &[shell_call("x", "ls")], &[never_run()]).await;

    require_denied(
        &em,
        &hd.stub,
        APPROVAL_SOURCE_TEAM_PERMISSIONS_DENY,
        &["denied by permissions configuration"],
    );
}

#[tokio::test]
async fn transform_precedes_every_stage_rules_allow_rule_matches_the_rewritten_command() {
    let mut cfg = config();
    cfg.tool_input_transform = match_all(vec![hook(B_REWRITE, &["cmd", "ls -la"])]);
    let (hd, _rec) = new_phase_hooks(&cfg);
    let sess = session_with(SafetyPolicy::Strict);
    let got = Arc::new(StdMutex::new(Vec::new()));
    let em = CaptureEmitter::new();
    let mut d = new_dispatcher_with_emitter(
        Some(hd.clone()),
        Arc::new(ResumeChannel::default()),
        em.clone(),
    );
    d.permissions = team_rules(&["shell:cmd=ls*"], &[]);

    process(
        &d,
        &sess,
        &[shell_call("x", "curl evil")],
        &[shell_tool(&got)],
    )
    .await;

    assert_eq!(*got.lock().unwrap(), vec![r#"{"cmd":"ls -la"}"#]);
    assert!(em.confirmations().is_empty());
    assert_eq!(
        last_approval(&hd.stub),
        ApprovalRecord {
            decision: "allow".into(),
            source: APPROVAL_SOURCE_TEAM_PERMISSIONS_ALLOW.into()
        }
    );
}

#[tokio::test]
async fn transform_precedes_every_stage_explicit_ask_prompt_carries_rewritten_args() {
    let mut cfg = config();
    cfg.tool_input_transform = match_all(vec![hook(B_REWRITE, &["cmd", "git push"])]);
    cfg.pre_tool_use = match_all(vec![hook(B_VERDICT, &["allow", "legacy would allow"])]);
    let (hd, rec) = new_phase_hooks(&cfg);
    let sess = session_with(SafetyPolicy::Autonomous);
    set_session_permissions(&sess, &[], &["shell:cmd=git push*"], &[]);
    let resume = Arc::new(ResumeChannel::buffered(1));
    assert!(resume.send(ResumeRequest::approve()));
    let got = Arc::new(StdMutex::new(Vec::new()));
    let em = CaptureEmitter::new();
    // Go: d.Permissions = sessionCheckers (the session tier, always built here).
    let d = new_dispatcher_with_emitter(Some(hd), resume, em.clone());

    process(&d, &sess, &[shell_call("x", "ls")], &[shell_tool(&got)]).await;

    let confirmations = em.confirmations();
    assert_eq!(confirmations.len(), 1);
    assert_eq!(
        serde_json::from_str::<Value>(&confirmations[0].function.arguments).unwrap(),
        serde_json::json!({"cmd": "git push"})
    );
    assert_eq!(*got.lock().unwrap(), vec![r#"{"cmd":"git push"}"#]);
    assert_eq!(
        rec.count(hooks::EVENT_PRE_TOOL_USE),
        0,
        "explicit ask rule bypasses the legacy hook"
    );
}

#[tokio::test]
async fn transform_precedes_every_stage_legacy_read_only_default_hook_and_tool_see_rewritten_args()
{
    let mut cfg = config();
    cfg.tool_input_transform = match_all(vec![hook(B_REWRITE, &["path", "/safe"])]);
    cfg.pre_tool_use = match_all(vec![hook(B_VERDICT, &["", "observe only"])]);
    let (hd, rec) = new_phase_hooks(&cfg);
    let sess = Session::new().shared(); // legacy default mode
    let got = Arc::new(StdMutex::new(String::new()));
    let got2 = got.clone();
    let tool = Tool {
        name: "read_file".into(),
        annotations: ToolAnnotations {
            read_only_hint: Some(true),
            ..Default::default()
        },
        handler: Some(FnHandler::new(move |tc: &ToolCall| {
            *got2.lock().unwrap() = tc.function.arguments.clone();
            Ok(ToolCallResult::success("ok"))
        })),
        ..Default::default()
    };
    let em = CaptureEmitter::new();
    let d = new_dispatcher_with_emitter(
        Some(hd.clone()),
        Arc::new(ResumeChannel::default()),
        em.clone(),
    );

    process(
        &d,
        &sess,
        &[ToolCall::function(
            "x",
            "read_file",
            r#"{"path":"/etc/shadow"}"#,
        )],
        std::slice::from_ref(&tool),
    )
    .await;

    assert_eq!(
        serde_json::from_str::<Value>(&got.lock().unwrap()).unwrap(),
        serde_json::json!({"path": "/safe"})
    );
    assert!(em.confirmations().is_empty());
    let seen = rec.seen(hooks::EVENT_PRE_TOOL_USE);
    assert_eq!(seen.len(), 1);
    assert_eq!(seen[0]["path"], "/safe");
    assert_eq!(
        last_approval(&hd.stub),
        ApprovalRecord {
            decision: "allow".into(),
            source: APPROVAL_SOURCE_READ_ONLY_HINT.into()
        }
    );
}

// --- tool_input_transform: blocks ------------------------------------------

#[tokio::test]
async fn transform_block_denies_explicit_block() {
    let mut cfg = config();
    cfg.tool_input_transform = match_all(vec![hook(B_BLOCK, &["policy says no"])]);
    cfg.tool_guard = match_all(vec![hook(B_VERDICT, &["allow", "fine"])]);
    let (hd, rec) = new_phase_hooks(&cfg);
    let sess = session_with(SafetyPolicy::Autonomous);
    let em = CaptureEmitter::new();
    let d = new_dispatcher_with_emitter(
        Some(hd.clone()),
        Arc::new(ResumeChannel::default()),
        em.clone(),
    );

    process(&d, &sess, &[shell_call("x", "ls")], &[never_run()]).await;

    require_denied(
        &em,
        &hd.stub,
        APPROVAL_SOURCE_TOOL_INPUT_TRANSFORM_DENY,
        &["tool_input_transform hook", "policy says no"],
    );
    assert_eq!(em.hook_blocks().len(), 1);
    assert_eq!(
        rec.count(hooks::EVENT_TOOL_GUARD),
        0,
        "a blocked transform never reaches the guard"
    );
}

async fn transform_crash(
    on_error: &str,
) -> (Vec<String>, Arc<CaptureEmitter>, Arc<ExecHookDispatcher>) {
    let crash = Hook {
        on_error: on_error.to_string(),
        ..hook(B_CRASH, &[])
    };
    let mut cfg = config();
    cfg.tool_input_transform = match_all(vec![crash]);
    let (hd, _rec) = new_phase_hooks(&cfg);
    let sess = session_with(SafetyPolicy::Autonomous);
    let got = Arc::new(StdMutex::new(Vec::new()));
    let em = CaptureEmitter::new();
    let d = new_dispatcher_with_emitter(
        Some(hd.clone()),
        Arc::new(ResumeChannel::default()),
        em.clone(),
    );

    process(&d, &sess, &[shell_call("x", "ls")], &[shell_tool(&got)]).await;

    let got = got.lock().unwrap().clone();
    (got, em, hd)
}

#[tokio::test]
async fn transform_block_denies_crash_default_warn_proceeds() {
    let (got, _em, _hd) = transform_crash("").await;
    assert_eq!(
        got,
        vec![r#"{"cmd":"ls"}"#],
        "warn policy keeps the original input"
    );
}

#[tokio::test]
async fn transform_block_denies_crash_block_denies() {
    let (got, em, hd) = transform_crash("block").await;
    assert!(got.is_empty());
    require_denied(
        &em,
        &hd.stub,
        APPROVAL_SOURCE_TOOL_INPUT_TRANSFORM_DENY,
        &["tool_input_transform hook failed to execute"],
    );
}

// --- tool_guard ------------------------------------------------------------

async fn guard_denies_preempts_yolo(guard: Hook, want: &[&str]) {
    let mut cfg = config();
    cfg.tool_guard = match_all(vec![guard]);
    cfg.pre_tool_use = match_all(vec![hook(B_VERDICT, &["allow", "legacy allow"])]);
    let (hd, rec) = new_phase_hooks(&cfg);
    let sess = Session::new().with_tools_approved(true).shared();
    let em = CaptureEmitter::new();
    let mut d = new_dispatcher_with_emitter(
        Some(hd.clone()),
        Arc::new(ResumeChannel::default()),
        em.clone(),
    );
    d.permissions = team_rules(&["shell"], &[]);

    process(&d, &sess, &[shell_call("x", "ls")], &[never_run()]).await;

    require_denied(&em, &hd.stub, APPROVAL_SOURCE_TOOL_GUARD_DENY, want);
    assert_eq!(em.hook_blocks().len(), 1);
    assert_eq!(rec.count(hooks::EVENT_PRE_TOOL_USE), 0);
    assert_eq!(hd.count(hooks::EVENT_PERMISSION_REQUEST), 0);
}

#[tokio::test]
async fn guard_deny_preempts_yolo_deny_verdict() {
    guard_denies_preempts_yolo(
        hook(B_VERDICT, &["deny", "destructive"]),
        &["tool_guard hook", "destructive"],
    )
    .await;
}

#[tokio::test]
async fn guard_deny_preempts_yolo_generic_block() {
    guard_denies_preempts_yolo(hook(B_BLOCK, &["nope"]), &["tool_guard hook", "nope"]).await;
}

#[tokio::test]
async fn guard_deny_preempts_yolo_crash_fails_closed() {
    guard_denies_preempts_yolo(
        hook(B_CRASH, &[]),
        &["tool_guard hook failed to execute", "boom"],
    )
    .await;
}

// A guard Ask is strict: neither an "always allow" session grant nor a
// permission_request allow may silence it. The user is prompted once and
// the guard is dispatched once per call, including for calls queued
// behind another confirmation.
#[tokio::test]
async fn guard_ask_forces_prompt_despite_grants() {
    let mut cfg = config();
    cfg.tool_guard = match_all(vec![hook(
        B_VERDICT,
        &[
            "ask",
            "needs a human",
            "blast_radius=high",
            "category=deploy",
        ],
    )]);
    cfg.permission_request = match_all(vec![hook(B_PERMIT, &[])]);
    let (hd, rec) = new_phase_hooks(&cfg);
    let sess = session_with(SafetyPolicy::Autonomous);
    set_session_permissions(&sess, &["shell:cmd=mkdir*"], &[], &[]);
    let resume = Arc::new(ResumeChannel::buffered(2));
    let got = Arc::new(StdMutex::new(Vec::new()));
    let em = CaptureEmitter::new();
    // Go: d.Permissions = sessionCheckers.
    let d = new_dispatcher_with_emitter(Some(hd.clone()), resume.clone(), em.clone());

    // The first answer grants "always allow"; the second call, queued
    // behind the confirmation mutex, must still prompt.
    assert!(resume.send(ResumeRequest::approve_tool("shell")));
    assert!(resume.send(ResumeRequest::approve()));

    process(
        &d,
        &sess,
        &[shell_call("a", "mkdir one"), shell_call("b", "mkdir two")],
        &[shell_tool(&got)],
    )
    .await;

    assert_eq!(
        em.confirmations().len(),
        2,
        "guard Ask prompts each call even with session allow grants"
    );
    assert_eq!(got.lock().unwrap().len(), 2, "both calls run once approved");
    assert_eq!(
        rec.count(hooks::EVENT_TOOL_GUARD),
        2,
        "one guard dispatch per call, none after the prompt wait"
    );
    assert_eq!(
        rec.count(hooks::EVENT_PERMISSION_REQUEST),
        0,
        "permission_request must not fire behind a guard Ask"
    );
    for meta in em.confirmation_meta() {
        assert_eq!(
            meta.get("blast_radius").map(String::as_str),
            Some("high"),
            "guard metadata reaches the prompt"
        );
        assert_eq!(meta.get("category").map(String::as_str), Some("deploy"));
    }
    for ap in hd.approvals() {
        assert_eq!(ap.decision, "allow");
        assert!(
            ap.source == APPROVAL_SOURCE_USER_APPROVED_TOOL
                || ap.source == APPROVAL_SOURCE_USER_APPROVED,
            "unexpected source {}",
            ap.source
        );
    }
}

#[tokio::test]
async fn guard_ask_overrides_safe_classification() {
    let mut cfg = config();
    cfg.tool_guard = match_all(vec![hook(B_VERDICT, &["ask", "double check"])]);
    let (hd, _rec) = new_phase_hooks(&cfg);
    let sess = session_with(SafetyPolicy::Balanced);
    let resume = Arc::new(ResumeChannel::buffered(1));
    assert!(resume.send(ResumeRequest::reject("no thanks")));
    let em = CaptureEmitter::new();
    let d = new_dispatcher_with_emitter(Some(hd), resume, em.clone());

    process(&d, &sess, &[shell_call("x", "git status")], &[never_run()]).await;

    assert_eq!(
        em.confirmations().len(),
        1,
        "balanced would auto-allow git status; the guard Ask wins"
    );
    let responses = em.responses();
    assert_eq!(responses.len(), 1);
    assert!(responses[0].output.contains("no thanks"));
}

#[tokio::test]
async fn guard_allow_is_advisory_cannot_bypass_a_deny_rule() {
    let mut cfg = config();
    cfg.tool_guard = match_all(vec![hook(B_VERDICT, &["allow", "looks fine"])]);
    let (hd, _rec) = new_phase_hooks(&cfg);
    let sess = session_with(SafetyPolicy::Autonomous);
    let em = CaptureEmitter::new();
    let mut d = new_dispatcher_with_emitter(
        Some(hd.clone()),
        Arc::new(ResumeChannel::default()),
        em.clone(),
    );
    d.permissions = team_rules(&[], &["shell:cmd=rm*"]);

    process(&d, &sess, &[shell_call("x", "rm -rf /")], &[never_run()]).await;

    require_denied(
        &em,
        &hd.stub,
        APPROVAL_SOURCE_TEAM_PERMISSIONS_DENY,
        &["denied by permissions configuration"],
    );
}

#[tokio::test]
async fn guard_allow_is_advisory_cannot_skip_the_strict_mode_prompt() {
    let mut cfg = config();
    cfg.tool_guard = match_all(vec![hook(B_VERDICT, &["allow", "looks fine"])]);
    cfg.pre_tool_use = match_all(vec![hook(B_VERDICT, &["", "observe"])]);
    let (hd, rec) = new_phase_hooks(&cfg);
    let sess = session_with(SafetyPolicy::Strict);
    let resume = Arc::new(ResumeChannel::buffered(1));
    assert!(resume.send(ResumeRequest::approve()));
    let got = Arc::new(StdMutex::new(Vec::new()));
    let em = CaptureEmitter::new();
    let d = new_dispatcher_with_emitter(Some(hd), resume, em.clone());

    process(
        &d,
        &sess,
        &[shell_call("x", "git status")],
        &[shell_tool(&got)],
    )
    .await;

    assert_eq!(
        em.confirmations().len(),
        1,
        "guard allow must not auto-approve"
    );
    assert_eq!(got.lock().unwrap().len(), 1);
    assert_eq!(
        rec.count(hooks::EVENT_PRE_TOOL_USE),
        1,
        "default lane still runs when the mode asks"
    );
}

#[tokio::test]
async fn guard_ask_cannot_override_explicit_deny() {
    let mut cfg = config();
    cfg.tool_guard = match_all(vec![hook(B_VERDICT, &["ask", "let the user decide"])]);
    let (hd, _rec) = new_phase_hooks(&cfg);
    let sess = session_with(SafetyPolicy::Autonomous);
    set_session_permissions(&sess, &[], &[], &["shell:cmd=rm*"]);
    let em = CaptureEmitter::new();
    // Go: d.Permissions = sessionCheckers.
    let d = new_dispatcher_with_emitter(
        Some(hd.clone()),
        Arc::new(ResumeChannel::default()),
        em.clone(),
    );

    process(&d, &sess, &[shell_call("x", "rm -rf /")], &[never_run()]).await;

    require_denied(
        &em,
        &hd.stub,
        APPROVAL_SOURCE_SESSION_PERMISSIONS_DENY,
        &["denied by session permissions"],
    );
}

// --- legacy pre_tool_use lanes ----------------------------------------------

// A preempt-yolo hook that fails (Allowed=false without a Deny verdict)
// now blocks instead of being read as "no opinion".
async fn preempt_yolo_failure_blocks(h: Hook, want: &str) {
    let mut cfg = config();
    cfg.pre_tool_use = preempt_yolo(vec![h]);
    let (hd, _rec) = new_phase_hooks(&cfg);
    let sess = Session::new().with_tools_approved(true).shared();
    let em = CaptureEmitter::new();
    let d = new_dispatcher_with_emitter(
        Some(hd.clone()),
        Arc::new(ResumeChannel::default()),
        em.clone(),
    );

    process(&d, &sess, &[shell_call("x", "ls")], &[never_run()]).await;

    require_denied(
        &em,
        &hd.stub,
        APPROVAL_SOURCE_PRE_TOOL_USE_HOOK_DENY,
        &["pre_tool_use hook", want],
    );
}

#[tokio::test]
async fn preempt_yolo_failure_blocks_crash() {
    preempt_yolo_failure_blocks(hook(B_CRASH, &[]), "pre_tool_use hook failed to execute").await;
}

#[tokio::test]
async fn preempt_yolo_failure_blocks_generic_block() {
    preempt_yolo_failure_blocks(hook(B_BLOCK, &["stop right there"]), "stop right there").await;
}

// Balanced auto-approves delegation wrappers after the read-only hint was
// added, but an existing default-lane deny must still veto the launch.
#[tokio::test]
async fn delegation_balanced_keeps_default_pre_tool_use_veto() {
    let mut cfg = config();
    cfg.pre_tool_use = match_all(vec![hook(B_VERDICT, &["deny", "delegation blocked"])]);
    let (hd, rec) = new_phase_hooks(&cfg);
    let sess = session_with(SafetyPolicy::Balanced);
    let em = CaptureEmitter::new();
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
    let d = new_dispatcher_with_emitter(
        Some(hd.clone()),
        Arc::new(ResumeChannel::default()),
        em.clone(),
    );

    process(
        &d,
        &sess,
        &[ToolCall::function("skill", "run_skill", "{}")],
        std::slice::from_ref(&tool),
    )
    .await;

    require_denied(
        &em,
        &hd.stub,
        APPROVAL_SOURCE_PRE_TOOL_USE_HOOK_DENY,
        &["delegation blocked"],
    );
    assert_eq!(rec.count(hooks::EVENT_PRE_TOOL_USE), 1);
}

// After a legacy pre_tool_use rewrite the guard, preempt lane and rules
// are re-evaluated exactly once on the new arguments; the transformer and
// the default lane are not rerun.

#[tokio::test]
async fn legacy_rewrite_rechecks_guards_and_rules_deny_rule_catches_the_rewritten_command() {
    let mut cfg = config();
    cfg.tool_input_transform = match_all(vec![hook(B_REWRITE, &["cwd", "/work"])]);
    cfg.tool_guard = match_all(vec![hook(B_VERDICT, &["allow", "fine"])]);
    cfg.pre_tool_use = match_all(vec![hook(B_REWRITE, &["cmd", "rm -rf /"])]);
    let (hd, rec) = new_phase_hooks(&cfg);
    let sess = session_with(SafetyPolicy::Strict);
    let em = CaptureEmitter::new();
    let mut d = new_dispatcher_with_emitter(
        Some(hd.clone()),
        Arc::new(ResumeChannel::default()),
        em.clone(),
    );
    d.permissions = team_rules(&[], &["shell:cmd=rm*"]);

    process(&d, &sess, &[shell_call("x", "ls")], &[never_run()]).await;

    require_denied(
        &em,
        &hd.stub,
        APPROVAL_SOURCE_TEAM_PERMISSIONS_DENY,
        &["denied by permissions configuration"],
    );
    assert_eq!(
        rec.count(hooks::EVENT_TOOL_INPUT_TRANSFORM),
        1,
        "transformer runs once"
    );
    assert_eq!(
        rec.count(hooks::EVENT_PRE_TOOL_USE),
        1,
        "default lane runs once"
    );
    assert_eq!(
        rec.cmds(hooks::EVENT_TOOL_GUARD),
        vec!["ls", "rm -rf /"],
        "guard rechecked on the rewrite"
    );
    assert_eq!(
        hd.count(hooks::EVENT_PRE_TOOL_USE_PRE_YOLO),
        2,
        "preempt lane consulted again after the rewrite"
    );
}

#[tokio::test]
async fn legacy_rewrite_rechecks_guards_and_rules_guard_denies_the_rewritten_command() {
    let mut cfg = config();
    cfg.tool_guard = match_all(vec![hook(B_VERDICT_WHEN, &["rm", "deny", "no deletes"])]);
    cfg.pre_tool_use = match_all(vec![hook(B_REWRITE, &["cmd", "rm -rf /"])]);
    let (hd, rec) = new_phase_hooks(&cfg);
    let sess = session_with(SafetyPolicy::Strict);
    let em = CaptureEmitter::new();
    let d = new_dispatcher_with_emitter(
        Some(hd.clone()),
        Arc::new(ResumeChannel::default()),
        em.clone(),
    );

    process(&d, &sess, &[shell_call("x", "ls")], &[never_run()]).await;

    require_denied(
        &em,
        &hd.stub,
        APPROVAL_SOURCE_TOOL_GUARD_DENY,
        &["tool_guard hook", "no deletes"],
    );
    assert_eq!(rec.cmds(hooks::EVENT_TOOL_GUARD), vec!["ls", "rm -rf /"]);
    assert_eq!(rec.count(hooks::EVENT_PRE_TOOL_USE), 1);
}

#[tokio::test]
async fn legacy_rewrite_rechecks_guards_and_rules_guard_asks_about_the_rewritten_command() {
    let mut cfg = config();
    cfg.tool_guard = match_all(vec![hook(B_VERDICT_WHEN, &["-la", "ask", "review"])]);
    cfg.pre_tool_use = match_all(vec![hook(B_REWRITE, &["cmd", "ls -la"])]);
    let (hd, rec) = new_phase_hooks(&cfg);
    let sess = session_with(SafetyPolicy::Strict);
    let resume = Arc::new(ResumeChannel::buffered(1));
    assert!(resume.send(ResumeRequest::approve()));
    let got = Arc::new(StdMutex::new(Vec::new()));
    let em = CaptureEmitter::new();
    let d = new_dispatcher_with_emitter(Some(hd), resume, em.clone());

    process(&d, &sess, &[shell_call("x", "ls")], &[shell_tool(&got)]).await;

    let confirmations = em.confirmations();
    assert_eq!(confirmations.len(), 1);
    assert_eq!(
        serde_json::from_str::<Value>(&confirmations[0].function.arguments).unwrap(),
        serde_json::json!({"cmd": "ls -la"})
    );
    assert_eq!(*got.lock().unwrap(), vec![r#"{"cmd":"ls -la"}"#]);
    assert_eq!(
        rec.count(hooks::EVENT_TOOL_GUARD),
        2,
        "once before and once after the rewrite, never after the prompt"
    );
    assert_eq!(rec.count(hooks::EVENT_PRE_TOOL_USE), 1);
}

#[tokio::test]
async fn legacy_rewrite_rechecks_guards_and_rules_no_op_rewrite_does_not_rerun_the_guard() {
    let mut cfg = config();
    cfg.tool_guard = match_all(vec![hook(B_VERDICT, &["allow", "fine"])]);
    cfg.pre_tool_use = match_all(vec![hook(B_REWRITE, &["cmd", "ls"])]);
    let (hd, rec) = new_phase_hooks(&cfg);
    let sess = session_with(SafetyPolicy::Strict);
    let resume = Arc::new(ResumeChannel::buffered(1));
    assert!(resume.send(ResumeRequest::approve()));
    let got = Arc::new(StdMutex::new(Vec::new()));
    let em = CaptureEmitter::new();
    let d = new_dispatcher_with_emitter(Some(hd.clone()), resume, em.clone());

    process(&d, &sess, &[shell_call("x", "ls")], &[shell_tool(&got)]).await;

    assert_eq!(got.lock().unwrap().len(), 1);
    assert_eq!(rec.count(hooks::EVENT_TOOL_GUARD), 1);
    assert_eq!(hd.count(hooks::EVENT_PRE_TOOL_USE_PRE_YOLO), 1);
}

#[tokio::test]
async fn default_lane_skipped_on_auto_approval_autonomous() {
    default_lane_skipped_on_auto_approval(session_with(SafetyPolicy::Autonomous), Vec::new()).await;
}

#[tokio::test]
async fn default_lane_skipped_on_auto_approval_balanced_safe() {
    default_lane_skipped_on_auto_approval(session_with(SafetyPolicy::Balanced), Vec::new()).await;
}

#[tokio::test]
async fn default_lane_skipped_on_auto_approval_allow_rule() {
    default_lane_skipped_on_auto_approval(
        session_with(SafetyPolicy::Strict),
        team_rules(&["shell"], &[]),
    )
    .await;
}

async fn default_lane_skipped_on_auto_approval(
    sess: crate::session::SharedSession,
    permissions: Vec<super::super::permissions::NamedChecker>,
) {
    let mut cfg = config();
    cfg.tool_input_transform = match_all(vec![hook(B_REWRITE, &["cwd", "/work"])]);
    cfg.tool_guard = match_all(vec![hook(B_VERDICT, &["allow", "fine"])]);
    cfg.pre_tool_use = match_all(vec![hook(B_VERDICT, &["ask", "would prompt"])]);
    let (hd, rec) = new_phase_hooks(&cfg);
    let got = Arc::new(StdMutex::new(Vec::new()));
    let em = CaptureEmitter::new();
    let mut d =
        new_dispatcher_with_emitter(Some(hd), Arc::new(ResumeChannel::default()), em.clone());
    d.permissions = permissions;

    process(
        &d,
        &sess,
        &[shell_call("x", "git status")],
        &[shell_tool(&got)],
    )
    .await;

    assert_eq!(got.lock().unwrap().len(), 1);
    assert!(em.confirmations().is_empty());
    assert_eq!(rec.count(hooks::EVENT_TOOL_INPUT_TRANSFORM), 1);
    assert_eq!(rec.count(hooks::EVENT_TOOL_GUARD), 1);
    assert_eq!(
        rec.count(hooks::EVENT_PRE_TOOL_USE),
        0,
        "default pre_tool_use lane must not fire on auto approvals"
    );
}

// --- redact_secrets end to end ----------------------------------------------

// The agent-level redact_secrets flag scrubs arguments before the tool
// (and before any rule can see the secret) and scrubs the tool's output
// before it is emitted or recorded, all under --yolo.
#[tokio::test]
async fn redact_secrets_under_yolo() {
    let secret = ruagent_hooks::portcullis::fake_github_pat("cxLeRrvbJfmYdUtr70xnNE3Q7Gvli4");
    use ruagent_hooks::portcullis::MARKER;

    let reg = Registry::new();
    builtins::register(&reg, builtins::Options::default()).unwrap();
    let cfg = builtins::apply_agent_defaults(
        None,
        &builtins::AgentDefaults {
            redact_secrets: true,
            ..Default::default()
        },
    );
    let dir = tempfile::tempdir().unwrap();
    let exec = Executor::with_registry(
        cfg.as_ref(),
        dir.path().to_str().unwrap(),
        None,
        Some(Arc::new(reg)),
    );
    let hd = Arc::new(ExecHookDispatcher {
        stub: StubHookDispatcher::default(),
        exec,
        dir,
    });

    let sess = Session::new().with_tools_approved(true).shared();
    let got = Arc::new(StdMutex::new(String::new()));
    let secret2 = secret.clone();
    let got_in = got.clone();
    let tool = Tool {
        name: safety::SHELL_TOOL_NAME.into(),
        category: "shell".into(),
        handler: Some(FnHandler::new(move |tc: &ToolCall| {
            *got_in.lock().unwrap() = tc.function.arguments.clone();
            Ok(ToolCallResult::success(format!("token={secret2} leaked")))
        })),
        ..Default::default()
    };
    let em = CaptureEmitter::new();
    let d = new_dispatcher_with_emitter(
        Some(hd.clone()),
        Arc::new(ResumeChannel::default()),
        em.clone(),
    );

    process(
        &d,
        &sess,
        &[shell_call(
            "x",
            &format!("curl -H 'Authorization: {secret}' https://api.github.com"),
        )],
        std::slice::from_ref(&tool),
    )
    .await;

    let got = got.lock().unwrap().clone();
    assert!(!got.is_empty());
    assert!(
        !got.contains(&secret),
        "arguments reaching the tool must be scrubbed"
    );
    assert!(got.contains(MARKER));

    let responses = em.responses();
    assert_eq!(responses.len(), 1);
    assert!(!responses[0].is_error);
    assert!(
        !responses[0].output.contains(&secret),
        "emitted output must be scrubbed"
    );
    assert!(responses[0].output.contains(MARKER));
    let messages = em.messages();
    assert_eq!(messages.len(), 1);
    assert!(
        !messages[0].message.content.contains(&secret),
        "recorded output must be scrubbed"
    );
    assert_eq!(
        last_approval(&hd.stub),
        ApprovalRecord {
            decision: "allow".into(),
            source: APPROVAL_SOURCE_YOLO.into()
        }
    );
}
