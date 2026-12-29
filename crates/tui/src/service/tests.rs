//! Ports of `docker-agent/pkg/tui/service/sessionstate_test.go` and
//! `evaluation_usage_test.go`.
//!
//! `TestSessionStateRestoredEvaluatorCosts` drops Go's two
//! `AddEvaluationUsageRecord` calls: `ruagent-runtime` keeps no transient
//! evaluation-usage history (see `session::Evaluation`). Those records must
//! not count in Go either, so the assertions are unchanged.
//! `main_test.go`'s `TestMain` (temp-home wrapper) has no Rust counterpart:
//! these tests touch no global home state.

use ruagent_core::chat::{Message as ChatMessage, MessageRole, Usage as ChatUsage};
use ruagent_runtime::runtime::event::Usage;
use ruagent_runtime::runtime::local::LocalRuntime;
use ruagent_runtime::session::{Evaluation, Item, Message as SessionMessage, Session};

use super::SessionState;

/// `restoredCostMessage`: a message item as persisted for an assistant
/// response: agent name, per-message cost, and its usage record (present
/// even at zero cost).
fn restored_cost_message(agent_name: &str, cost: f64) -> Item {
    Item::message(SessionMessage::agent(
        agent_name,
        ChatMessage {
            role: MessageRole::Assistant,
            content: "done".into(),
            cost,
            usage: Some(ChatUsage {
                input_tokens: 100,
                output_tokens: 20,
                ..Default::default()
            }),
            ..Default::default()
        },
    ))
}

fn summary_item(cost: f64) -> Item {
    Item {
        summary: "compacted".into(),
        cost,
        ..Default::default()
    }
}

/// `TestSessionState_AgentUsage`: the per-agent usage snapshot store:
/// set, last-write-wins replacement, the empty-name guard, and the miss
/// case.
#[test]
fn agent_usage() {
    let s = SessionState::new(None);

    let (_, ok) = s.agent_usage("root");
    assert!(!ok, "no snapshot before any usage is recorded");

    s.set_agent_usage(
        "session-1",
        "root",
        Usage {
            context_length: 1000,
            context_limit: 10000,
            ..Default::default()
        },
    );
    let (usage, ok) = s.agent_usage("root");
    assert!(ok);
    assert_eq!(1000, usage.context_length);

    s.set_agent_usage(
        "session-1",
        "root",
        Usage {
            context_length: 2000,
            context_limit: 10000,
            ..Default::default()
        },
    );
    let (usage, ok) = s.agent_usage("root");
    assert!(ok);
    assert_eq!(2000, usage.context_length, "latest snapshot wins");

    s.set_agent_usage(
        "session-1",
        "",
        Usage {
            context_length: 3000,
            ..Default::default()
        },
    );
    let (_, ok) = s.agent_usage("");
    assert!(!ok, "snapshots without an agent name are dropped");
}

/// `TestSessionState_AgentCost`: the cumulative per-agent cost: unknown
/// before any usage, replacement of one session's repeated cumulative
/// snapshots, addition across distinct sessions, and the ran-at-zero-cost
/// case staying distinct from never-ran.
#[test]
fn agent_cost() {
    let s = SessionState::new(None);

    let (_, ok) = s.agent_cost("root");
    assert!(!ok, "no cost attributable before any usage is recorded");

    // Repeated cumulative snapshots of one session replace, not add.
    s.set_agent_usage(
        "session-1",
        "root",
        Usage {
            cost: 0.10,
            ..Default::default()
        },
    );
    s.set_agent_usage(
        "session-1",
        "root",
        Usage {
            cost: 0.30,
            ..Default::default()
        },
    );
    let (cost, ok) = s.agent_cost("root");
    assert!(ok);
    assert!((cost - 0.30).abs() < 1e-9);

    // A second session for the same agent (sub-session or background
    // task) adds.
    s.set_agent_usage(
        "session-2",
        "root",
        Usage {
            cost: 0.05,
            ..Default::default()
        },
    );
    let (cost, ok) = s.agent_cost("root");
    assert!(ok);
    assert!((cost - 0.35).abs() < 1e-9);

    // Other agents stay independent.
    s.set_agent_usage(
        "session-3",
        "developer",
        Usage {
            cost: 0.02,
            ..Default::default()
        },
    );
    let (cost, ok) = s.agent_cost("developer");
    assert!(ok);
    assert!((cost - 0.02).abs() < 1e-9);

    // An agent that ran at zero cost is attributed with $0, not unknown.
    s.set_agent_usage(
        "session-4",
        "local",
        Usage {
            cost: 0.0,
            ..Default::default()
        },
    );
    let (cost, ok) = s.agent_cost("local");
    assert!(ok);
    assert_eq!(0.0, cost);
}

/// `TestSessionState_AgentCost_SessionHandoffMovesAttribution`: the chosen
/// semantics for a session whose events change agent name mid-stream (an
/// in-session handoff): the latest attribution wins, so the whole session's
/// cumulative cost moves to the new agent. The snapshots carry no per-agent
/// split of a shared session, so this never double-counts — at the price of
/// crediting the earlier spend to the agent that finished the session, and
/// reporting the earlier agent's cost as unknown again when it has no other
/// sessions.
#[test]
fn agent_cost_session_handoff_moves_attribution() {
    let s = SessionState::new(None);

    s.set_agent_usage(
        "session-1",
        "root",
        Usage {
            cost: 0.10,
            ..Default::default()
        },
    );
    s.set_agent_usage(
        "session-1",
        "developer",
        Usage {
            cost: 0.25,
            ..Default::default()
        },
    );

    let (cost, ok) = s.agent_cost("developer");
    assert!(ok);
    assert!(
        (cost - 0.25).abs() < 1e-9,
        "the session's full cumulative cost follows the newest agent"
    );

    let (_, ok) = s.agent_cost("root");
    assert!(!ok, "the previous agent no longer owns any session");
}

/// `TestSessionState_SeedRestoredCosts`: the restored-cost seeding: exact
/// per-agent totals from the session tree including nested sub-sessions,
/// the zero-cost vs never-ran distinction, honest non-attribution of
/// agent-less and compaction costs, and the replace/reset semantics of
/// repeated seeding.
#[test]
fn seed_restored_costs() {
    // root ($0.02 + $0.03) and a zero-cost local agent directly in the
    // root session; developer ($0.05) in a sub-session holding a nested
    // sub-sub-session for writer ($0.01); an agent-less message ($0.04)
    // and a compaction summary ($0.02) that both lack agent identity.
    let mut root = Session::new();
    root.messages.push(restored_cost_message("root", 0.02));
    root.messages.push(restored_cost_message("root", 0.03));
    root.messages.push(restored_cost_message("local", 0.0));
    root.messages.push(restored_cost_message("", 0.04));
    root.messages.push(summary_item(0.02));

    let mut sub_sub = Session::new();
    sub_sub.messages.push(restored_cost_message("writer", 0.01));

    let mut sub = Session::new().with_parent_id(root.id.clone());
    sub.messages.push(restored_cost_message("developer", 0.05));
    sub.messages.push(Item::sub_session(sub_sub));
    root.messages.push(Item::sub_session(sub));

    let s = SessionState::new(None);
    // Live state from a previously shown session must not survive the
    // seed.
    s.set_agent_usage(
        "old-session",
        "stale",
        Usage {
            context_length: 1000,
            context_limit: 10_000,
            cost: 0.50,
            ..Default::default()
        },
    );

    s.seed_restored_costs(Some(&root));

    let (cost, ok) = s.agent_cost("root");
    assert!(ok);
    assert!((cost - 0.05).abs() < 1e-9, "root's own messages add up");

    let (cost, ok) = s.agent_cost("developer");
    assert!(ok);
    assert!(
        (cost - 0.05).abs() < 1e-9,
        "sub-session spend attributes to its agent"
    );

    let (cost, ok) = s.agent_cost("writer");
    assert!(ok);
    assert!(
        (cost - 0.01).abs() < 1e-9,
        "nested sub-sub-session spend attributes too"
    );

    let (cost, ok) = s.agent_cost("local");
    assert!(ok);
    assert_eq!(
        0.0, cost,
        "an agent restored at zero cost is attributed $0, not unknown"
    );

    let (_, ok) = s.agent_cost("idle");
    assert!(!ok, "an agent absent from the restored tree stays unknown");

    let (_, ok) = s.agent_cost("stale");
    assert!(
        !ok,
        "seeding clears the previously shown session's cost state"
    );
    let (_, ok) = s.agent_usage("stale");
    assert!(
        !ok,
        "seeding clears usage snapshots too; context is not fabricated"
    );

    // Re-seeding the same session replaces rather than accumulates.
    s.seed_restored_costs(Some(&root));
    let (cost, ok) = s.agent_cost("root");
    assert!(ok);
    assert!(
        (cost - 0.05).abs() < 1e-9,
        "repeated seeding does not double values"
    );

    // Seeding with None resets everything.
    s.seed_restored_costs(None);
    let (_, ok) = s.agent_cost("root");
    assert!(!ok);
}

/// `TestSessionState_SeedRestoredCosts_LiveSnapshotsAddOnlyNewSpend`: the
/// interplay of the restored baseline with subsequent live cumulative
/// snapshots: the restored root session's snapshots cover the whole
/// restored tree (own + embedded sub-session costs), so only spend beyond
/// the baseline is attributed to the live agent, while a fresh live
/// sub-session counts in full.
#[test]
fn seed_restored_costs_live_snapshots_add_only_new_spend() {
    // Restored tree: root $0.10, embedded developer sub-session $0.05,
    // unattributed compaction $0.01 — a $0.16 baseline.
    let mut root = Session::new();
    root.messages.push(restored_cost_message("root", 0.10));
    root.messages.push(summary_item(0.01));

    let mut sub = Session::new().with_parent_id(root.id.clone());
    sub.messages.push(restored_cost_message("developer", 0.05));
    root.messages.push(Item::sub_session(sub));

    let s = SessionState::new(None);
    s.seed_restored_costs(Some(&root));

    // The root session resumes: its live snapshot is cumulative over the
    // restored tree plus $0.02 of new spend.
    s.set_agent_usage(
        &root.id,
        "root",
        Usage {
            cost: 0.18,
            ..Default::default()
        },
    );
    let (cost, ok) = s.agent_cost("root");
    assert!(ok);
    assert!(
        (cost - 0.12).abs() < 1e-9,
        "restored total plus only the new spend"
    );

    let (cost, ok) = s.agent_cost("developer");
    assert!(ok);
    assert!(
        (cost - 0.05).abs() < 1e-9,
        "restored sub-session spend keeps its agent"
    );

    // A later cumulative snapshot of the same session replaces, not adds.
    s.set_agent_usage(
        &root.id,
        "root",
        Usage {
            cost: 0.20,
            ..Default::default()
        },
    );
    let (cost, _) = s.agent_cost("root");
    assert!((cost - 0.14).abs() < 1e-9);

    // A fresh live sub-session is new spend in full.
    s.set_agent_usage(
        "live-sub",
        "developer",
        Usage {
            cost: 0.03,
            ..Default::default()
        },
    );
    let (cost, _) = s.agent_cost("developer");
    assert!((cost - 0.08).abs() < 1e-9);
}

fn evaluation(id: &str, agent_name: &str, cost: Option<f64>) -> Evaluation {
    Evaluation {
        id: id.into(),
        agent_name: agent_name.into(),
        cost,
        ..Default::default()
    }
}

/// `TestSessionStateRestoredEvaluatorCosts` (`evaluation_usage_test.go`).
#[test]
fn session_state_restored_evaluator_costs() {
    let (mut root, mut child, mut nested) = (Session::new(), Session::new(), Session::new());
    root.messages = vec![restored_cost_message("root", 0.5), summary_item(0.125)];
    child.messages = vec![restored_cost_message("worker", 0.125)];
    root.add_evaluation(&evaluation("root-evaluation", "root", Some(0.25)));
    child.add_evaluation(&evaluation("child-evaluation", "worker", Some(0.0625)));
    nested.add_evaluation(&evaluation("nested-evaluation", "worker", Some(0.0625)));
    child.add_sub_session(nested);
    root.add_sub_session(child);
    root.add_evaluation(&evaluation("free", "free", Some(0.0)));
    root.add_evaluation(&evaluation("unknown", "unknown", None));
    root.add_evaluation(&evaluation("unattributed", "", Some(0.125)));

    let state = SessionState::new(Some(&root));
    for _ in 0..2 {
        state.seed_restored_costs(Some(&root));
        for (name, want) in [("root", 0.75), ("worker", 0.25), ("free", 0.0)] {
            let (cost, ok) = state.agent_cost(name);
            assert!(ok, "{name}");
            assert!((want - cost).abs() < 1e-12, "{name}: {cost}");
            let (_, has_usage) = state.agent_usage(name);
            assert!(
                !has_usage,
                "evaluator tokens must not fabricate chat context"
            );
        }
        for name in ["unknown", "transient", ""] {
            let (_, ok) = state.agent_cost(name);
            assert!(!ok, "{name}");
        }
    }

    // Restored child costs are already included in the root's snapshot baseline.
    for _ in 0..2 {
        state.set_agent_usage(
            &root.id,
            "root",
            LocalRuntime::session_usage(&root, 10000, 0.0),
        );
    }
    let (cost, ok) = state.agent_cost("root");
    assert!(ok);
    assert!((0.75 - cost).abs() < 1e-12);

    root.add_evaluation(&evaluation("new-root", "root", Some(0.25)));
    let mut live = Session::new();
    live.add_evaluation(&evaluation("new-child", "worker", Some(0.125)));
    let live_id = live.id.clone();
    root.add_live_sub_session(live);
    let live = root
        .messages
        .iter()
        .find_map(|i| i.sub_session.as_deref().filter(|s| s.id == live_id))
        .unwrap()
        .clone();
    for _ in 0..2 {
        state.set_agent_usage(
            &root.id,
            "root",
            LocalRuntime::session_usage(&root, 10000, 0.0),
        );
        state.set_agent_usage(
            &live.id,
            "worker",
            LocalRuntime::session_usage(&live, 10000, 0.0),
        );
    }
    let (cost, ok) = state.agent_cost("root");
    assert!(ok);
    assert!((1.0 - cost).abs() < 1e-12);
    let (cost, ok) = state.agent_cost("worker");
    assert!(ok);
    assert!(
        (0.375 - cost).abs() < 1e-12,
        "live child cost must not also enter the root snapshot"
    );
}
