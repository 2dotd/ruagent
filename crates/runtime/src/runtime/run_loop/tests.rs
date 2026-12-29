//! Loop tests ported from docker-agent `pkg/runtime/runtime_test.go`,
//! `loop_steps_test.go`, `agent_delegation_test.go` and
//! `pre_tool_use_approval_test.go`, plus edge cases Go doesn't cover.

use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use ruagent_core::chat::{FinishReason, Message as ChatMessage, MessageRole};
use ruagent_core::provider::ModelId;
use ruagent_core::tools::{Tool, ToolCall, ToolCallResult};
use ruagent_core::{Context, Error, Result};

use crate::agent::Agent;
use crate::modelerrors::{ContextOverflowError, to_error};
use crate::runtime::hooks::{HookDispatcher, HookResult, Input};
use crate::runtime::local::{ModelCost, ModelDefinition, ModelStore};
use crate::runtime::message_queue::{InMemoryMessageQueue, MessageQueue, is_recall, with_recall};
use crate::runtime::{Event, LocalRuntime, QueuedMessage, ResumeRequest, Runtime};
use crate::session::{SafetyPolicy, Session, SharedSession};
use crate::team::Team;
use crate::testutil::{FakeProvider, FnHandler, Script, StreamBuilder, tool_with_handler};

struct Store(i64);
#[async_trait]
impl ModelStore for Store {
    async fn get_model(&self, _: &Context, id: &ModelId) -> Result<ModelDefinition> {
        Ok(ModelDefinition {
            name: id.model.clone(),
            context_limit: self.0,
            cost: Some(ModelCost {
                input: 1.0,
                output: 2.0,
                ..Default::default()
            }),
        })
    }
}

fn text(c: &str) -> Script {
    Script::Stream(
        StreamBuilder::new()
            .add_content(c)
            .add_stop_with_usage(3, 2),
    )
}
fn call(id: &str, name: &str, args: &str) -> Script {
    Script::Stream(
        StreamBuilder::new()
            .add_tool_call_name(id, name)
            .add_tool_call_arguments(id, args)
            .add_tool_call_stop_with_usage(3, 2),
    )
}

fn runtime(a: Arc<Agent>) -> LocalRuntime {
    LocalRuntime::builder(Team::new(vec![a]))
        .with_session_compaction(false)
        .build()
        .unwrap()
}

async fn collect(mut rx: tokio::sync::mpsc::UnboundedReceiver<Event>) -> Vec<Event> {
    let mut v = Vec::new();
    while let Some(e) = rx.recv().await {
        v.push(e);
    }
    v
}

async fn run(rt: &LocalRuntime, sess: &SharedSession) -> Vec<Event> {
    collect(rt.run_stream(&Context::background(), sess.clone())).await
}

fn kinds(evs: &[Event]) -> Vec<&'static str> {
    evs.iter().map(|e| e.kind()).collect()
}

fn tool_outputs(sess: &SharedSession) -> Vec<(String, bool)> {
    sess.read()
        .unwrap()
        .get_all_messages()
        .into_iter()
        .filter(|m| m.message.role == ruagent_core::chat::MessageRole::Tool)
        .map(|m| (m.message.content, m.message.is_error))
        .collect()
}

fn echo_tool(name: &str, read_only: bool) -> (Tool, Arc<FnHandler>) {
    let h = FnHandler::new(|tc: &ToolCall| {
        Ok(ToolCallResult::success(format!(
            "ran {}",
            tc.function.arguments
        )))
    });
    (tool_with_handler(name, read_only, h.clone()), h)
}

// Go TestSimple: one model answer, event order matches Go.
#[tokio::test]
async fn simple_conversation_event_order() {
    let p = FakeProvider::with_scripts("test/mock-model", vec![text("Hello")]);
    let a = Agent::builder("root", "You are a test agent")
        .with_model(p.clone())
        .build();
    let rt = runtime(a);
    let sess = Session::new().with_user_message("Hi").shared();
    let evs = run(&rt, &sess).await;
    assert_eq!(
        kinds(&evs),
        [
            "user_message",
            "team_info",
            "toolset_info",
            "stream_started",
            "toolset_info",
            "agent_info",
            "agent_choice",
            "message_added",
            "token_usage",
            "stream_stopped",
        ]
    );
    match evs.last().unwrap() {
        Event::StreamStopped {
            reason,
            finish_reason,
            ..
        } => {
            assert_eq!(reason, "normal");
            assert_eq!(*finish_reason, Some(FinishReason::Stop));
        }
        _ => unreachable!(),
    }
    assert_eq!(
        sess.read().unwrap().get_last_assistant_message_content(),
        "Hello"
    );
    let sent = &p.calls.lock().unwrap()[0];
    assert_eq!(sent[0].content, "You are a test agent");
    assert_eq!(sent.last().unwrap().content, "Hi");
}

#[tokio::test]
async fn run_returns_messages_and_surfaces_errors() {
    let p = FakeProvider::with_scripts("p/m", vec![text("ok")]);
    let rt = runtime(Agent::builder("root", "").with_model(p).build());
    let msgs = rt
        .run(
            &Context::background(),
            Session::new().with_user_message("q").shared(),
        )
        .await
        .unwrap();
    assert_eq!(msgs.len(), 2);

    let p = FakeProvider::with_scripts(
        "p/m",
        vec![Script::fail_with(|| {
            Error::Provider("401 unauthorized".into())
        })],
    );
    let rt = runtime(Agent::builder("root", "").with_model(p).build());
    let err = rt
        .run(
            &Context::background(),
            Session::new().with_user_message("q").shared(),
        )
        .await
        .unwrap_err();
    assert!(err.to_string().contains("model failed"), "{err}");
}

#[test]
fn build_requires_model() {
    let err = LocalRuntime::builder(Team::new(vec![Agent::new("root", "")]))
        .build()
        .err()
        .unwrap();
    assert_eq!(err.to_string(), "config: agent root has no valid model");
    assert!(LocalRuntime::builder(Team::default()).build().is_err());
}

// Tool call → result → final answer; usage, cost and message ids recorded.
#[tokio::test]
async fn tool_round_trip_records_result_and_cost() {
    let (t, h) = echo_tool("echo", true);
    let p = FakeProvider::with_scripts("p/m", vec![call("c1", "echo", r#"{"x":1}"#), text("done")]);
    let a = Agent::builder("root", "")
        .with_model(p.clone())
        .with_tools([t])
        .build();
    let rt = LocalRuntime::builder(Team::new(vec![a]))
        .with_session_compaction(false)
        .with_model_store(Arc::new(Store(100_000)))
        .build()
        .unwrap();
    let sess = Session::new().with_user_message("go").shared();
    let evs = run(&rt, &sess).await;
    assert_eq!(h.calls.lock().unwrap().len(), 1);
    assert_eq!(
        tool_outputs(&sess),
        vec![(r#"ran {"x":1}"#.to_string(), false)]
    );
    let ks = kinds(&evs);
    let pos = |k| ks.iter().position(|x| *x == k).unwrap();
    assert!(pos("tool_call") < pos("tool_call_response"));
    assert_eq!(
        sess.read().unwrap().get_last_assistant_message_content(),
        "done"
    );
    // 2 turns x (3 in * $1 + 2 out * $2) / 1e6
    let cost = sess.read().unwrap().total_cost();
    assert!((cost - 14e-6).abs() < 1e-12, "{cost}");
    let second = &p.calls.lock().unwrap()[1];
    assert_eq!(second.last().unwrap().tool_call_id, "c1");
    assert!(
        p.tools_seen.lock().unwrap()[0]
            .iter()
            .any(|t| t.name == "echo")
    );
}

#[tokio::test]
async fn unknown_tool_and_handler_error_become_tool_errors() {
    let failing = FnHandler::new(|_| Err(Error::Provider("disk full".into())));
    let t = tool_with_handler("bad", true, failing);
    let p = FakeProvider::with_scripts(
        "p/m",
        vec![
            Script::Stream(
                StreamBuilder::new()
                    .add_tool_call_name("a", "ghost")
                    .add_tool_call_name("b", "bad")
                    .add_tool_call_stop_with_usage(1, 1),
            ),
            text("ok"),
        ],
    );
    let rt = runtime(
        Agent::builder("root", "")
            .with_model(p)
            .with_tools([t])
            .build(),
    );
    let sess = Session::new().with_user_message("go").shared();
    run(&rt, &sess).await;
    let outs = tool_outputs(&sess);
    assert!(outs.contains(&(
        "Tool 'ghost' is not available. You can only use the tools provided to you.".into(),
        true
    )));
    assert!(outs.contains(&("Error calling tool: provider: disk full".into(), true)));
}

#[tokio::test]
async fn empty_tool_output_is_no_output() {
    let h = FnHandler::new(|_| Ok(ToolCallResult::success("   ")));
    let t = tool_with_handler("blank", true, h);
    let p = FakeProvider::with_scripts("p/m", vec![call("c", "blank", "{}"), text("ok")]);
    let rt = runtime(
        Agent::builder("root", "")
            .with_model(p)
            .with_tools([t])
            .build(),
    );
    let sess = Session::new().with_user_message("go").shared();
    run(&rt, &sess).await;
    assert_eq!(tool_outputs(&sess), vec![("(no output)".into(), false)]);
}

// Approval: a non-read-only tool in the legacy mode prompts; approve runs it.
#[tokio::test]
async fn confirmation_approve_runs_tool() {
    let (t, h) = echo_tool("write", false);
    let p = FakeProvider::with_scripts("p/m", vec![call("c1", "write", "{}"), text("done")]);
    let rt = runtime(
        Agent::builder("root", "")
            .with_model(p)
            .with_tools([t])
            .build(),
    );
    let sess = Session::new().with_user_message("go").shared();
    let mut rx = rt.run_stream(&Context::background(), sess.clone());
    let mut evs = Vec::new();
    while let Some(e) = rx.recv().await {
        if matches!(e, Event::ToolCallConfirmation { .. }) {
            rt.resume(&Context::background(), ResumeRequest::approve());
        }
        evs.push(e);
    }
    assert!(kinds(&evs).contains(&"tool_call_confirmation"));
    assert_eq!(h.calls.lock().unwrap().len(), 1);
}

#[tokio::test]
async fn confirmation_reject_with_reason() {
    let (t, h) = echo_tool("write", false);
    let p = FakeProvider::with_scripts("p/m", vec![call("c1", "write", "{}"), text("ok")]);
    let rt = runtime(
        Agent::builder("root", "")
            .with_model(p)
            .with_tools([t])
            .build(),
    );
    let sess = Session::new().with_user_message("go").shared();
    let mut rx = rt.run_stream(&Context::background(), sess.clone());
    while let Some(e) = rx.recv().await {
        if matches!(e, Event::ToolCallConfirmation { .. }) {
            rt.resume(
                &Context::background(),
                ResumeRequest::reject("  too risky "),
            );
        }
    }
    assert!(h.calls.lock().unwrap().is_empty());
    assert_eq!(
        tool_outputs(&sess),
        vec![(
            "The user rejected the tool call. Reason: too risky".into(),
            true
        )]
    );
}

#[tokio::test]
async fn approve_tool_grants_later_calls_and_approve_autonomous_switches_mode() {
    let (t, h) = echo_tool("write", false);
    let p = FakeProvider::with_scripts(
        "p/m",
        vec![
            call("c1", "write", r#"{"a":1}"#),
            call("c2", "write", r#"{"a":2}"#),
            text("ok"),
        ],
    );
    let rt = runtime(
        Agent::builder("root", "")
            .with_model(p)
            .with_tools([t])
            .build(),
    );
    let sess = Session::new().with_user_message("go").shared();
    let mut rx = rt.run_stream(&Context::background(), sess.clone());
    let mut prompts = 0;
    while let Some(e) = rx.recv().await {
        if matches!(e, Event::ToolCallConfirmation { .. }) {
            prompts += 1;
            rt.resume(&Context::background(), ResumeRequest::approve_tool("write"));
        }
    }
    assert_eq!(prompts, 1, "the grant covers the second call");
    assert_eq!(h.calls.lock().unwrap().len(), 2);
    assert_eq!(
        sess.read().unwrap().permissions.as_ref().unwrap().allow,
        vec!["write"]
    );

    let (t, _) = echo_tool("write", false);
    let p = FakeProvider::with_scripts("p/m", vec![call("c1", "write", "{}"), text("ok")]);
    let rt = runtime(
        Agent::builder("root", "")
            .with_model(p)
            .with_tools([t])
            .build(),
    );
    let sess = Session::new().with_user_message("go").shared();
    let mut rx = rt.run_stream(&Context::background(), sess.clone());
    while let Some(e) = rx.recv().await {
        if matches!(e, Event::ToolCallConfirmation { .. }) {
            rt.resume(&Context::background(), ResumeRequest::approve_autonomous());
        }
    }
    assert_eq!(
        sess.read().unwrap().get_safety_policy(),
        SafetyPolicy::Autonomous
    );
}

#[tokio::test]
async fn autonomous_and_non_interactive_policies() {
    let (t, h) = echo_tool("write", false);
    let p = FakeProvider::with_scripts("p/m", vec![call("c1", "write", "{}"), text("ok")]);
    let rt = runtime(
        Agent::builder("root", "")
            .with_model(p)
            .with_tools([t])
            .build(),
    );
    let sess = Session::new()
        .with_user_message("go")
        .with_tools_approved(true)
        .shared();
    let evs = run(&rt, &sess).await;
    assert!(!kinds(&evs).contains(&"tool_call_confirmation"));
    assert_eq!(h.calls.lock().unwrap().len(), 1);

    let (t, h) = echo_tool("write", false);
    let p = FakeProvider::with_scripts("p/m", vec![call("c1", "write", "{}"), text("ok")]);
    let rt = runtime(
        Agent::builder("root", "")
            .with_model(p)
            .with_tools([t])
            .build(),
    );
    let sess = Session::new()
        .with_user_message("go")
        .with_non_interactive(true)
        .shared();
    run(&rt, &sess).await;
    assert!(h.calls.lock().unwrap().is_empty());
    assert_eq!(
        tool_outputs(&sess),
        vec![(
            "Tool 'write' requires user confirmation but the session is non-interactive.".into(),
            true
        )]
    );

    let (t, h) = echo_tool("write", false);
    let p = FakeProvider::with_scripts("p/m", vec![call("c1", "write", "{}"), text("ok")]);
    let rt = runtime(
        Agent::builder("root", "")
            .with_model(p)
            .with_tools([t])
            .build(),
    );
    let sess = Session::new()
        .with_user_message("go")
        .with_safety_policy(SafetyPolicy::Restricted)
        .shared();
    run(&rt, &sess).await;
    assert!(h.calls.lock().unwrap().is_empty());
    assert!(tool_outputs(&sess)[0].0.contains("restricted safety mode"));
}

// Cancelling while a tool waits for confirmation records a cancellation and stops.
#[tokio::test]
async fn cancel_while_waiting_for_confirmation() {
    let (t, h) = echo_tool("write", false);
    let p = FakeProvider::with_scripts("p/m", vec![call("c1", "write", "{}"), text("ok")]);
    let rt = runtime(
        Agent::builder("root", "")
            .with_model(p.clone())
            .with_tools([t])
            .build(),
    );
    let sess = Session::new().with_user_message("go").shared();
    let ctx = Context::background();
    let mut rx = rt.run_stream(&ctx, sess.clone());
    let mut last = None;
    while let Some(e) = rx.recv().await {
        if matches!(e, Event::ToolCallConfirmation { .. }) {
            ctx.cancel.cancel();
        }
        last = Some(e);
    }
    assert!(h.calls.lock().unwrap().is_empty());
    assert_eq!(
        tool_outputs(&sess),
        vec![("The tool call was canceled by the user.".into(), true)]
    );
    // Go keeps the last turn's reason ("continue"): the loop exits at the
    // next iteration's cancellation check.
    assert!(
        matches!(last, Some(Event::StreamStopped { ref reason, .. }) if reason == "continue"),
        "{last:?}"
    );
    assert_eq!(p.call_count(), 1, "no model call after cancellation");
}

#[tokio::test(start_paused = true)]
async fn cancel_during_slow_tool() {
    let h = FnHandler::slow(Duration::from_secs(30), |_| {
        Ok(ToolCallResult::success("late"))
    });
    let t = tool_with_handler("slow", true, h);
    let p = FakeProvider::with_scripts("p/m", vec![call("c1", "slow", "{}"), text("ok")]);
    let rt = runtime(
        Agent::builder("root", "")
            .with_model(p)
            .with_tools([t])
            .build(),
    );
    let sess = Session::new().with_user_message("go").shared();
    let ctx = Context::background();
    let mut rx = rt.run_stream(&ctx, sess.clone());
    while let Some(e) = rx.recv().await {
        if matches!(e, Event::ToolCall { .. }) {
            ctx.cancel.cancel();
        }
    }
    assert_eq!(
        tool_outputs(&sess),
        vec![("The tool call was canceled by the user.".into(), true)]
    );
}

// Go TestLoopDetector integration: identical batches terminate the run.
#[tokio::test]
async fn degenerate_loop_is_detected() {
    let (t, h) = echo_tool("poll", true);
    let p = FakeProvider::with_scripts("p/m", vec![call("c", "poll", r#"{"q":1}"#)]);
    let rt = runtime(
        Agent::builder("root", "")
            .with_model(p)
            .with_tools([t])
            .build(),
    );
    let sess = Session::new()
        .with_user_message("go")
        .with_max_consecutive_tool_calls(3)
        .shared();
    let evs = run(&rt, &sess).await;
    assert_eq!(h.calls.lock().unwrap().len(), 3);
    let err = evs.iter().find_map(|e| match e {
        Event::Error { error, code, .. } => Some((error.clone(), code.clone())),
        _ => None,
    });
    let (msg, code) = err.unwrap();
    assert_eq!(code, "loop_detected");
    assert!(msg.starts_with("Agent terminated: detected 3 consecutive identical calls to poll."));
    assert!(
        matches!(evs.last(), Some(Event::StreamStopped { reason, .. }) if reason == "loop_detected")
    );
}

// Go loop_steps_test.go: non-interactive auto-stop at max iterations.
#[tokio::test]
async fn max_iterations_non_interactive_auto_stops() {
    let (t, _) = echo_tool("step", true);
    let p = FakeProvider::with_scripts(
        "p/m",
        vec![
            call("1", "step", "1"),
            call("2", "step", "2"),
            call("3", "step", "3"),
        ],
    );
    let rt = runtime(
        Agent::builder("root", "")
            .with_model(p.clone())
            .with_tools([t])
            .build(),
    );
    let sess = Session::new()
        .with_user_message("go")
        .with_max_iterations(2)
        .with_non_interactive(true)
        .shared();
    let evs = run(&rt, &sess).await;
    assert!(
        evs.iter()
            .any(|e| matches!(e, Event::MaxIterationsReached { max_iterations: 2 }))
    );
    assert_eq!(p.call_count(), 2);
    assert_eq!(
        sess.read().unwrap().get_last_assistant_message_content(),
        "Execution stopped after reaching the configured max_iterations limit (2)."
    );
    assert!(
        matches!(evs.last(), Some(Event::StreamStopped { reason, .. }) if reason == "max_iterations")
    );
}

#[tokio::test]
async fn max_iterations_interactive_approve_extends_reject_stops() {
    let (t, _) = echo_tool("step", true);
    let scripts = vec![
        call("1", "step", "1"),
        call("2", "step", "2"),
        text("finally"),
    ];
    let p = FakeProvider::with_scripts("p/m", scripts.clone());
    let rt = runtime(
        Agent::builder("root", "")
            .with_model(p.clone())
            .with_tools([t.clone()])
            .build(),
    );
    let sess = Session::new()
        .with_user_message("go")
        .with_max_iterations(1)
        .shared();
    let mut rx = rt.run_stream(&Context::background(), sess.clone());
    while let Some(e) = rx.recv().await {
        if matches!(e, Event::MaxIterationsReached { .. }) {
            rt.resume(&Context::background(), ResumeRequest::approve());
        }
    }
    assert_eq!(
        sess.read().unwrap().get_last_assistant_message_content(),
        "finally"
    );

    let p = FakeProvider::with_scripts("p/m", scripts);
    let rt = runtime(
        Agent::builder("root", "")
            .with_model(p.clone())
            .with_tools([t])
            .build(),
    );
    let sess = Session::new()
        .with_user_message("go")
        .with_max_iterations(1)
        .shared();
    let mut rx = rt.run_stream(&Context::background(), sess.clone());
    while let Some(e) = rx.recv().await {
        if matches!(e, Event::MaxIterationsReached { .. }) {
            rt.resume(&Context::background(), ResumeRequest::reject(""));
        }
    }
    assert_eq!(p.call_count(), 1);
    assert!(
        sess.read()
            .unwrap()
            .get_last_assistant_message_content()
            .starts_with("Execution stopped after reaching")
    );
}

#[tokio::test]
async fn empty_response_warns_and_refusal_warns() {
    let p = FakeProvider::with_scripts(
        "p/m",
        vec![Script::Stream(
            StreamBuilder::new().add_stop_with_usage(1, 0),
        )],
    );
    let rt = runtime(Agent::builder("root", "").with_model(p).build());
    let evs = run(&rt, &Session::new().with_user_message("q").shared()).await;
    assert!(evs.iter().any(|e| matches!(e, Event::Warning { message, .. }
        if message == "Model p/m returned an empty response (stop reason: stop). Send a follow-up to continue if the task is unfinished.")));
    assert!(evs.iter().any(|e| matches!(
        e,
        Event::TokenUsage {
            assistant_message_empty: true,
            ..
        }
    )));

    let p = FakeProvider::with_scripts(
        "p/m",
        vec![Script::Stream(StreamBuilder::new().add_refusal())],
    );
    let rt = runtime(Agent::builder("root", "").with_model(p).build());
    let evs = run(&rt, &Session::new().with_user_message("q").shared()).await;
    assert!(
        evs.iter()
            .any(|e| matches!(e, Event::Warning { message, .. }
        if message == "Model p/m refused to respond (stop reason: refusal)."))
    );
}

#[test]
fn empty_turn_warning_variants() {
    use crate::runtime::streaming::StreamResult;
    let r = StreamResult {
        reasoning_content: "thinking".into(),
        ..Default::default()
    };
    assert!(
        super::empty_turn_warning(&r, false, "m", FinishReason::Stop)
            .contains("produced only reasoning")
    );
    let r = StreamResult::default();
    assert!(
        super::empty_turn_warning(&r, true, "m", FinishReason::Stop).contains("after using tools")
    );
    assert!(
        super::empty_turn_warning(&r, true, "m", FinishReason::Length)
            .contains("returned an empty response")
    );
}

// Steer + follow-up queues.
#[tokio::test]
async fn follow_up_gets_its_own_turn_and_steer_is_drained() {
    let p = FakeProvider::with_scripts("p/m", vec![text("first"), text("second")]);
    let rt = runtime(Agent::builder("root", "").with_model(p.clone()).build());
    let ctx = Context::background();
    rt.follow_up(
        &ctx,
        QueuedMessage {
            content: "and then?".into(),
            ..Default::default()
        },
    )
    .unwrap();
    rt.steer(
        &ctx,
        QueuedMessage {
            content: "urgent".into(),
            ..Default::default()
        },
    )
    .unwrap();
    assert_eq!(rt.queue_status().steer_depth, 1);
    let sess = Session::new().with_user_message("q").shared();
    run(&rt, &sess).await;
    let users = sess.read().unwrap().get_last_user_messages(3);
    assert!(users.contains(&"urgent".to_string()));
    assert!(users.contains(&"and then?".to_string()));
    assert_eq!(p.call_count(), 2);
    assert_eq!(rt.queue_status().followup_depth, 0);
}

#[test]
fn queues_report_full() {
    let p = FakeProvider::with_scripts("p/m", vec![]);
    let rt = runtime(Agent::builder("root", "").with_model(p).build());
    let ctx = Context::background();
    for _ in 0..5 {
        rt.steer(&ctx, QueuedMessage::default()).unwrap();
    }
    assert_eq!(
        rt.steer(&ctx, QueuedMessage::default())
            .unwrap_err()
            .to_string(),
        "steer queue full"
    );
    assert!(rt.toggle_pause(&ctx).unwrap());
    assert!(!rt.toggle_pause(&ctx).unwrap());
}

// Go TestRecallUsesSteerWhileRootStreamActive (runtime_test.go): while a
// root stream is active, a recall steers into the live queue and the
// embedder handler is not consulted.
#[test]
fn recall_uses_steer_while_root_stream_active() {
    let p = FakeProvider::with_scripts("p/m", vec![]);
    let q = Arc::new(InMemoryMessageQueue::new(1));
    let rt = LocalRuntime::builder(Team::new(vec![
        Agent::builder("root", "").with_model(p).build(),
    ]))
    .with_session_compaction(false)
    .with_steer_queue(q.clone())
    .build()
    .unwrap();
    rt.inner.active_root_streams.store(1, Ordering::SeqCst);
    let called = Arc::new(AtomicBool::new(false));
    let seen = called.clone();
    rt.set_recall_handler(Some(Arc::new(move |_: Context, _: QueuedMessage| {
        seen.store(true, Ordering::SeqCst);
        true
    })));
    let ctx = Context::background();
    rt.recall(
        &ctx,
        QueuedMessage {
            content: "job finished".into(),
            ..Default::default()
        },
    )
    .unwrap();
    assert!(
        !called.load(Ordering::SeqCst),
        "handler must not run while a root stream is active"
    );
    let got = q.dequeue(&ctx).expect("recall steered into the queue");
    assert_eq!(
        got,
        QueuedMessage {
            content: "job finished".into(),
            recall: true,
            ..Default::default()
        }
    );
}

// Go TestRecallHandlerReceivesRecallProvenance (runtime_test.go): with no
// root stream active the recall goes to the embedder handler carrying the
// recall provenance flag; also pins Go `WithRecall`/`IsRecall`.
#[test]
fn recall_handler_receives_recall_provenance() {
    let p = FakeProvider::with_scripts("p/m", vec![]);
    let rt = runtime(Agent::builder("root", "").with_model(p).build());
    let got: Arc<Mutex<Option<QueuedMessage>>> = Arc::new(Mutex::new(None));
    let sink = got.clone();
    rt.set_recall_handler(Some(Arc::new(move |_: Context, msg: QueuedMessage| {
        *sink.lock().unwrap() = Some(msg);
        true
    })));
    let ctx = Context::background();
    rt.recall(
        &ctx,
        QueuedMessage {
            content: "job finished".into(),
            ..Default::default()
        },
    )
    .unwrap();
    assert_eq!(
        got.lock().unwrap().clone(),
        Some(QueuedMessage {
            content: "job finished".into(),
            recall: true,
            ..Default::default()
        })
    );

    let ctx = with_recall(&ctx, true);
    assert!(is_recall(&ctx));
    assert!(!is_recall(&with_recall(&ctx, false)));
}

// Compaction: threshold trigger before the model call.
#[tokio::test]
async fn proactive_compaction_at_threshold() {
    let p = FakeProvider::with_scripts("p/m", vec![text("summary of it"), text("answer")]);
    let a = Agent::builder("root", "").with_model(p.clone()).build();
    let rt = LocalRuntime::builder(Team::new(vec![a]))
        .with_model_store(Arc::new(Store(10_000)))
        .build()
        .unwrap();
    let mut s = Session::new();
    for i in 0..3 {
        s.add_message(crate::session::Message::user(format!("question {i}")));
        s.add_message(crate::session::Message::agent(
            "root",
            ruagent_core::chat::Message::assistant(format!("answer {i}")),
        ));
    }
    s.add_message(crate::session::Message::user("latest"));
    s.set_usage(9_500, 100);
    let sess = s.shared();
    let evs = run(&rt, &sess).await;
    let statuses: Vec<_> = evs
        .iter()
        .filter_map(|e| match e {
            Event::SessionCompaction {
                status, outcome, ..
            } => Some((status.clone(), outcome.clone())),
            _ => None,
        })
        .collect();
    assert_eq!(
        statuses,
        vec![
            ("started".into(), "".into()),
            ("completed".into(), "applied".into())
        ]
    );
    assert!(
        evs.iter().any(
            |e| matches!(e, Event::SessionSummary { summary, .. } if summary == "summary of it")
        )
    );
    assert_eq!(sess.read().unwrap().last_summary(), "summary of it");
    // The answering call sees the summary, not the full history.
    let calls = p.calls.lock().unwrap();
    assert!(
        calls[1]
            .iter()
            .any(|m| m.content == "Session Summary: summary of it")
    );
}

#[tokio::test]
async fn overflow_triggers_compaction_and_retry_once() {
    let overflow = || {
        Script::fail_with(|| {
            to_error(ContextOverflowError::wrap(
                "prompt is too long: 300000 tokens > 200000 maximum",
            ))
        })
    };
    let p = FakeProvider::with_scripts(
        "p/m",
        vec![overflow(), text("summary"), text("after compaction")],
    );
    let a = Agent::builder("root", "")
        .with_model(p.clone())
        .with_fallback_retries(-1)
        .build();
    let rt = LocalRuntime::builder(Team::new(vec![a]))
        .with_model_store(Arc::new(Store(100_000)))
        .build()
        .unwrap();
    let mut s = Session::new();
    s.add_message(crate::session::Message::user("old"));
    s.add_message(crate::session::Message::agent(
        "root",
        ruagent_core::chat::Message::assistant("old answer"),
    ));
    s.add_message(crate::session::Message::user("new"));
    let sess = s.shared();
    let evs = run(&rt, &sess).await;
    assert!(evs.iter().any(|e| matches!(e, Event::Warning { message, .. } if message.contains("exceeded the model's context window"))));
    assert_eq!(
        sess.read().unwrap().get_last_assistant_message_content(),
        "after compaction"
    );

    // Exhausted (0 allowed): the overflow surfaces with its code.
    let p = FakeProvider::with_scripts("p/m", vec![overflow()]);
    let a = Agent::builder("root", "")
        .with_model(p)
        .with_fallback_retries(-1)
        .build();
    let rt = LocalRuntime::builder(Team::new(vec![a]))
        .with_max_overflow_compactions(0)
        .build()
        .unwrap();
    let evs = run(&rt, &Session::new().with_user_message("x").shared()).await;
    assert!(
        evs.iter()
            .any(|e| matches!(e, Event::Error { code, .. } if code == "context_exceeded"))
    );
}

// Delegation: transfer_task runs the child and returns its answer.
#[tokio::test]
async fn transfer_task_runs_sub_agent() {
    let child_p = FakeProvider::with_scripts("p/child", vec![text("child result")]);
    let child = Agent::builder("librarian", "find books")
        .with_description("Library agent")
        .with_model(child_p.clone())
        .build();
    let transfer = Tool {
        name: "transfer_task".into(),
        runtime_handler: "transfer_task".into(),
        delegation: true,
        annotations: ruagent_core::tools::ToolAnnotations {
            read_only_hint: Some(true),
            ..Default::default()
        },
        ..Default::default()
    };
    let root_p = FakeProvider::with_scripts(
        "p/root",
        vec![
            call(
                "t1",
                "transfer_task",
                r#"{"agent":"librarian","task":"find X","expected_output":"a title"}"#,
            ),
            text("root done"),
        ],
    );
    let root = Agent::builder("root", "")
        .with_model(root_p.clone())
        .with_sub_agents([child.clone()])
        .with_tools([transfer])
        .build();
    let rt = runtime_team(vec![root, child]);
    let sess = Session::new().with_user_message("get X").shared();
    let evs = run(&rt, &sess).await;

    assert_eq!(tool_outputs(&sess)[0], ("child result".to_string(), false));
    assert!(
        evs.iter()
            .any(|e| matches!(e, Event::SubSessionCompleted { .. }))
    );
    assert!(evs.iter().any(|e| matches!(e, Event::AgentSwitching { switching: true, to_agent, .. } if to_agent == "librarian")));
    let child_sys = &child_p.calls.lock().unwrap()[0];
    assert!(
        child_sys
            .iter()
            .any(|m| m.content.contains("<task>\nfind X\n</task>"))
    );
    assert_eq!(child_sys.last().unwrap().content, "Please proceed.");
    assert_eq!(
        sess.read().unwrap().get_last_assistant_message_content(),
        "root done"
    );
    assert_eq!(rt.current_agent_name(&Context::background()), "root");
    // Exactly one stream_stopped per stream: the child's and the root's.
    assert_eq!(
        kinds(&evs)
            .iter()
            .filter(|k| **k == "stream_stopped")
            .count(),
        2
    );
}

#[tokio::test]
async fn transfer_task_rejects_unknown_target() {
    let transfer = Tool {
        name: "transfer_task".into(),
        runtime_handler: "transfer_task".into(),
        annotations: ruagent_core::tools::ToolAnnotations {
            read_only_hint: Some(true),
            ..Default::default()
        },
        ..Default::default()
    };
    let p = FakeProvider::with_scripts(
        "p/root",
        vec![
            call("t1", "transfer_task", r#"{"agent":"nobody","task":"x"}"#),
            text("ok"),
        ],
    );
    let rt = runtime(
        Agent::builder("root", "")
            .with_model(p)
            .with_tools([transfer])
            .build(),
    );
    let sess = Session::new().with_user_message("go").shared();
    run(&rt, &sess).await;
    assert_eq!(
        tool_outputs(&sess)[0].0,
        "Agent root cannot transfer task to nobody: target agent not in sub-agents list. No agents are configured in this list."
    );
}

#[tokio::test]
async fn handoff_switches_agent_for_next_turn() {
    let b_p = FakeProvider::with_scripts("p/b", vec![text("b speaking")]);
    let b = Agent::builder("b", "").with_model(b_p.clone()).build();
    let handoff = Tool {
        name: "handoff".into(),
        runtime_handler: "handoff".into(),
        annotations: ruagent_core::tools::ToolAnnotations {
            read_only_hint: Some(true),
            ..Default::default()
        },
        ..Default::default()
    };
    let a_p = FakeProvider::with_scripts("p/a", vec![call("h", "handoff", r#"{"agent":"b"}"#)]);
    let a = Agent::builder("a", "")
        .with_model(a_p)
        .with_handoffs([b.clone()])
        .with_tools([handoff])
        .build();
    let rt = runtime_team(vec![a, b]);
    let sess = Session::new().with_user_message("go").shared();
    run(&rt, &sess).await;
    assert_eq!(rt.current_agent_name(&Context::background()), "b");
    assert_eq!(
        sess.read().unwrap().get_last_assistant_message_content(),
        "b speaking"
    );
    assert!(
        tool_outputs(&sess)[0]
            .0
            .starts_with("The agent a handed off the conversation to you.")
    );
}

fn runtime_team(agents: Vec<Arc<Agent>>) -> LocalRuntime {
    LocalRuntime::builder(Team::new(agents))
        .with_session_compaction(false)
        .build()
        .unwrap()
}

// Hooks: a recording dispatcher that can block chosen events.
#[derive(Default)]
struct Hooks {
    seen: Mutex<Vec<String>>,
    block: Vec<&'static str>,
    pre_tool: Option<crate::runtime::hooks::Decision>,
}

#[async_trait]
impl HookDispatcher for Hooks {
    async fn dispatch(&self, _: &Context, _: &Agent, event: &str, _: Input) -> Option<HookResult> {
        self.seen.lock().unwrap().push(event.into());
        if self.block.contains(&event) {
            return Some(HookResult {
                allowed: false,
                message: format!("blocked {event}"),
                ..Default::default()
            });
        }
        if event == "pre_tool_use" {
            return self.pre_tool.map(|d| HookResult {
                decision: d,
                ..Default::default()
            });
        }
        None
    }
}

#[tokio::test]
async fn lifecycle_hooks_fire_in_order() {
    let (t, _) = echo_tool("echo", true);
    let p = FakeProvider::with_scripts("p/m", vec![call("c", "echo", "{}"), text("ok")]);
    let h = Arc::new(Hooks::default());
    let rt = LocalRuntime::builder(Team::new(vec![
        Agent::builder("root", "")
            .with_model(p)
            .with_tools([t])
            .build(),
    ]))
    .with_hooks(h.clone())
    .build()
    .unwrap();
    run(&rt, &Session::new().with_user_message("q").shared()).await;
    let seen = h.seen.lock().unwrap().clone();
    let first = |e: &str| {
        seen.iter()
            .position(|x| x == e)
            .unwrap_or_else(|| panic!("{e} missing: {seen:?}"))
    };
    assert!(first("session_start") < first("user_prompt_submit"));
    assert!(first("turn_start") < first("before_llm_call"));
    assert!(first("before_llm_call") < first("after_llm_call"));
    assert!(first("pre_tool_use") < first("post_tool_use"));
    assert!(first("stop") < first("session_end"));
    assert_eq!(seen.iter().filter(|e| *e == "turn_end").count(), 2);
    assert_eq!(seen.last().unwrap(), "on_user_input");
}

#[tokio::test]
async fn blocking_hooks_stop_the_run() {
    for (event, model_calls) in [
        ("user_prompt_submit", 0),
        ("before_llm_call", 0),
        ("post_tool_use", 1),
    ] {
        let (t, _) = echo_tool("echo", true);
        let p = FakeProvider::with_scripts("p/m", vec![call("c", "echo", "{}"), text("ok")]);
        let h = Arc::new(Hooks {
            block: vec![event],
            ..Default::default()
        });
        let rt = LocalRuntime::builder(Team::new(vec![
            Agent::builder("root", "")
                .with_model(p.clone())
                .with_tools([t])
                .build(),
        ]))
        .with_hooks(h)
        .build()
        .unwrap();
        let evs = run(&rt, &Session::new().with_user_message("q").shared()).await;
        assert_eq!(p.call_count(), model_calls, "{event}");
        assert!(
            evs.iter().any(|e| matches!(e, Event::Error { code, error, .. } if code == "hook_blocked" && error == &format!("blocked {event}"))),
            "{event}: {:?}",
            kinds(&evs)
        );
    }
}

#[tokio::test]
async fn pre_tool_use_hook_can_allow_deny_or_ask() {
    use crate::runtime::hooks::Decision;
    // Allow skips the prompt for a non-read-only tool.
    let (t, h) = echo_tool("write", false);
    let p = FakeProvider::with_scripts("p/m", vec![call("c", "write", "{}"), text("ok")]);
    let rt = LocalRuntime::builder(Team::new(vec![
        Agent::builder("root", "")
            .with_model(p)
            .with_tools([t])
            .build(),
    ]))
    .with_hooks(Arc::new(Hooks {
        pre_tool: Some(Decision::Allow),
        ..Default::default()
    }))
    .build()
    .unwrap();
    let evs = run(&rt, &Session::new().with_user_message("q").shared()).await;
    assert!(!kinds(&evs).contains(&"tool_call_confirmation"));
    assert_eq!(h.calls.lock().unwrap().len(), 1);

    // Blocking pre_tool_use denies with a hook_blocked event.
    let (t, h) = echo_tool("write", false);
    let p = FakeProvider::with_scripts("p/m", vec![call("c", "write", "{}"), text("ok")]);
    let rt = LocalRuntime::builder(Team::new(vec![
        Agent::builder("root", "")
            .with_model(p)
            .with_tools([t])
            .build(),
    ]))
    .with_hooks(Arc::new(Hooks {
        block: vec!["pre_tool_use"],
        ..Default::default()
    }))
    .build()
    .unwrap();
    let sess = Session::new().with_user_message("q").shared();
    let evs = run(&rt, &sess).await;
    assert!(kinds(&evs).contains(&"hook_blocked"));
    assert!(h.calls.lock().unwrap().is_empty());
    assert!(tool_outputs(&sess)[0].0.contains("blocked pre_tool_use"));
}

// Approval seam (Go WithToolApproval): the embedder answers instead of the user.
struct AutoAnswer(AtomicUsize);
#[async_trait]
impl crate::runtime::toolexec::Approval for AutoAnswer {
    async fn answer(
        &self,
        _: &Context,
        req: crate::runtime::toolexec::ApprovalRequest<'_>,
    ) -> Option<crate::runtime::toolexec::PermissionDecision> {
        self.0.fetch_add(1, Ordering::SeqCst);
        Some(crate::runtime::toolexec::PermissionDecision {
            outcome: crate::runtime::toolexec::PermissionOutcome::Allow,
            reason: crate::runtime::toolexec::PermissionReason::Approver,
            source: format!("client:{}", req.tool.name),
        })
    }
}

#[tokio::test]
async fn embedder_approval_answers_prompt() {
    let (t, h) = echo_tool("write", false);
    let p = FakeProvider::with_scripts("p/m", vec![call("c", "write", "{}"), text("ok")]);
    let ap = Arc::new(AutoAnswer(AtomicUsize::new(0)));
    let rt = LocalRuntime::builder(Team::new(vec![
        Agent::builder("root", "")
            .with_model(p)
            .with_tools([t])
            .build(),
    ]))
    .with_tool_approval(ap.clone())
    .build()
    .unwrap();
    let evs = run(&rt, &Session::new().with_user_message("q").shared()).await;
    assert!(!kinds(&evs).contains(&"tool_call_confirmation"));
    assert_eq!(h.calls.lock().unwrap().len(), 1);
    assert_eq!(ap.0.load(Ordering::SeqCst), 1);
}

// Concurrency: several sessions run on one runtime at once.
#[tokio::test]
async fn concurrent_sessions_are_independent() {
    let p = FakeProvider::with_scripts("p/m", vec![text("same")]);
    let rt = runtime(Agent::builder("root", "").with_model(p.clone()).build());
    let sessions: Vec<_> = (0..8)
        .map(|i| Session::new().with_user_message(format!("q{i}")).shared())
        .collect();
    let futs = sessions.iter().map(|s| run(&rt, s));
    let all = futures::future::join_all(futs).await;
    for (evs, s) in all.iter().zip(&sessions) {
        let sid = s.read().unwrap().id.clone();
        assert!(evs.iter().all(|e| match e {
            Event::StreamStopped { session_id, .. } | Event::StreamStarted { session_id, .. } =>
                *session_id == sid,
            _ => true,
        }));
        assert_eq!(
            s.read().unwrap().get_last_assistant_message_content(),
            "same"
        );
    }
    assert_eq!(p.call_count(), 8);
}

#[tokio::test]
async fn messages_are_persisted_to_store() {
    let p = FakeProvider::with_scripts("p/m", vec![text("stored")]);
    let rt = runtime(Agent::builder("root", "").with_model(p).build());
    let sess = Session::new().with_user_message("q").shared();
    run(&rt, &sess).await;
    let id = sess.read().unwrap().id.clone();
    let stored = rt.session_store().get_session(&id).await.unwrap();
    let msgs = stored.get_all_messages();
    assert_eq!(msgs.len(), 2);
    assert_eq!(msgs[1].message.content, "stored");
}

#[tokio::test]
async fn startup_info_once_until_reset() {
    let p = FakeProvider::with_scripts("p/m", vec![]);
    let rt = runtime(
        Agent::builder("root", "")
            .with_description("d")
            .with_model(p)
            .build(),
    );
    let ctx = Context::background();
    let sess = Session::new().shared();
    let (sink, rx) = crate::runtime::EventSink::channel();
    rt.emit_startup_info(&ctx, &sess, &sink).await;
    rt.emit_startup_info(&ctx, &sess, &sink).await;
    rt.reset_startup_info();
    rt.emit_startup_info(&ctx, &sess, &sink).await;
    drop(sink);
    let evs = collect(rx).await;
    assert_eq!(kinds(&evs).iter().filter(|k| **k == "team_info").count(), 2);
    assert!(evs.iter().any(|e| matches!(e, Event::AgentInfo { model, description, .. } if model == "p/m" && description == "d")));
}

#[tokio::test]
async fn set_current_agent_validates() {
    let p = FakeProvider::with_scripts("p/m", vec![]);
    let rt = runtime_team(vec![
        Agent::builder("root", "").with_model(p.clone()).build(),
        Agent::builder("other", "").with_model(p).build(),
    ]);
    let ctx = Context::background();
    rt.set_current_agent(&ctx, "other").unwrap();
    assert_eq!(rt.current_agent_info(&ctx).name, "other");
    assert!(rt.set_current_agent(&ctx, "missing").is_err());
}

// Go TestRecordAssistantMessage_SealsProviderState (provider_state_test.go).
// SealsAfterMedia stays pending: core has no media deltas.
#[tokio::test]
async fn record_assistant_message_seals_provider_state() {
    use ruagent_core::chat::{
        Message, MessageDelta, MessageRole, MessageStreamChoice, MessageStreamResponse,
        ProviderState, Usage, replayable_provider_state, visible_content_hash,
    };
    let state = ProviderState {
        provider: "anthropic".into(),
        message_id: "msg_1".into(),
        content: serde_json::json!([
            {"type": "thinking", "thinking": "t", "signature": "s"},
            {"type": "text", "text": "Hello"}
        ]),
        ..Default::default()
    };
    let stream = StreamBuilder::new()
        .add_reasoning("t")
        .add_content("Hello")
        .add_raw(MessageStreamResponse {
            choices: vec![MessageStreamChoice {
                finish_reason: Some(FinishReason::Stop),
                delta: MessageDelta {
                    provider_state: Some(state),
                    ..Default::default()
                },
                ..Default::default()
            }],
            usage: Some(Usage {
                input_tokens: 1,
                output_tokens: 1,
                ..Default::default()
            }),
            ..Default::default()
        });
    let p = FakeProvider::with_scripts("test/mock-model", vec![Script::Stream(stream)]);
    let rt = runtime(Agent::builder("root", "").with_model(p).build());
    let sess = Session::new().with_user_message("Hi").shared();
    run(&rt, &sess).await;

    let last = sess
        .read()
        .unwrap()
        .get_all_messages()
        .pop()
        .unwrap()
        .message;
    assert_eq!(last.role, MessageRole::Assistant);
    let ps = last
        .provider_state
        .as_ref()
        .expect("provider state attached");
    assert_eq!(ps.content_hash, visible_content_hash(&last));
    assert!(replayable_provider_state(&last, "anthropic").is_some());

    // Persistence round trip keeps the state replayable; a later edit does not.
    let mut restored: Message =
        serde_json::from_value(serde_json::to_value(&last).unwrap()).unwrap();
    assert!(replayable_provider_state(&restored, "anthropic").is_some());
    restored.content = "Hello, edited".into();
    assert!(replayable_provider_state(&restored, "anthropic").is_none());
}

// Go client_tools_test.go TestRunStream_ClientToolCallsEndTheRun: a turn
// that calls a client tool and a server tool runs the server tool, records
// no result for the client call and stops for the client to answer; the
// next run sends the model the answer it was given.
#[tokio::test]
async fn run_stream_client_tool_calls_end_the_run() {
    let (mut server_tool, ran) = echo_tool("lookup", false);
    server_tool.parameters = serde_json::json!({"type": "object"});
    let p = FakeProvider::with_scripts(
        "test/mock-model",
        vec![
            Script::Stream(
                StreamBuilder::new()
                    .add_tool_call_name("c1", "pick_date")
                    .add_tool_call_arguments("c1", "{}")
                    .add_tool_call_name("s1", "lookup")
                    .add_tool_call_arguments("s1", "{}")
                    .add_tool_call_stop_with_usage(1, 1),
            ),
            Script::Stream(StreamBuilder::new().add_content("done").add_stop_with_usage(1, 1)),
        ],
    );
    let a = Agent::builder("root", "test")
        .with_model(p.clone())
        .with_tools([server_tool])
        .build();
    let rt = LocalRuntime::builder(Team::new(vec![a]))
        .with_session_compaction(false)
        .with_model_store(Arc::new(Store(100_000)))
        .build()
        .unwrap();

    let mut s = Session::new().with_user_message("when?");
    s.non_interactive = true;
    s.tools_approved = true;
    s.client_tools = vec![
        Tool {
            name: "pick_date".into(),
            description: "Ask the user for a date".into(),
            ..Default::default()
        },
        Tool {
            name: "lookup".into(),
            description: "shadowed by the agent tool".into(),
            ..Default::default()
        },
    ];
    let sess = s.shared();

    let evs = run(&rt, &sess).await;
    let mut stopped = None;
    let mut client_calls = Vec::new();
    for e in &evs {
        match e {
            Event::Error { .. } => panic!("unexpected error event: {e:?}"),
            Event::ToolCall {
                tool_call,
                tool_definition,
                ..
            } if tool_definition.client_executed => client_calls.push(tool_call.id.clone()),
            Event::ToolCallResponse { tool_call_id, .. } => {
                assert_ne!(tool_call_id, "c1", "the client answers its call")
            }
            Event::StreamStopped { reason, .. } => stopped = Some(reason.clone()),
            _ => {}
        }
    }

    assert_eq!(stopped.as_deref(), Some(super::super::loop_steps::TURN_END_REASON_CLIENT_TOOL_CALLS));
    assert_eq!(client_calls, ["c1"]);
    assert_eq!(ran.calls.lock().unwrap().len(), 1, "the server tool of the batch runs");
    {
        let offered = p.tools_seen.lock().unwrap();
        assert_eq!(offered.len(), 1);
        let names: Vec<_> = offered[0].iter().map(|t| t.name.as_str()).collect();
        assert_eq!(names, ["lookup", "pick_date"]);
        assert!(offered[0][0].handler.is_some(), "the agent tool keeps its name");
        assert_eq!(
            offered[0][1].parameters,
            serde_json::json!({"type": "object", "properties": {}})
        );
    }

    let results: Vec<String> = sess
        .read()
        .unwrap()
        .get_all_messages()
        .into_iter()
        .filter(|m| m.message.role == MessageRole::Tool)
        .map(|m| m.message.tool_call_id)
        .collect();
    assert_eq!(results, ["s1"]);

    sess.write()
        .unwrap()
        .add_message(crate::session::Message::agent(
            "root",
            ChatMessage {
                role: MessageRole::Tool,
                tool_call_id: "c1".into(),
                content: "2026-12-25".into(),
                ..Default::default()
            },
        ));
    let evs = run(&rt, &sess).await;
    let stopped = evs.iter().rev().find_map(|e| match e {
        Event::StreamStopped { reason, .. } => Some(reason.clone()),
        _ => None,
    });
    assert_eq!(stopped.as_deref(), Some(super::super::loop_steps::TURN_END_REASON_NORMAL));
    let calls = p.calls.lock().unwrap();
    assert_eq!(calls.len(), 2);
    let mut answer = None;
    for m in &calls[1] {
        if m.role == MessageRole::Tool && m.tool_call_id == "c1" {
            answer = Some(m.clone());
        }
        assert_ne!(m.content, "No result provided");
    }
    assert_eq!(answer.expect("the client's answer is sent").content, "2026-12-25");
}

// Go client_tools_test.go TestClientTools_NotOfferedToSubSessions: client
// tools are offered to the session they were given to only.
#[test]
fn client_tools_not_offered_to_sub_sessions() {
    let mut parent = Session::new();
    parent.client_tools = vec![Tool {
        name: "pick_date".into(),
        ..Default::default()
    }];
    let child = Session::new().with_parent_id(parent.id.clone());
    assert!(child.client_tools.is_empty());
    assert!(super::append_client_tools(Vec::new(), child.client_tools.clone()).is_empty());
}
