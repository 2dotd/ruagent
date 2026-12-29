//! Ported from docker-agent `pkg/runtime/toolexec/dispatcher_test.go`,
//! `approval_test.go`, `tool_cancel_test.go` (core cases).

use std::sync::Mutex as StdMutex;

use super::*;
use crate::session::Session;
use crate::testutil::{FnHandler, tool_with_handler};

#[derive(Default)]
struct Rec {
    events: StdMutex<Vec<Event>>,
}

#[async_trait]
impl Emitter for Rec {
    fn emit(&self, e: Event) {
        self.events.lock().unwrap().push(e);
    }
    async fn add_message(&self, _: &Context, sess: &SharedSession, msg: session::Message, _: &str) {
        sess.write().unwrap().add_message(msg);
    }
}

fn dispatcher(em: Arc<Rec>) -> Dispatcher {
    Dispatcher {
        agent: Agent::new("root", ""),
        emitter: em,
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
    }
}

/// Go `LocalRuntime.armResume`, as `toolDispatcher` wires it.
fn arm_resume() -> PrepareConfirmation {
    Arc::new(|rx| while rx.try_recv().is_ok() {})
}

/// A [`Dispatcher`] over the given resume channel (Go tests build the
/// struct with a test channel directly).
fn dispatcher_with_resume(em: Arc<Rec>, resume: Arc<ResumeChannel>) -> Dispatcher {
    Dispatcher {
        resume,
        ..dispatcher(em)
    }
}

fn outputs(sess: &SharedSession) -> Vec<String> {
    sess.read()
        .unwrap()
        .get_all_messages()
        .into_iter()
        .map(|m| m.message.content)
        .collect()
}

#[tokio::test]
async fn client_calls_are_deferred_without_result() {
    let em = Arc::new(Rec::default());
    let d = dispatcher(em.clone());
    let sess = Session::new().with_tools_approved(true).shared();
    let client = Tool {
        name: "client".into(),
        client_executed: true,
        ..Default::default()
    };
    let (stop, _) = d
        .process(
            &Context::background(),
            &sess,
            &[ToolCall::function("1", "client", "{}")],
            &[client],
        )
        .await;
    assert!(!stop);
    assert!(outputs(&sess).is_empty(), "client answers in a later run");
    assert!(matches!(
        em.events.lock().unwrap()[0],
        Event::ToolCall { .. }
    ));
}

#[tokio::test]
async fn missing_handlers_are_errors() {
    let em = Arc::new(Rec::default());
    let d = dispatcher(em);
    let sess = Session::new().with_tools_approved(true).shared();
    let no_handler = Tool {
        name: "nh".into(),
        ..Default::default()
    };
    let rt_missing = Tool {
        name: "rt".into(),
        runtime_handler: "gone".into(),
        ..Default::default()
    };
    d.process(
        &Context::background(),
        &sess,
        &[
            ToolCall::function("1", "nh", "{}"),
            ToolCall::function("2", "rt", "{}"),
        ],
        &[no_handler, rt_missing],
    )
    .await;
    let o = outputs(&sess);
    assert!(o.contains(&"Tool \"nh\" has no handler.".to_string()));
    assert!(o.contains(&"Runtime handler \"gone\" is unavailable.".to_string()));
}

#[tokio::test]
async fn session_deny_rule_blocks_even_autonomous() {
    let em = Arc::new(Rec::default());
    let d = dispatcher(em);
    let h = FnHandler::new(|_| Ok(ToolCallResult::success("x")));
    let t = tool_with_handler("shell", false, h.clone());
    let sess = Session::new()
        .with_tools_approved(true)
        .with_permissions(crate::session::PermissionsConfig {
            deny: vec!["shell".into()],
            ..Default::default()
        })
        .shared();
    d.process(
        &Context::background(),
        &sess,
        &[ToolCall::function("1", "shell", "{}")],
        &[t],
    )
    .await;
    assert!(h.calls.lock().unwrap().is_empty());
    assert_eq!(
        outputs(&sess),
        vec!["Tool 'shell' is denied by session permissions."]
    );
}

#[tokio::test]
async fn resume_queued_before_prompt_is_dropped() {
    // Go armResume, wired as PrepareConfirmation by the runtime: a stale
    // decision must not answer a new prompt. (Unit dispatchers leave the
    // callback nil — see resume_approve_runs_tool.)
    let em = Arc::new(Rec::default());
    let resume = Arc::new(ResumeChannel::default());
    let mut d = dispatcher_with_resume(em.clone(), resume.clone());
    d.prepare_confirmation = Some(arm_resume());
    assert!(resume.send(ResumeRequest::approve()));
    assert!(
        !resume.send(ResumeRequest::approve()),
        "capacity one, non-blocking"
    );
    let h = FnHandler::new(|_| Ok(ToolCallResult::success("x")));
    let t = tool_with_handler("w", false, h.clone());
    let sess = Session::new().shared();
    let ctx = Context::background();
    let c2 = ctx.clone();
    let d = Arc::new(d);
    let d2 = d.clone();
    let s2 = sess.clone();
    let task = tokio::spawn(async move {
        d2.process(&c2, &s2, &[ToolCall::function("1", "w", "{}")], &[t])
            .await
    });
    tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    assert!(
        h.calls.lock().unwrap().is_empty(),
        "stale approve was discarded"
    );
    ctx.cancel.cancel();
    task.await.unwrap();
    assert_eq!(
        outputs(&sess),
        vec!["The tool call was canceled by the user."]
    );
}

/// Go TestDispatcher_ResumeApproveRunsTool.
#[tokio::test]
async fn resume_approve_runs_tool() {
    let em = Arc::new(Rec::default());
    let resume = Arc::new(ResumeChannel::buffered(1));
    let d = dispatcher_with_resume(em.clone(), resume.clone());
    let ran = Arc::new(StdMutex::new(false));
    let ran2 = ran.clone();
    let h = FnHandler::new(move |_| {
        *ran2.lock().unwrap() = true;
        Ok(ToolCallResult::success("done"))
    });
    let t = Tool {
        name: "shell".into(),
        handler: Some(h),
        ..Default::default()
    };
    let sess = Session::new().shared();

    // Pre-approve via the resume channel before invoking Process.
    assert!(resume.send(ResumeRequest::approve()));
    d.process(
        &Context::background(),
        &sess,
        &[ToolCall::function("x", "shell", "{}")],
        &[t],
    )
    .await;

    assert!(*ran.lock().unwrap());
    let responses: Vec<(String, bool)> = em
        .events
        .lock()
        .unwrap()
        .iter()
        .filter_map(|e| match e {
            Event::ToolCallResponse {
                response, result, ..
            } => Some((response.clone(), result.as_ref().unwrap().is_error)),
            _ => None,
        })
        .collect();
    assert_eq!(responses, vec![("done".to_string(), false)]);
}

#[tokio::test]
async fn resume_verdict_side_effects() {
    let sess = Session::new().shared();
    assert_eq!(
        resume_verdict(&sess, &ResumeRequest::approve_balanced(), "t"),
        (true, APPROVAL_SOURCE_USER_APPROVED_BALANCED)
    );
    assert_eq!(
        sess.read().unwrap().get_safety_policy(),
        SafetyPolicy::Balanced
    );
    assert_eq!(
        resume_verdict(&sess, &ResumeRequest::approve_tool(""), "fallback"),
        (true, APPROVAL_SOURCE_USER_APPROVED_TOOL)
    );
    assert_eq!(
        sess.read().unwrap().permissions.as_ref().unwrap().allow,
        vec!["fallback"]
    );
    assert_eq!(
        resume_verdict(&sess, &ResumeRequest::reject("no"), "t"),
        (false, APPROVAL_SOURCE_USER_REJECTED)
    );
}

#[tokio::test]
async fn emit_output_reaches_events() {
    let em = Arc::new(Rec::default());
    let d = dispatcher(em.clone());
    struct Streamer;
    #[async_trait]
    impl ruagent_core::tools::ToolHandler for Streamer {
        async fn call(
            &self,
            ctx: &Context,
            _: &ToolCall,
            rt: &dyn ToolRuntime,
        ) -> Result<ToolCallResult> {
            assert!(rt.supports(Capability::Output));
            rt.emit_output(ctx, "partial").await;
            Ok(ToolCallResult::success("final"))
        }
    }
    let t = tool_with_handler("s", true, Arc::new(Streamer));
    let sess = Session::new().with_tools_approved(true).shared();
    d.process(
        &Context::background(),
        &sess,
        &[ToolCall::function("1", "s", "{}")],
        &[t],
    )
    .await;
    assert!(
        em.events
            .lock()
            .unwrap()
            .iter()
            .any(|e| matches!(e, Event::ToolCallOutput { output, .. } if output == "partial"))
    );
}

// hooks_input_test.go, translate_error_test.go

/// Go `&call{d: d, sess: sess, tc: tc, tool: tool, available: true}`: the
/// state a `Call` has once the dispatcher has looked its tool up.
fn with_call<F>(tc: ToolCall, f: F)
where
    F: FnOnce(&Call<'_>),
{
    let sess = Session::new().shared();
    let d = dispatcher(Arc::new(Rec::default()));
    let cause = StdMutex::new(None);
    let call = Call::new(
        &d,
        &sess,
        tc,
        Tool {
            name: "read_file".into(),
            ..Default::default()
        },
        true,
        false,
        &cause,
    );
    f(&call);
}

#[test]
fn new_hooks_input_populates_fields() {
    with_call(
        ToolCall::function("call_42", "read_file", r#"{"path":"a.txt"}"#),
        |call| {
            let sess_id = call.sess.read().unwrap().id.clone();
            let input = call.hooks_input_for(&call.tc);

            assert_eq!(input.session_id, sess_id);
            assert_eq!(input.tool_name, "read_file");
            assert_eq!(input.tool_use_id, "call_42");
            assert_eq!(
                input.tool_input,
                Some(
                    serde_json::json!({"path": "a.txt"})
                        .as_object()
                        .unwrap()
                        .clone()
                )
            );
        },
    );
}

// Go leaves `ToolInput` nil when the arguments do not decode to an object;
// hooks then see an absent input, not an empty one.
#[test]
fn new_hooks_input_invalid_arguments_yields_nil_tool_input() {
    for args in ["", "{not json", "[1]", "null", "\"x\""] {
        with_call(ToolCall::function("call_43", "noop", args), |call| {
            let input = call.hooks_input_for(&call.tc);
            assert!(input.tool_input.is_none(), "{args:?}");
            assert_eq!(input.tool_use_id, "call_43");
            assert_eq!(input.tool_name, "noop");
        });
    }
    // A decodable empty object is a present, empty input.
    with_call(ToolCall::function("call_44", "noop", "{}"), |call| {
        let input = call.hooks_input_for(&call.tc);
        assert_eq!(input.tool_input, Some(Default::default()));
    });
}

// The model-facing side of the call_timeout feature: a tool error wrapping
// `ErrCallTimeout` becomes an error tool result carrying the "timed out"
// message, without the generic "Error calling tool: ..." wrapping.
#[test]
fn translate_error_call_timeout() {
    with_call(ToolCall::function("t", "slow_tool", "{}"), |call| {
        // Go: fmt.Errorf("%w after %s", tools.ErrCallTimeout, 60*time.Second)
        let result =
            call.translate_error(&Context::background(), Error::CallTimeout("1m0s".into()));

        assert!(result.is_error);
        assert_eq!(result.output, "tool call timed out after 1m0s");
        assert!(
            !result.output.starts_with("Error calling tool"),
            "{}",
            result.output
        );
    });
}

#[test]
fn translate_error_edge_cases() {
    with_call(ToolCall::function("t", "slow_tool", "{}"), |call| {
        // A cancelled context is reported as the user's cancellation even
        // when the tool returned something else.
        let ctx = Context::background();
        ctx.cancel.cancel();
        let result = call.translate_error(&ctx, Error::CallTimeout("1m0s".into()));
        assert!(result.is_error);
        assert_eq!(result.output, "The tool call was canceled by the user.");

        // So is the tool's own ErrCancelled.
        let result = call.translate_error(&Context::background(), Error::Cancelled);
        assert_eq!(result.output, "The tool call was canceled by the user.");

        // Any other error keeps the generic prefix.
        let result = call.translate_error(
            &Context::background(),
            Error::Io(std::io::Error::other("disk full")),
        );
        assert!(result.is_error);
        assert_eq!(result.output, "Error calling tool: disk full");
    });
}
