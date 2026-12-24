//! Port of `pkg/hooks/contract_widening_test.go`.

use std::sync::{Arc, Mutex};

use super::helpers::*;
use crate::executor::Executor;
use crate::handler::Registry;
use crate::types::{
    Decision, EventType, HookResult, HookSpecificOutput, Input, Output, DECISION_BLOCK_VALUE,
};

/// Dispatches `event` through a single builtin named `name` from `registry`.
async fn run(registry: Arc<Registry>, name: &str, event: EventType, mut input: Input) -> HookResult {
    let t = tempfile::tempdir().unwrap();
    let cfg = config_with_flat_hook(&event, builtin(name, &[]));
    Executor::with_registry(Some(&cfg), t.path().to_str().unwrap(), None, Some(registry))
        .dispatch(&ctx(), &event, &mut input)
        .await
        .unwrap()
}

fn block(reason: String) -> anyhow::Result<Option<Output>> {
    Ok(Some(Output {
        decision: DECISION_BLOCK_VALUE.into(),
        reason,
        ..Default::default()
    }))
}

fn session_input() -> Input {
    Input {
        session_id: "s".into(),
        ..Default::default()
    }
}

#[tokio::test(start_paused = true)]
async fn post_tool_use_block_produces_deny_result() {
    let r = registry_with("blocker", |_, _, _| block("stop".into()));
    let input = Input {
        tool_name: "any".into(),
        ..session_input()
    };
    let res = run(r, "blocker", EventType::POST_TOOL_USE, input).await;
    assert!(!res.allowed, "post_tool_use block must produce Allowed=false");
    assert!(
        res.message.contains("stop"),
        "reason must be propagated as the Result message: {res:?}"
    );
}

#[tokio::test(start_paused = true)]
async fn before_llm_call_block_produces_deny_result() {
    let r = registry_with("blocker", |_, _, _| block("budget exhausted".into()));
    let res = run(r, "blocker", EventType::BEFORE_LLM_CALL, session_input()).await;
    assert!(!res.allowed, "before_llm_call block must produce Allowed=false");
    assert!(res.message.contains("budget exhausted"), "{res:?}");
}

#[tokio::test(start_paused = true)]
async fn post_tool_use_continue_false_produces_deny_result() {
    let r = registry_with("stopper", |_, _, _| {
        Ok(Some(Output {
            r#continue: Some(false),
            stop_reason: "budget exhausted".into(),
            ..Default::default()
        }))
    });
    let input = Input {
        tool_name: "any".into(),
        ..session_input()
    };
    let res = run(r, "stopper", EventType::POST_TOOL_USE, input).await;
    assert!(!res.allowed);
    assert!(res.message.contains("budget exhausted"), "{res:?}");
}

#[tokio::test(start_paused = true)]
async fn user_prompt_submit_block_produces_deny_result() {
    let r = registry_with("redactor", |_, input, _| {
        block(format!("prompt rejected: {}", input.prompt))
    });
    let input = Input {
        prompt: "do the dangerous thing".into(),
        ..session_input()
    };
    let res = run(r, "redactor", EventType::USER_PROMPT_SUBMIT, input).await;
    assert!(!res.allowed);
    assert!(
        res.message.contains("do the dangerous thing"),
        "hook must see the user prompt via Input.Prompt: {res:?}"
    );
}

#[tokio::test(start_paused = true)]
async fn user_steering_messages_submit_block_produces_deny_result() {
    let r = registry_with("steer_guard", |_, input, _| {
        block(format!("steering rejected: {}", input.steering_messages.join("|")))
    });
    let input = Input {
        steering_messages: vec!["wait".into(), "do this instead".into()],
        ..session_input()
    };
    let res = run(r, "steer_guard", EventType::USER_STEERING_MESSAGES_SUBMIT, input).await;
    assert!(!res.allowed);
    assert!(
        res.message.contains("do this instead"),
        "hook must see the drained steering messages via Input.SteeringMessages: {res:?}"
    );
}

#[tokio::test(start_paused = true)]
async fn user_followup_submit_block_produces_deny_result() {
    let r = registry_with("followup_guard", |_, input, _| {
        block(format!("followup rejected: {}", input.prompt))
    });
    let input = Input {
        prompt: "do the follow-up thing".into(),
        ..session_input()
    };
    let res = run(r, "followup_guard", EventType::USER_FOLLOWUP_SUBMIT, input).await;
    assert!(!res.allowed);
    assert!(
        res.message.contains("do the follow-up thing"),
        "hook must see the dequeued follow-up text via Input.Prompt: {res:?}"
    );
}

#[tokio::test(start_paused = true)]
async fn pre_compact_block_produces_deny_result() {
    let r = registry_with("veto", |_, input, _| {
        block(format!("vetoed compaction (source={})", input.source))
    });
    let input = Input {
        source: "manual".into(),
        ..session_input()
    };
    let res = run(r, "veto", EventType::PRE_COMPACT, input).await;
    assert!(!res.allowed);
    assert!(
        res.message.contains("source=manual"),
        "hook must see the compaction trigger via Input.Source: {res:?}"
    );
}

#[tokio::test(start_paused = true)]
async fn subagent_stop_receives_agent_name() {
    let got = Arc::new(Mutex::new((String::new(), String::new(), String::new())));
    let g = got.clone();
    let r = registry_with("capture", move |_, input, _| {
        *g.lock().unwrap() = (
            input.agent_name.clone(),
            input.stop_response.clone(),
            input.parent_session_id.clone(),
        );
        Ok(None)
    });
    let input = Input {
        session_id: "child-id".into(),
        parent_session_id: "parent-id".into(),
        agent_name: "researcher".into(),
        stop_response: "done".into(),
        ..Default::default()
    };
    run(r, "capture", EventType::SUBAGENT_STOP, input).await;
    let (name, response, parent) = got.lock().unwrap().clone();
    assert_eq!(name, "researcher");
    assert_eq!(response, "done");
    assert_eq!(parent, "parent-id");
}

fn permission(d: Decision, reason: &'static str) -> Arc<Registry> {
    registry_with("permission", move |_, _, _| {
        Ok(Some(Output {
            hook_specific_output: Some(HookSpecificOutput {
                hook_event_name: EventType::PERMISSION_REQUEST,
                permission_decision: d.clone(),
                permission_decision_reason: reason.into(),
                ..Default::default()
            }),
            ..Default::default()
        }))
    })
}

fn shell_input() -> Input {
    Input {
        tool_name: "shell".into(),
        ..session_input()
    }
}

#[tokio::test(start_paused = true)]
async fn permission_request_allow_produces_permission_allowed() {
    let r = permission(Decision::ALLOW, "safe");
    let res = run(r, "permission", EventType::PERMISSION_REQUEST, shell_input()).await;
    assert!(res.allowed, "allow decision must NOT flip Result.Allowed");
    assert!(
        res.permission_allowed,
        "permission_decision=allow must produce PermissionAllowed=true"
    );
}

#[tokio::test(start_paused = true)]
async fn permission_request_deny_produces_deny_result() {
    let r = permission(Decision::DENY, "policy violation");
    let res = run(r, "permission", EventType::PERMISSION_REQUEST, shell_input()).await;
    assert!(!res.allowed);
    assert!(!res.permission_allowed);
    assert!(res.message.contains("policy violation"), "{res:?}");
}
