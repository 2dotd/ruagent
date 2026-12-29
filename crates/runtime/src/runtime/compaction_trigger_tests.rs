//! Port of docker-agent `pkg/runtime/compaction_trigger_test.go`.

use std::sync::Arc;

use async_trait::async_trait;
use ruagent_core::chat::{Message as ChatMessage, MessageRole, Usage as ChatUsage};
use ruagent_core::provider::ModelId;
use ruagent_core::tools::{FunctionCall, ToolCall};
use ruagent_core::{Context, Result};

use crate::agent::Agent;
use crate::runtime::event::EventSink;
use crate::runtime::local::{ModelDefinition, ModelStore};
use crate::runtime::session_compaction::added_context_tokens;
use crate::runtime::{Event, LocalRuntime};
use crate::session::{self, Session};
use crate::team::Team;
use crate::testutil::{FakeProvider, Script, StreamBuilder};

const CONTEXT_LIMIT: i64 = 100_000;

struct Store;

#[async_trait]
impl ModelStore for Store {
    async fn get_model(&self, _ctx: &Context, id: &ModelId) -> Result<ModelDefinition> {
        Ok(ModelDefinition {
            name: id.model.clone(),
            context_limit: CONTEXT_LIMIT,
            cost: None,
        })
    }
}

fn summary_provider() -> Arc<FakeProvider> {
    FakeProvider::with_scripts(
        "test/model",
        vec![Script::Stream(
            StreamBuilder::new()
                .add_content("summary")
                .add_stop_with_usage(3, 2),
        )],
    )
}

fn agent() -> crate::agent::AgentBuilder {
    Agent::builder("root", "agent").with_model(summary_provider())
}

fn tool_call(id: &str, name: &str) -> ToolCall {
    ToolCall {
        id: id.into(),
        function: FunctionCall {
            name: name.into(),
            arguments: "{}".into(),
        },
        ..Default::default()
    }
}

fn assistant_tool_call(tool: &str) -> session::Message {
    session::Message::agent(
        "root",
        ChatMessage {
            role: MessageRole::Assistant,
            tool_calls: vec![tool_call("t1", tool)],
            ..Default::default()
        },
    )
}

fn tool_result(content: &str) -> session::Message {
    session::Message::agent(
        "root",
        ChatMessage {
            role: MessageRole::Tool,
            tool_call_id: "t1".into(),
            content: content.into(),
            ..Default::default()
        },
    )
}

/// Go `newCompactionController(...).AfterMessages(...)`: production computes
/// the added tokens from own messages, then checks the configured trigger.
async fn after_messages(rt: &LocalRuntime, a: &Agent, s: Session, before: usize) -> Vec<Event> {
    let added = added_context_tokens(&s, before);
    let sess = s.shared();
    let (sink, mut rx) = EventSink::channel();
    rt.check_compaction(
        &Context::background(),
        &sess,
        a,
        CONTEXT_LIMIT,
        added,
        &sink,
    )
    .await;
    drop(sink);

    let mut events = Vec::new();
    while let Some(event) = rx.recv().await {
        events.push(event);
    }
    events
}

/// Go test helper `run(t, agentOpts...)`.
async fn controller_triggers(a: &Arc<Agent>, s: Session, before: usize) -> bool {
    let rt = LocalRuntime::builder(Team::new(vec![a.clone()]))
        .with_session_compaction(true)
        .with_model_store(Arc::new(Store))
        .build()
        .unwrap();
    after_messages(&rt, a, s, before)
        .await
        .iter()
        .any(|e| matches!(e, Event::SessionCompaction { .. }))
}

fn threshold_session() -> (Session, usize) {
    let mut s = Session::new().with_user_message("build the app");
    let before = s.own_messages().len();
    s.add_message(assistant_tool_call("shell"));
    s.add_message(tool_result(&"z".repeat(150_000)));
    (s, before)
}

// Go TestCompactionController_IgnoresSubSessionTokens.
#[tokio::test]
async fn compaction_controller_ignores_sub_session_tokens() {
    let a = agent().build();
    let mut s = Session::new().with_user_message("build the app");
    let before = s.own_messages().len();

    let mut sub = Session::new().with_user_message("subtask");
    sub.add_message(session::Message::agent(
        "worker",
        ChatMessage {
            role: MessageRole::Assistant,
            content: "z".repeat(600_000),
            ..Default::default()
        },
    ));
    s.add_message(assistant_tool_call("transfer_task"));
    s.add_sub_session(sub);
    s.add_message(tool_result("subtask done"));

    assert!(
        !controller_triggers(&a, s, before).await,
        "sub-session tokens must not trigger compaction of the parent session"
    );
}

// Go TestCompactionController_TriggersOnOwnMessages.
#[tokio::test]
async fn compaction_controller_triggers_on_own_messages() {
    let a = agent().build();
    let mut s = Session::new().with_user_message("build the app");
    let before = s.own_messages().len();
    s.add_message(assistant_tool_call("shell"));
    s.add_message(tool_result(&"z".repeat(600_000)));

    assert!(
        controller_triggers(&a, s, before).await,
        "large own tool results must still trigger compaction"
    );
}

// Go TestCompactionController_CustomThreshold/default threshold does not
// trigger at 43% usage.
#[tokio::test]
async fn custom_threshold_default_does_not_trigger_at_43_percent() {
    let (s, before) = threshold_session();
    assert!(
        !controller_triggers(&agent().build(), s, before).await,
        "43% usage must not trigger compaction at the 0.9 default"
    );
}

// Go TestCompactionController_CustomThreshold/lower threshold triggers on
// the same session.
#[tokio::test]
async fn custom_threshold_lower_fraction_triggers_on_same_session() {
    let (s, before) = threshold_session();
    assert!(
        controller_triggers(&agent().with_compaction_threshold(0.25).build(), s, before).await,
        "43% usage must trigger compaction with compaction_threshold: 0.25"
    );
}

// Go TestCompactionController_CustomThreshold/token threshold triggers on
// the same session.
#[tokio::test]
async fn custom_threshold_token_limit_controls_same_session() {
    let (s, before) = threshold_session();
    assert!(
        controller_triggers(
            &agent().with_compaction_threshold_tokens(25_000).build(),
            s,
            before,
        )
        .await,
        "~43k tokens must trigger compaction with compaction_threshold_tokens: 25000"
    );

    let (s, before) = threshold_session();
    assert!(
        !controller_triggers(
            &agent().with_compaction_threshold_tokens(60_000).build(),
            s,
            before,
        )
        .await,
        "~43k tokens must not trigger compaction with compaction_threshold_tokens: 60000"
    );
}

// Go TestCompactionController_CustomThreshold/threshold of 1 suppresses the
// trigger even at high usage.
#[tokio::test]
async fn custom_threshold_one_suppresses_high_usage_trigger() {
    let mut s = Session::new().with_user_message("build the app");
    let before = s.own_messages().len();
    s.set_usage(95_000, 0);

    assert!(
        !controller_triggers(&agent().with_compaction_threshold(1.0).build(), s, before).await,
        "95% usage must not trigger compaction with compaction_threshold: 1"
    );
}

// Go TestCompactIfNeeded_AgentSessionCompactionDisabled.
#[tokio::test]
async fn compact_if_needed_agent_session_compaction_disabled() {
    let a = agent().with_session_compaction(false).build();
    let mut s = Session::new().with_user_message("build the app");
    let before = s.own_messages().len();
    s.add_message(assistant_tool_call("shell"));
    s.add_message(tool_result(&"z".repeat(600_000)));

    assert!(
        !controller_triggers(&a, s, before).await,
        "session_compaction: false must suppress the proactive compaction trigger"
    );
}

fn usage_calibrated_session(calibrated: bool) -> (Session, usize) {
    let assistant = |usage: Option<ChatUsage>| {
        session::Message::agent(
            "root",
            ChatMessage {
                role: MessageRole::Assistant,
                content: "running tools".into(),
                model: "test/model".into(),
                usage,
                tool_calls: vec![tool_call("t1", "shell")],
                ..Default::default()
            },
        )
    };

    let mut s = Session::new().with_user_message("build the app");
    let anchors = calibrated.then_some([
        ChatUsage {
            input_tokens: 3_000,
            output_tokens: 100,
            ..Default::default()
        },
        ChatUsage {
            input_tokens: 43_110,
            output_tokens: 100,
            ..Default::default()
        },
    ]);
    s.add_message(assistant(anchors.as_ref().map(|a| a[0].clone())));
    s.add_message(tool_result(&"z".repeat(70_000)));
    s.add_message(assistant(anchors.as_ref().map(|a| a[1].clone())));
    s.set_usage(43_110, 100);
    let before = s.own_messages().len();
    s.add_message(tool_result(&"z".repeat(120_000)));
    (s, before)
}

// Go TestCompactIfNeeded_UsageCalibratedTrigger/provider-calibrated estimate
// crosses the threshold.
#[tokio::test]
async fn usage_calibrated_estimate_crosses_threshold() {
    let a = agent().build();
    let (s, before) = usage_calibrated_session(true);
    assert!(
        controller_triggers(&a, s, before).await,
        "usage anchors proving 2× undercount must push the estimate past 90%"
    );
}

// Go TestCompactIfNeeded_UsageCalibratedTrigger/without usage anchors the
// heuristic stays below the threshold.
#[tokio::test]
async fn usage_without_anchors_stays_below_threshold() {
    let a = agent().build();
    let (s, before) = usage_calibrated_session(false);
    assert!(
        !controller_triggers(&a, s, before).await,
        "same content without usage history must not trigger compaction"
    );
}
