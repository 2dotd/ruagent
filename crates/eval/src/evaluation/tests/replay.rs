//! Ports of `save_evaluation_test.go`, `save_replay_test.go` and
//! `structured_output_test.go`.
//!
//! Round trips: Go replays each session through the run JSON and the SQLite
//! store. The runtime SQLite store does not persist evaluation items yet
//! (see docs/port/eval.md), so the SQLite copy is checked only for what it
//! stores: messages, tool replay and termination.

use std::collections::HashMap;

use ruagent_core::chat::{Message as ChatMessage, MessageRole, Usage};
use ruagent_runtime::agent::Agent;
use ruagent_runtime::session::store::{SqliteSessionStore, Store};
use serde_json::{json, Value};

use super::support::*;
use crate::evaluation::eval::parse_container_events;
use crate::evaluation::structured_output::accepted_structured_outputs;
use crate::evaluation::*;

fn replay_usage(cost: f64, total: f64) -> Event {
    ev(json!({"type": "token_usage", "agent_name": "root", "usage": {
        "cost": total, "input_tokens": 100.0, "output_tokens": 50.0,
        "last_message": {"input_tokens": 100.0, "output_tokens": 50.0, "Cost": cost, "Model": "test/model"},
    }}))
}

fn replay_tool(id: &str) -> Event {
    ev(json!({"type": "tool_call", "tool_call": {
        "id": id, "type": "function", "function": {"name": format!("tool-{id}"), "arguments": "{}"},
    }, "tool_definition": {"name": format!("tool-{id}")}}))
}

fn evaluation_event(id: &str, cost: f64) -> Event {
    ev(json!({"type": "evaluation_usage", "evaluation": {"id": id, "cost": cost}}))
}

fn result_event(id: &str, response: &str) -> Event {
    ev(json!({"type": "tool_call_response", "tool_call_id": id, "response": response}))
}

/// Go `replayRoundTrips`: (name, session, evaluations persisted?).
async fn replay_round_trips(sess: &EvalSession) -> Vec<(&'static str, EvalSession, bool)> {
    let mut run = EvalRun { name: "replay".into(), results: vec![CaseResult { session: Some(sess.clone()), ..Default::default() }], ..Default::default() };
    let dir = tempfile::tempdir().unwrap();
    let path = save_run_sessions_json(&mut run, dir.path()).unwrap();
    let exported: RunOutput = serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap();
    assert_eq!(exported.sessions.len(), 1);

    let db = save_run_sessions(&run, dir.path()).await.unwrap();
    let store = SqliteSessionStore::open(&db).unwrap();
    let loaded = store.get_session(&sess.id).await.unwrap();
    store.close().await.unwrap();
    vec![
        ("original", sess.clone(), true),
        ("JSON", exported.sessions[0].clone(), true),
        ("SQLite", EvalSession::new(loaded), false),
    ]
}

/// Go `assertToolReplay`: every tool result answers a pending call of the
/// preceding batch, in both the raw transcript and the provider view.
fn assert_tool_replay(sess: &EvalSession, want: &HashMap<String, String>) {
    let raw: Vec<ChatMessage> = sess
        .messages
        .iter()
        .filter_map(|i| i.message.as_ref())
        .filter(|m| m.message.role != MessageRole::System)
        .map(|m| m.message.clone())
        .collect();
    let agent = Agent::new("root", "");
    let provider = sess.get_messages(&agent);
    for (name, messages) in [("raw", raw), ("provider", provider)] {
        let mut pending = std::collections::HashSet::new();
        let mut results = HashMap::new();
        for m in messages {
            match m.role {
                MessageRole::Assistant | MessageRole::User => {
                    assert!(pending.is_empty(), "{name}: a new turn interrupted a tool batch");
                    pending.extend(m.tool_calls.iter().map(|c| c.id.clone()));
                }
                MessageRole::Tool => {
                    assert!(pending.remove(&m.tool_call_id), "{name}: unexpected result for {}", m.tool_call_id);
                    assert!(!m.is_error, "{name}: replay synthesized an error");
                    results.insert(m.tool_call_id.clone(), m.content.clone());
                }
                MessageRole::System => {}
            }
        }
        assert!(pending.is_empty(), "{name}");
        assert_eq!(&results, want, "{name}");
    }
}

fn want_results(pairs: &[(&str, &str)]) -> HashMap<String, String> {
    pairs.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect()
}

#[tokio::test]
async fn test_session_from_events_evaluation_usage() {
    for content in ["", "Checking the tool."] {
        for (name, cost) in [("unknown", None), ("free", Some(0.0)), ("paid", Some(0.25)), ("missing usage", None)] {
            let evaluation = Evaluation {
                id: "request-1".into(),
                evaluator: "safety".into(),
                agent_name: "root".into(),
                model: "jev-1.13.0".into(),
                usage: (name != "missing usage").then(|| Usage { input_tokens: 12, output_tokens: 3, ..Default::default() }),
                cost,
                created_at: "2026-09-22T12:00:00.123Z".into(),
            };
            let event = ev(json!({"type": "evaluation_usage", "evaluation": serde_json::to_value(&evaluation).unwrap()}));
            let want_cost = 0.03 + cost.unwrap_or(0.0);
            let events = vec![
                ev(json!({"type": "user_message"})),
                ev(json!({"type": "agent_choice", "content": content, "agent_name": "root"})),
                ev(json!({"type": "token_usage", "usage": {
                    "input_tokens": 100.0, "output_tokens": 50.0, "cost": 0.01,
                    "last_message": {"input_tokens": 100.0, "output_tokens": 50.0, "Cost": 0.01, "Model": "chat-model"},
                }})),
                event.clone(),
                event, // Repeated delivery must not bill the request twice.
                ev(json!({"type": "token_usage", "usage": {"input_tokens": 100.0, "output_tokens": 50.0, "cost": want_cost - 0.02}})),
                ev(json!({"type": "tool_call", "agent_name": "root", "tool_call": {"id": "call-1", "type": "function", "function": {"name": "shell", "arguments": "{}"}}})),
                result_event("call-1", "done"),
                ev(json!({"type": "agent_choice", "content": "Finished.", "agent_name": "root"})),
                ev(json!({"type": "token_usage", "usage": {
                    "input_tokens": 200.0, "output_tokens": 25.0, "cost": want_cost,
                    "last_message": {"input_tokens": 200.0, "output_tokens": 25.0, "Cost": 0.02, "Model": "chat-model"},
                }})),
                ev(json!({"type": "stream_stopped"})),
            ];
            let sess = session_from_events(&events, "accounting", &strings(&["Run the tool."]));
            let items = sess.items();
            const EVAL_INDEX: usize = 2;
            assert_eq!(items.len(), EVAL_INDEX + 3, "{content}/{name}");
            let tool_msg = items[1].item().unwrap().message.as_ref().unwrap();
            assert_eq!(tool_msg.message.content, content);
            assert_eq!(items[EVAL_INDEX].evaluation(), Some(&evaluation), "{name}");
            assert_eq!(tool_msg.message.tool_calls.len(), 1);
            assert_eq!(tool_msg.message.tool_calls[0].id, "call-1");
            assert_eq!(tool_msg.message.usage, Some(Usage { input_tokens: 100, output_tokens: 50, ..Default::default() }));
            assert_eq!(tool_msg.message.model, "chat-model");
            assert!((tool_msg.message.cost - 0.01).abs() < 1e-12);
            assert!((sess.total_cost() - want_cost).abs() < 1e-12, "{name}");
            let (input, output, total) = sess.tokens_and_cost();
            assert_eq!((input, output), (200, 25));
            assert!((total - want_cost).abs() < 1e-12);

            let mut run = EvalRun { name: "accounting".into(), results: vec![CaseResult { session: Some(sess.clone()), ..Default::default() }], ..Default::default() };
            let dir = tempfile::tempdir().unwrap();
            let path = save_run_sessions_json(&mut run, dir.path()).unwrap();
            let exported: RunOutput = serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap();
            assert_eq!(exported.sessions[0].items()[EVAL_INDEX].evaluation(), Some(&evaluation));
            assert!((exported.sessions[0].total_cost() - want_cost).abs() < 1e-12);

            // SQLite (adapted): the scalar session cost survives; evaluation
            // items are not stored by the runtime store yet.
            let db = save_run_sessions(&run, dir.path()).await.unwrap();
            let store = SqliteSessionStore::open(&db).unwrap();
            let loaded = store.get_session(&sess.id).await.unwrap();
            assert!((loaded.cost - want_cost).abs() < 1e-12);
            assert_eq!(loaded.messages.len(), 4);
        }
    }
}

#[test]
fn test_session_from_events_evaluation_usage_malformed() {
    // Go's "unencodable" (NaN cost) row cannot be built: serde_json values hold no NaN.
    for (name, payload) in [
        ("missing", Value::Null),
        ("wrong type", json!("not an evaluation")),
        ("missing ID", json!({"cost": 1})),
        ("invalid cost", json!({"id": "bad", "cost": "unknown"})),
        ("invalid usage", json!({"id": "bad", "usage": {"input_tokens": "invalid"}})),
    ] {
        let s = session_from_events(
            &[
                ev(json!({"type": "agent_choice", "content": "Before"})),
                ev(json!({"type": "evaluation_usage", "evaluation": payload})),
                ev(json!({"type": "agent_choice", "content": " after"})),
                ev(json!({"type": "stream_stopped"})),
            ],
            "malformed",
            &strings(&["question"]),
        );
        assert_eq!(s.items().len(), 2, "{name}");
        assert_eq!(s.messages[1].message.as_ref().unwrap().message.content, "Before after", "{name}");
        assert_eq!(s.total_cost(), 0.0, "{name}");
    }
}

#[test]
fn test_session_from_events_evaluation_denies_usage_only_turn() {
    let s = session_from_events(
        &[
            ev(json!({"type": "user_message"})),
            ev(json!({"type": "token_usage", "agent_name": "root", "timestamp": "2026-09-22T12:00:00Z", "usage": {
                "input_tokens": 100.0, "output_tokens": 50.0, "cost": 0.01,
                "last_message": {"input_tokens": 100.0, "output_tokens": 50.0, "Cost": 0.01, "Model": "chat-model"},
            }})),
            evaluation_event("denied", 0.25),
            ev(json!({"type": "token_usage", "usage": {"input_tokens": 100.0, "output_tokens": 50.0, "cost": 0.26}})),
            result_event("blocked", "denied by evaluator"),
            ev(json!({"type": "stream_stopped"})),
        ],
        "denied",
        &strings(&["Run the tool."]),
    );
    let items = s.items();
    assert_eq!(items.len(), 4);
    let usage = items[1].item().unwrap().message.as_ref().unwrap();
    assert!(usage.message.content.is_empty());
    assert_eq!(usage.agent_name, "root");
    assert_eq!(usage.message.created_at, "2026-09-22T12:00:00Z");
    assert_eq!(usage.message.usage, Some(Usage { input_tokens: 100, output_tokens: 50, ..Default::default() }));
    assert_eq!(items[2].evaluation().unwrap().id, "denied");
    assert_eq!(items[3].item().unwrap().message.as_ref().unwrap().message.role, MessageRole::Tool);
    assert!((s.total_cost() - 0.26).abs() < 1e-12);
    assert!((s.tokens_and_cost().2 - 0.26).abs() < 1e-12);
}

#[tokio::test]
async fn test_session_from_events_parallel_tool_replay() {
    let orders: [&[&str]; 3] = [
        &["evaluation-A", "call-A", "evaluation-B", "call-B", "result-B", "result-A"],
        &["evaluation-A", "call-A", "result-A", "evaluation-B", "call-B", "result-B"],
        &["call-A", "result-A", "call-B", "result-B"],
    ];
    for order in orders {
        for boundary in ["content", "reasoning", "usage only", "tool only", "stream stopped", "end of input", "error", "budget"] {
            let label = format!("{}/{}/{boundary}", order[0], order[2]);
            let mut events = vec![
                ev(json!({"type": "user_message"})),
                ev(json!({"type": "agent_choice", "content": "Checking.", "agent_name": "root"})),
                replay_usage(0.01, 0.01),
            ];
            let mut want_order = Vec::new();
            let mut want_cost = 0.01;
            for key in order {
                if key.starts_with("evaluation-") {
                    let e = evaluation_event(key, 0.25);
                    events.push(e.clone());
                    events.push(e);
                    want_order.push(key.to_string());
                    want_cost += 0.25;
                } else if let Some(id) = key.strip_prefix("call-") {
                    events.push(replay_tool(id));
                } else if let Some(id) = key.strip_prefix("result-") {
                    events.push(result_event(id, key));
                    want_order.push(key.to_string());
                }
            }
            match boundary {
                "content" | "reasoning" | "usage only" | "tool only" => {
                    match boundary {
                        "content" => events.push(ev(json!({"type": "agent_choice", "content": "Done."}))),
                        "reasoning" => events.push(ev(json!({"type": "agent_choice_reasoning", "content": "Both succeeded."}))),
                        "tool only" => events.push(ev(json!({"type": "partial_tool_call"}))),
                        _ => {}
                    }
                    want_cost += 0.02;
                    events.push(replay_usage(0.02, want_cost));
                    if boundary == "tool only" {
                        events.push(replay_tool("C"));
                        events.push(result_event("C", "result-C"));
                    }
                    events.push(ev(json!({"type": "stream_stopped"})));
                }
                "stream stopped" => events.push(ev(json!({"type": "stream_stopped"}))),
                "error" => events.push(ev(json!({"type": "error", "error": "stopped"}))),
                "budget" => {
                    events.push(budget_exceeded());
                    events.push(budget_exceeded());
                }
                _ => {}
            }

            let sess = session_from_events(&events, "parallel", &strings(&["Run both tools."]));
            let mut want = want_results(&[("A", "result-A"), ("B", "result-B")]);
            if boundary == "tool only" {
                want.insert("C".into(), "result-C".into());
            }
            for (name, restored, with_evaluations) in replay_round_trips(&sess).await {
                let items: Vec<ItemRef<'_>> = if with_evaluations {
                    restored.items()
                } else {
                    restored.session.messages.iter().map(ItemRef::Item).collect()
                };
                let want_here: Vec<&String> = want_order.iter().filter(|k| with_evaluations || !k.starts_with("evaluation-")).collect();
                assert!(items.len() >= 2 + want_here.len(), "{label}/{name}");
                let batch = items[1].item().unwrap().message.as_ref().unwrap();
                let ids: Vec<_> = batch.message.tool_calls.iter().map(|c| c.id.as_str()).collect();
                assert_eq!(ids, ["A", "B"], "{label}/{name}");
                let defs: Vec<_> = batch.message.tool_definitions.iter().map(|d| d.name.as_str()).collect();
                assert_eq!(defs, ["tool-A", "tool-B"], "{label}/{name}");
                assert_eq!(batch.message.content, "Checking.");
                assert!((batch.message.cost - 0.01).abs() < 1e-12);
                for (i, want_key) in want_here.iter().enumerate() {
                    match items[i + 2] {
                        ItemRef::Evaluation(e) => assert_eq!(&&e.id, want_key, "{label}/{name}"),
                        ItemRef::Item(item) => assert_eq!(&&item.message.as_ref().unwrap().message.content, want_key, "{label}/{name}"),
                    }
                }
                if with_evaluations {
                    assert!((restored.total_cost() - want_cost).abs() < 1e-12, "{label}/{name}");
                }
                assert!((restored.tokens_and_cost().2 - want_cost).abs() < 1e-12, "{label}/{name}");
                assert_tool_replay(&restored, &want);
            }
        }
    }
}

#[test]
fn test_session_from_events_evaluation_flush_boundaries() {
    for usage_only in [false, true] {
        for boundary in ["end", "stream stopped", "error", "budget", "next assistant", "next usage"] {
            let mut events = Vec::new();
            let mut want_cost = 0.5;
            if usage_only {
                events.push(replay_usage(0.01, 0.01));
                want_cost += 0.01;
            }
            let first = evaluation_event("first", 0.25);
            events.extend([first.clone(), ev(json!({"type": "evaluation_usage", "evaluation": "malformed"})), evaluation_event("second", 0.25), first.clone()]);
            match boundary {
                "stream stopped" => events.push(ev(json!({"type": "stream_stopped"}))),
                "error" => events.push(ev(json!({"type": "error", "error": "denied"}))),
                "budget" => events.extend([budget_exceeded(), budget_exceeded()]),
                "next assistant" => events.push(ev(json!({"type": "agent_choice", "content": "Denied."}))),
                "next usage" => {
                    want_cost += 0.02;
                    events.push(replay_usage(0.02, want_cost));
                }
                _ => {}
            }
            events.push(first); // Duplicate delivery after a flush is also harmless.
            let s = session_from_events(&events, "denied", &strings(&["Run it."]));
            let items = s.items();
            let label = format!("{boundary}/usage={usage_only}");
            assert_eq!(items[0].item().unwrap().message.as_ref().unwrap().message.role, MessageRole::User, "{label}");
            let mut idx = 1;
            if usage_only {
                idx += 1;
                let m = items[1].item().unwrap().message.as_ref().unwrap();
                assert!(m.message.usage.is_some(), "{label}");
                assert!((m.message.cost - 0.01).abs() < 1e-12);
            }
            assert_eq!(items[idx].evaluation().map(|e| e.id.as_str()), Some("first"), "{label}");
            assert_eq!(items[idx + 1].evaluation().map(|e| e.id.as_str()), Some("second"), "{label}");
            assert!((s.total_cost() - want_cost).abs() < 1e-12, "{label}");
            assert!((s.tokens_and_cost().2 - want_cost).abs() < 1e-12, "{label}");
        }
    }
}

#[test]
fn test_session_from_events_repeated_evaluation_does_not_split_next_response() {
    let event = evaluation_event("request", 0.25);
    let s = session_from_events(
        &[
            ev(json!({"type": "user_message"})),
            replay_usage(0.01, 0.01),
            event.clone(),
            replay_tool("A"),
            result_event("A", "result-A"),
            ev(json!({"type": "agent_choice", "content": "All"})),
            event.clone(),
            ev(json!({"type": "agent_choice", "content": " done."})),
            replay_usage(0.02, 0.28),
            ev(json!({"type": "stream_stopped"})),
            event,
            ev(json!({"type": "user_message"})),
            ev(json!({"type": "agent_choice", "content": "Next answer."})),
        ],
        "repeated",
        &strings(&["Run it.", "Next question."]),
    );
    let items = s.items();
    assert_eq!(items.len(), 7);
    let content = |i: usize| items[i].item().unwrap().message.as_ref().unwrap().message.content.clone();
    assert_eq!(content(4), "All done.");
    assert_eq!(content(5), "Next question.");
    assert_eq!(content(6), "Next answer.");
    assert!((s.total_cost() - 0.28).abs() < 1e-12);
    assert_tool_replay(&s, &want_results(&[("A", "result-A")]));
}

/// Go `outputEvents`.
fn output_events(id: &str, agent: &str, response: &str, failed: bool) -> Vec<Event> {
    vec![
        ev(json!({"type": "tool_call", "agent_name": agent, "tool_call": {"id": id, "function": {"name": STRUCTURED_OUTPUT_TOOL_NAME, "arguments": response}}})),
        ev(json!({
            "type": "tool_call_response", "agent_name": agent, "tool_call_id": id,
            "tool_definition": {"name": STRUCTURED_OUTPUT_TOOL_NAME},
            "response": response, "result": {"isError": failed},
        })),
    ]
}

#[tokio::test]
async fn test_eval_structured_output_uses_accepted_final_answer() {
    let mut events = vec![ev(json!({"type": "agent_choice", "agent_name": "root", "content": "Checking the team."}))];
    events.extend(output_events("rejected", "root", r#"{"status":"ready"}"#, true));
    events.extend(output_events("specialist", "reviewer", r#"{"status":"ready"}"#, false));
    events.extend(output_events("accepted", "root", r#"{"status":"needs_review"}"#, false));
    events.extend([ev(json!({"type": "message_added"})), ev(json!({"type": "stream_stopped"}))]);

    let (response, cost, tokens, calls) = parse_container_events(&events);
    assert_eq!((cost, tokens, calls.len()), (0.0, 0, 3));
    assert_eq!(serde_json::from_str::<Value>(&response).unwrap(), json!({"status": "needs_review"}));
    let results = crate::evaluation::assertions::run_assertions(&[Assertion::new("final decision", "equals", r#"{"status":"needs_review"}"#)], &response, 0.0, &[]);
    assert!(results[0].passed);

    let sess = session_from_events(&events, "structured", &strings(&["Review this team."]));
    assert_eq!(sess.get_last_assistant_message_content(), response);
    let messages = sess.get_all_messages();
    let last = messages.last().unwrap();
    assert_eq!(last.agent_name, "root");
    assert!(last.message.tool_calls.is_empty());
    assert_eq!(messages.iter().filter(|m| m.message.role == MessageRole::Assistant && m.message.content == response).count(), 1);
    assert!(messages.iter().filter(|m| m.message.tool_call_id == "rejected").all(|m| m.message.is_error));
    assert!(crate::evaluation::eval::build_transcript(&events).contains(&format!("[Agent root final answer]:\n{response}")));

    let restored: EvalSession = serde_json::from_str(&serde_json::to_string(&sess).unwrap()).unwrap();
    assert_eq!(restored.get_last_assistant_message_content(), response);
    for (name, round_trip, _) in replay_round_trips(&sess).await {
        assert_eq!(round_trip.get_last_assistant_message_content(), response, "{name}");
    }
}

#[test]
fn test_eval_structured_output_rejects_untrusted_responses() {
    type Edit = fn(&mut Vec<Event>);
    let edits: [(&str, Edit); 7] = [
        ("uncorrelated", |e| {
            e.remove(0);
        }),
        ("wrong call ID", |e| {
            e[1].insert("tool_call_id".into(), json!("another"));
        }),
        ("wrong agent", |e| {
            e[1].insert("agent_name".into(), json!("other"));
        }),
        ("ordinary tool", |e| {
            e[0]["tool_call"]["function"]["name"] = json!("get_rules");
        }),
        ("missing result", |e| {
            e[1].remove("result");
        }),
        ("rejected", |e| {
            e[1].insert("result".into(), json!({"isError": true}));
        }),
        ("malformed", |e| {
            e[1].insert("response".into(), json!("invalid"));
        }),
    ];
    for (name, edit) in edits {
        let mut events = output_events("output", "root", r#"{"answer":"ok"}"#, false);
        edit(&mut events);
        assert!(accepted_structured_outputs(&events).is_empty(), "{name}");
        assert!(parse_container_events(&events).0.is_empty(), "{name}");
        assert!(session_from_events(&events, "invalid", &[]).get_last_assistant_message_content().is_empty(), "{name}");
    }
}

#[test]
fn test_eval_structured_output_does_not_duplicate_responses() {
    let mut events = output_events("output", "root", r#"{"answer":"ok"}"#, false);
    events.push(events[1].clone());
    assert_eq!(accepted_structured_outputs(&events).len(), 1);
}

#[test]
fn test_eval_structured_output_final_turn() {
    for agent in ["root", "analyzer", ""] {
        let mut events = output_events("output", agent, r#"{"answer":"ok"}"#, false);
        assert_eq!(serde_json::from_str::<Value>(&parse_container_events(&events).0).unwrap(), json!({"answer": "ok"}));
        events.extend([
            ev(json!({"type": "stream_stopped"})),
            ev(json!({"type": "agent_choice", "agent_name": "summary", "content": "The final "})),
            ev(json!({"type": "agent_choice", "agent_name": "summary", "content": "summary."})),
        ]);
        assert_eq!(parse_container_events(&events).0, "The final summary.", "{agent}");
    }
}

#[test]
fn test_eval_structured_output_attribution_and_correlation() {
    let mut events = output_events("output", "root", r#"{"answer":"root"}"#, false);
    let wrong = output_events("output", "other", r#"{"answer":"wrong"}"#, false).remove(1);
    events.insert(1, wrong);
    assert_eq!(accepted_structured_outputs(&events).len(), 1);

    let mut events = output_events("output", "", r#"{"answer":"ok"}"#, false);
    events[0].remove("agent_name");
    events[1].remove("agent_name");
    assert_eq!(accepted_structured_outputs(&events).len(), 1);

    let mut events = output_events("shared", "root", r#"{"answer":"root"}"#, false);
    events.extend(output_events("shared", "reader", r#"{"answer":"reader"}"#, false));
    assert_eq!(accepted_structured_outputs(&events).len(), 2);
}

#[test]
fn test_eval_structured_output_supports_all_json_schema_types() {
    for value in [r#"["one","two"]"#, r#""answer""#, "42", "true", "null"] {
        let events = output_events("output", "root", value, false);
        let (response, cost, tokens, calls) = parse_container_events(&events);
        assert_eq!(response, value);
        assert_eq!((cost, tokens, calls.len()), (0.0, 0, 1));
        assert_eq!(session_from_events(&events, "value", &[]).get_last_assistant_message_content(), value);
    }
}
