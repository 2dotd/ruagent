//! Ported from docker-agent `pkg/runtime/toolexec/dispatcher_test.go`,
//! `approval_test.go`, `tool_cancel_test.go` (core cases).

use std::sync::Mutex as StdMutex;

use super::*;
use crate::session::Session;
use crate::testutil::{tool_with_handler, FnHandler};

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
        .process(&Context::background(), &sess, &[ToolCall::function("1", "client", "{}")], &[client])
        .await;
    assert!(!stop);
    assert!(outputs(&sess).is_empty(), "client answers in a later run");
    assert!(matches!(em.events.lock().unwrap()[0], Event::ToolCall { .. }));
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
        &[ToolCall::function("1", "nh", "{}"), ToolCall::function("2", "rt", "{}")],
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
    d.process(&Context::background(), &sess, &[ToolCall::function("1", "shell", "{}")], &[t])
        .await;
    assert!(h.calls.lock().unwrap().is_empty());
    assert_eq!(outputs(&sess), vec!["Tool 'shell' is denied by session permissions."]);
}

#[tokio::test]
async fn resume_queued_before_prompt_is_dropped() {
    // Go armResume: a stale decision must not answer a new prompt.
    let em = Arc::new(Rec::default());
    let d = dispatcher(em.clone());
    assert!(d.resume.send(ResumeRequest::approve()));
    assert!(!d.resume.send(ResumeRequest::approve()), "capacity one, non-blocking");
    let h = FnHandler::new(|_| Ok(ToolCallResult::success("x")));
    let t = tool_with_handler("w", false, h.clone());
    let sess = Session::new().shared();
    let ctx = Context::background();
    let c2 = ctx.clone();
    let d = Arc::new(d);
    let d2 = d.clone();
    let s2 = sess.clone();
    let task = tokio::spawn(async move {
        d2.process(&c2, &s2, &[ToolCall::function("1", "w", "{}")], &[t]).await
    });
    tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    assert!(h.calls.lock().unwrap().is_empty(), "stale approve was discarded");
    ctx.cancel.cancel();
    task.await.unwrap();
    assert_eq!(outputs(&sess), vec!["The tool call was canceled by the user."]);
}

#[tokio::test]
async fn resume_verdict_side_effects() {
    let sess = Session::new().shared();
    assert_eq!(
        resume_verdict(&sess, &ResumeRequest::approve_balanced(), "t"),
        (true, APPROVAL_SOURCE_USER_APPROVED_BALANCED)
    );
    assert_eq!(sess.read().unwrap().get_safety_policy(), SafetyPolicy::Balanced);
    assert_eq!(
        resume_verdict(&sess, &ResumeRequest::approve_tool(""), "fallback"),
        (true, APPROVAL_SOURCE_USER_APPROVED_TOOL)
    );
    assert_eq!(sess.read().unwrap().permissions.as_ref().unwrap().allow, vec!["fallback"]);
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
        async fn call(&self, ctx: &Context, _: &ToolCall, rt: &dyn ToolRuntime) -> Result<ToolCallResult> {
            assert!(rt.supports(Capability::Output));
            rt.emit_output(ctx, "partial").await;
            Ok(ToolCallResult::success("final"))
        }
    }
    let t = tool_with_handler("s", true, Arc::new(Streamer));
    let sess = Session::new().with_tools_approved(true).shared();
    d.process(&Context::background(), &sess, &[ToolCall::function("1", "s", "{}")], &[t])
        .await;
    assert!(em
        .events
        .lock()
        .unwrap()
        .iter()
        .any(|e| matches!(e, Event::ToolCallOutput { output, .. } if output == "partial")));
}
