//! Port of `pkg/chatserver/agent_test.go` (docker-agent, read-only).
//!
//! Deviations:
//! - Go's `assert.Equal(t, t.Context(), ctx)` (context identity) becomes a
//!   context-value marker: the test embeds a unit struct in the `Context`
//!   and asserts the loop forwards that same context into `run_stream`.
//!   (`Context` has no value equality; the marker proves pass-through.)
//! - Go's elicitation `content map[string]any` nil becomes Rust's empty
//!   `serde_json::Map` — `assert.Nil(runner.elicitationData)` is ported as
//!   "the recorded content is the empty map" (Rust has no nil map).
//! - `stubRunner` is the shared [`StubRunner`](crate::chatserver::tests::stubs::StubRunner).

use std::sync::{Arc, Mutex, RwLock};

use ruagent_core::tools::{FunctionCall, Tool, ToolCall};
use ruagent_core::Context;
use ruagent_runtime::runtime::event::AgentContext;
use ruagent_runtime::runtime::{ElicitationAction, Event, ResumeRequest};
use ruagent_runtime::session::{Session, SharedSession};

use crate::chatserver::agent::{run_agent_loop, AgentEmit};
use crate::chatserver::tests::stubs::StubRunner;
use crate::chatserver::types::{ToolCallFunction, ToolCallReference};

/// Marker embedded in a [`Context`] to prove the loop forwards the caller's
/// context into `run_stream` (Go: `assert.Equal(t, t.Context(), ctx)`).
#[derive(Debug)]
struct CtxMarker;

fn new_session() -> SharedSession {
    Arc::new(RwLock::new(Session::new()))
}

/// Go `TestRunAgentLoopForwardsEvents`.
#[tokio::test]
async fn test_run_agent_loop_forwards_events() {
    let first = ToolCall {
        id: "first".to_string(),
        kind: "function".to_string(),
        function: FunctionCall {
            name: "read_file".to_string(),
            arguments: r#"{"path":"test.txt"}"#.to_string(),
        },
        ..Default::default()
    };
    let second = ToolCall {
        id: "second".to_string(),
        kind: "function".to_string(),
        function: FunctionCall {
            name: "think".to_string(),
            arguments: "{}".to_string(),
        },
        ..Default::default()
    };
    let runner = StubRunner::default();
    runner.set_events(vec![
        Event::agent_choice("root", "session", "hello", ""),
        Event::tool_call(first.clone(), Tool::default(), "root"),
        Event::agent_choice("root", "session", " world", ""),
        Event::tool_call(second, Tool::default(), "root"),
    ]);
    let sess = new_session();
    let sess_probe = Arc::clone(&sess);
    runner.set_on_run(move |ctx, got| {
        assert!(
            ctx.value::<CtxMarker>().is_some(),
            "run_stream must receive the caller's context"
        );
        assert!(
            Arc::ptr_eq(got, &sess_probe),
            "run_stream must receive the caller's session"
        );
    });

    let ctx = Context::background().with_value(CtxMarker);
    // Go's closures append to the captured slices by reference; the port
    // shares them through mutexes so the test can read them after the loop
    // consumes `emit`.
    let content: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
    let calls: Arc<Mutex<Vec<ToolCallReference>>> = Arc::new(Mutex::new(Vec::new()));
    let emit = AgentEmit {
        on_content: Some(Box::new({
            let content = Arc::clone(&content);
            move |delta: String| content.lock().unwrap_or_else(|e| e.into_inner()).push(delta)
        })),
        on_tool_call: Some(Box::new({
            let calls = Arc::clone(&calls);
            move |call: ToolCallReference| {
                calls.lock().unwrap_or_else(|e| e.into_inner()).push(call)
            }
        })),
    };
    let result = run_agent_loop(&ctx, &runner, &sess, emit).await;
    assert!(result.is_ok(), "run must succeed: {result:?}");
    assert_eq!(*content.lock().unwrap(), vec!["hello".to_string(), " world".to_string()]);
    assert_eq!(
        *calls.lock().unwrap(),
        vec![
            ToolCallReference {
                index: 0,
                id: "first".to_string(),
                kind: "function".to_string(),
                function: ToolCallFunction {
                    name: "read_file".to_string(),
                    arguments: first.function.arguments.clone(),
                },
            },
            ToolCallReference {
                index: 1,
                id: "second".to_string(),
                kind: "function".to_string(),
                function: ToolCallFunction {
                    name: "think".to_string(),
                    arguments: "{}".to_string(),
                },
            },
        ]
    );
}

/// Go `TestRunAgentLoopRespondsToInteraction`.
#[tokio::test]
async fn test_run_agent_loop_responds_to_interaction() {
    let runner = StubRunner::default();
    *runner.0.elicitation_err.lock().unwrap() = Some("response failed".to_string());
    runner.set_events(vec![
        Event::tool_call_confirmation(ToolCall::default(), Tool::default(), "root"),
        Event::ElicitationRequest {
            ctx: AgentContext::new("root"),
            message: String::new(),
            mode: String::new(),
            schema: None,
            url: String::new(),
            elicitation_id: "request-id".to_string(),
            server_elicitation_id: "server-id".to_string(),
        },
        Event::max_iterations_reached(0),
    ]);

    let result = run_agent_loop(
        &Context::background(),
        &runner,
        &new_session(),
        AgentEmit::default(),
    )
    .await;
    assert!(
        result.is_ok(),
        "the loop must swallow the elicitation failure: {result:?}"
    );

    let resumes = runner.0.resumes.lock().unwrap();
    assert_eq!(
        resumes.as_slice(),
        [ResumeRequest::approve(), ResumeRequest::reject("")],
        "tool confirmation approves, max-iterations rejects"
    );
    drop(resumes);
    assert_eq!(
        *runner.0.elicitation_action.lock().unwrap(),
        Some(ElicitationAction::Decline)
    );
    // Go asserts `assert.Nil(runner.elicitationData)` (nil map); the Rust
    // port records the empty map the loop passes (ledger deviation).
    assert_eq!(
        *runner.0.elicitation_data.lock().unwrap(),
        Some(Default::default())
    );
    assert_eq!(
        *runner.0.elicitation_ids.lock().unwrap(),
        vec!["request-id".to_string()]
    );
}

/// Go `TestRunAgentLoopDrainsAfterErrorsAndCancellation`.
#[tokio::test]
async fn test_run_agent_loop_drains_after_errors_and_cancellation() {
    let ctx = Context::background();
    let cancel = ctx.cancel.clone();
    let runner = StubRunner::default();
    runner.set_events(vec![
        Event::error_for_session("", "", "first failure"),
        Event::agent_choice("root", "session", "cancel", ""),
        Event::error_for_session("", "", "second failure"),
        Event::agent_choice("root", "session", "drained", ""),
    ]);
    let content: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
    let emit = AgentEmit {
        on_content: Some(Box::new({
            let content = Arc::clone(&content);
            move |delta: String| {
                content.lock().unwrap_or_else(|e| e.into_inner()).push(delta);
                cancel.cancel();
            }
        })),
        on_tool_call: None,
    };
    let err = run_agent_loop(&ctx, &runner, &new_session(), emit)
        .await
        .expect_err("the run must fail");
    assert_eq!(
        err.to_string(),
        "first failure\nsecond failure\ncontext canceled",
        "errors.Join semantics: every Error event plus the cancellation"
    );
    // The loop keeps draining after cancellation: both post-cancel deltas
    // still reach the callback.
    assert_eq!(
        *content.lock().unwrap(),
        vec!["cancel".to_string(), "drained".to_string()]
    );
    assert!(ctx.is_cancelled());
}
