//! Key-path tests for hook routing and forced handoff (Go routing_test.go
//! covers more cases).

use std::sync::Arc;

use async_trait::async_trait;
use ruagent_core::Context;
use ruagent_hooks::Transition;

use crate::agent::{Agent, Routing};
use crate::runtime::hooks::{self, HookDispatcher, HookResult, Input};
use crate::runtime::{Event, LocalRuntime, Runtime};
use crate::session::{Session, SharedSession};
use crate::team::Team;
use crate::testutil::{FakeProvider, Script, StreamBuilder};

use super::ERROR_CODE_ROUTING_FAILED;

fn text(c: &str) -> Script {
    Script::Stream(
        StreamBuilder::new()
            .add_content(c)
            .add_stop_with_usage(3, 2),
    )
}

/// before_agent_run on the entry agent routes every invocation to `target`.
struct RouteTo(&'static str);

#[async_trait]
impl HookDispatcher for RouteTo {
    fn has(&self, a: &Agent, event: &str) -> bool {
        a.name() == "entry" && event == hooks::EVENT_BEFORE_AGENT_RUN
    }
    async fn dispatch(
        &self,
        _: &Context,
        a: &Agent,
        event: &str,
        input: Input,
    ) -> Option<HookResult> {
        if !self.has(a, event) {
            return None;
        }
        assert_eq!(input.task_input, "route me");
        Some(HookResult {
            transition: Some(Transition {
                action: "route".into(),
                agent: self.0.into(),
            }),
            ..Default::default()
        })
    }
}

async fn run(rt: &LocalRuntime) -> (SharedSession, Vec<Event>) {
    let sess = Session::new().with_user_message("route me").shared();
    let mut rx = rt.run_stream(&Context::background(), sess.clone());
    let mut evs = Vec::new();
    while let Some(e) = rx.recv().await {
        evs.push(e);
    }
    (sess, evs)
}

fn team(entry_model: Arc<FakeProvider>, worker_model: Arc<FakeProvider>) -> Team {
    let worker = Agent::builder("worker", "")
        .with_model(worker_model)
        .build();
    let entry = Agent::builder("entry", "")
        .with_model(entry_model)
        .with_routing(Routing {
            allowed_agents: vec!["worker".into()],
            default_agent: String::new(),
        })
        .build();
    Team::new(vec![entry, worker])
}

#[tokio::test]
async fn before_agent_run_routes_the_turn_to_an_allowed_agent() {
    let entry_model = FakeProvider::with_scripts("p/entry", vec![]);
    let worker_model = FakeProvider::with_scripts("p/worker", vec![text("from worker")]);
    let rt = LocalRuntime::builder(team(entry_model.clone(), worker_model.clone()))
        .with_session_compaction(false)
        .with_hooks(Arc::new(RouteTo("worker")))
        .build()
        .unwrap();
    let (sess, evs) = run(&rt).await;

    assert!(
        entry_model.calls.lock().unwrap().is_empty(),
        "entry never runs"
    );
    assert_eq!(
        sess.read().unwrap().get_last_assistant_message_content(),
        "from worker"
    );
    let s = sess.read().unwrap();
    assert!(s.routed);
    assert_eq!(s.route_agent, "worker");
    let decisions = s.routing_decision_history();
    assert_eq!(decisions.len(), 1);
    assert_eq!(
        (
            decisions[0].from_agent.as_str(),
            decisions[0].to_agent.as_str()
        ),
        ("entry", "worker")
    );
    assert!(
        evs.iter()
            .any(|e| matches!(e, Event::AgentRoute { to_agent, .. } if to_agent == "worker"))
    );
    assert_eq!(
        rt.current_agent().name(),
        "entry",
        "routing never changes the runtime's agent"
    );
}

#[tokio::test]
async fn routing_to_a_disallowed_agent_fails_the_run() {
    let entry_model = FakeProvider::with_scripts("p/entry", vec![]);
    let worker_model = FakeProvider::with_scripts("p/worker", vec![]);
    let rt = LocalRuntime::builder(team(entry_model, worker_model.clone()))
        .with_session_compaction(false)
        .with_hooks(Arc::new(RouteTo("entry-twin")))
        .build()
        .unwrap();
    let (_, evs) = run(&rt).await;
    let codes: Vec<_> = evs
        .iter()
        .filter_map(|e| match e {
            Event::Error { code, .. } => Some(code.clone()),
            _ => None,
        })
        .collect();
    assert_eq!(codes, [ERROR_CODE_ROUTING_FAILED]);
    assert!(worker_model.calls.lock().unwrap().is_empty());
}

/// Without routing hooks, an agent's force_handoff hands the conversation
/// over on natural stop with a handoff note.
#[tokio::test]
async fn force_handoff_hands_over_on_natural_stop() {
    let reviewer_model = FakeProvider::with_scripts("p/reviewer", vec![text("reviewed")]);
    let reviewer = Agent::builder("reviewer", "")
        .with_model(reviewer_model.clone())
        .build();
    let writer = Agent::builder("writer", "")
        .with_model(FakeProvider::with_scripts("p/writer", vec![text("draft")]))
        .with_force_handoff(reviewer.clone())
        .build();
    let rt = LocalRuntime::builder(Team::new(vec![writer, reviewer]))
        .with_session_compaction(false)
        .build()
        .unwrap();
    let (sess, evs) = run(&rt).await;

    assert_eq!(
        sess.read().unwrap().get_last_assistant_message_content(),
        "reviewed"
    );
    let saw_note = reviewer_model.calls.lock().unwrap()[0]
        .iter()
        .any(|m| m.content.contains("automatically handed off to you"));
    assert!(saw_note, "the next agent is told about the handoff");
    assert!(
        evs.iter()
            .any(|e| matches!(e, Event::AgentRoute { phase, .. } if phase == "force_handoff"))
    );
    assert_eq!(rt.current_agent().name(), "reviewer");
}
