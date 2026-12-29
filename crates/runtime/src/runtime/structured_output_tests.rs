//! Key-path tests for tool-mode structured output through the run loop (Go
//! structured_output_test.go covers more cases).

use std::sync::Arc;

use ruagent_config::latest::StructuredOutput;
use ruagent_core::Context;
use ruagent_core::chat::MessageRole;
use ruagent_tools::builtin::structuredoutput::TOOL_NAME;

use crate::agent::Agent;
use crate::runtime::{Event, LocalRuntime, Runtime};
use crate::session::{Session, SharedSession};
use crate::team::Team;
use crate::testutil::{FakeProvider, Script, StreamBuilder};

use super::ERROR_CODE_STRUCTURED_OUTPUT_FAILED;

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

fn agent(p: Arc<FakeProvider>) -> Arc<Agent> {
    let schema = serde_json::json!({
        "type": "object",
        "properties": {"answer": {"type": "string"}},
        "required": ["answer"]
    });
    Agent::builder("root", "")
        .with_model(p)
        .with_structured_output(Some(StructuredOutput {
            name: "result".into(),
            mode: "tool".into(),
            schema: serde_json::from_value(schema).unwrap(),
            ..Default::default()
        }))
        .build()
}

async fn run(a: Arc<Agent>) -> (SharedSession, Vec<Event>) {
    let rt = LocalRuntime::builder(Team::new(vec![a]))
        .with_session_compaction(false)
        .build()
        .unwrap();
    let sess = Session::new().with_user_message("answer").shared();
    let mut rx = rt.run_stream(&Context::background(), sess.clone());
    let mut evs = Vec::new();
    while let Some(e) = rx.recv().await {
        evs.push(e);
    }
    (sess, evs)
}

fn error_codes(evs: &[Event]) -> Vec<String> {
    evs.iter()
        .filter_map(|e| match e {
            Event::Error { code, .. } => Some(code.clone()),
            _ => None,
        })
        .collect()
}

/// A valid exclusive call ends the turn: its validated JSON is the final
/// assistant answer, and the model is not called again.
#[tokio::test]
async fn valid_output_call_finalizes_the_turn() {
    let p = FakeProvider::with_scripts("p/m", vec![call("c1", TOOL_NAME, r#"{"answer":"42"}"#)]);
    let (sess, evs) = run(agent(p.clone())).await;

    assert!(
        p.tools_seen.lock().unwrap()[0]
            .iter()
            .any(|t| t.name == TOOL_NAME),
        "the output tool is offered"
    );
    assert_eq!(p.calls.lock().unwrap().len(), 1);
    let last = sess.read().unwrap().get_last_assistant_message_content();
    let v: serde_json::Value = serde_json::from_str(&last).unwrap();
    assert_eq!(v["answer"], "42");
    assert!(error_codes(&evs).is_empty());
}

/// A plain-text stop gets a transient system reminder on the next call
/// (never persisted); a later valid call is accepted.
#[tokio::test]
async fn plain_text_stop_is_reminded_then_accepted() {
    let p = FakeProvider::with_scripts(
        "p/m",
        vec![text("42"), call("c1", TOOL_NAME, r#"{"answer":"42"}"#)],
    );
    let (sess, evs) = run(agent(p.clone())).await;

    let calls = p.calls.lock().unwrap();
    assert_eq!(calls.len(), 2);
    let reminded = calls[1]
        .iter()
        .any(|m| m.role == MessageRole::System && m.content.contains("requires structured output"));
    assert!(reminded, "second call carries the reminder");
    let persisted = sess
        .read()
        .unwrap()
        .get_all_messages()
        .iter()
        .any(|m| m.message.content.contains("requires structured output"));
    assert!(!persisted, "the reminder is not stored");
    assert!(error_codes(&evs).is_empty());
}

/// Plain text after every reminder fails the run with a coded error.
#[tokio::test]
async fn exhausted_reminders_fail_the_run() {
    let p = FakeProvider::with_scripts("p/m", vec![text("a"), text("b"), text("c")]);
    let (sess, evs) = run(agent(p.clone())).await;

    assert_eq!(
        p.calls.lock().unwrap().len(),
        3,
        "first answer + 2 reminders"
    );
    assert_eq!(error_codes(&evs), [ERROR_CODE_STRUCTURED_OUTPUT_FAILED]);
    assert!(
        sess.read()
            .unwrap()
            .get_last_assistant_message_content()
            .contains("did not deliver structured output")
    );
}
