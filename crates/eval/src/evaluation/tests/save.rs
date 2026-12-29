//! Port of `save_test.go`.

use ruagent_core::chat::MessageRole;
use ruagent_runtime::session::store::{SqliteSessionStore, Store};
use ruagent_runtime::session::{Session, Termination, TERMINATION_REASON_BUDGET_EXCEEDED};
use serde_json::json;

use super::support::*;
use crate::evaluation::save::{parse_tool_call, parse_tool_definition};
use crate::evaluation::*;

fn sess(title: &str, question: &str) -> EvalSession {
    EvalSession::new(Session::new().with_title(title).with_user_message(question))
}

#[test]
fn test_save_with_custom_filename() {
    let dir = tempfile::tempdir().unwrap();
    let evals = dir.path().join("evals");
    let mut s = EvalSession::new(Session::new().with_id("test-session-id"));

    let file = save_in(&evals, &mut s, "my-custom-eval").unwrap();
    assert_eq!(file, evals.join("my-custom-eval.json"));
    let saved: EvalSession = serde_json::from_slice(&std::fs::read(&file).unwrap()).unwrap();
    assert_eq!(saved.evals.as_ref().unwrap().relevance(), &[] as &[String]);
    let raw: serde_json::Value = serde_json::from_slice(&std::fs::read(&file).unwrap()).unwrap();
    assert_eq!(raw["evals"], json!({"relevance": []}));

    let file2 = save_in(&evals, &mut s, "").unwrap();
    assert_eq!(file2, evals.join("test-session-id.json"));
    assert!(file2.is_file());

    let file3 = save_in(&evals, &mut s, "my-custom-eval").unwrap();
    assert_eq!(file3, evals.join("my-custom-eval_1.json"));
    assert!(file3.is_file());
}

async fn stored_sessions(path: &std::path::Path) -> Vec<Session> {
    let store = SqliteSessionStore::open(path).unwrap();
    let sessions = store.get_sessions().await.unwrap();
    store.close().await.unwrap();
    sessions
}

#[tokio::test]
async fn test_save_run_sessions() {
    let dir = tempfile::tempdir().unwrap();
    let run = EvalRun {
        name: "test-eval-001".into(),
        results: vec![
            CaseResult { title: "eval-test-1".into(), session: Some(sess("eval-test-1", "What is the capital of France?")), ..Default::default() },
            CaseResult { title: "eval-test-2".into(), session: Some(sess("eval-test-2", "What is 2+2?")), ..Default::default() },
            CaseResult { title: "eval-test-3".into(), error: "container failed".into(), ..Default::default() },
        ],
        ..Default::default()
    };
    let db = save_run_sessions(&run, dir.path()).await.unwrap();
    assert_eq!(db, dir.path().join("test-eval-001.db"));
    assert!(db.is_file());
    let sessions = stored_sessions(&db).await;
    assert_eq!(sessions.len(), 2, "should have 2 sessions (excluding the error case)");
    let titles: Vec<_> = sessions.iter().map(|s| s.title.as_str()).collect();
    assert!(titles.contains(&"eval-test-1") && titles.contains(&"eval-test-2"));
}

#[test]
fn test_save_run_sessions_json() {
    let dir = tempfile::tempdir().unwrap();
    let mut s1 = sess("eval-json-1", "What is the capital of France?");
    s1.set_tokens_and_cost(100, 50, 0.01);
    s1.evals = Some(EvalCriteria { relevance: Some(strings(&["mentions Paris", "mentions France"])), ..Default::default() });
    let mut s2 = sess("eval-json-2", "What is 2+2?");
    s2.set_tokens_and_cost(80, 30, 0.005);
    s2.evals = Some(EvalCriteria { relevance: Some(strings(&["gives the correct answer", "explains the math"])), ..Default::default() });
    let rr = |c: &str, p: bool, r: &str| RelevanceResult { criterion: c.into(), passed: p, reason: r.into(), probability: None };
    let mut run = EvalRun {
        name: "test-json-001".into(),
        duration: std::time::Duration::from_secs(42),
        config: Config {
            agent_filename: "./test-agent.yaml".into(),
            judge_model: "anthropic/claude-opus-4-5".into(),
            concurrency: 4,
            evals_dir: "./evals".into(),
            ..Default::default()
        },
        summary: Summary { total_evals: 3, failed_evals: 1, total_cost: 0.015, ..Default::default() },
        results: vec![
            CaseResult {
                title: "eval-json-1".into(),
                cost: 0.01,
                output_tokens: 50,
                relevance_passed: 2.0,
                relevance_expected: 2.0,
                relevance_results: vec![rr("mentions Paris", true, "response includes Paris"), rr("mentions France", true, "response includes France")],
                session: Some(s1),
                ..Default::default()
            },
            CaseResult {
                title: "eval-json-2".into(),
                cost: 0.005,
                output_tokens: 30,
                relevance_passed: 1.0,
                relevance_expected: 2.0,
                relevance_results: vec![rr("gives the correct answer", true, "the response says 4"), rr("explains the math", false, "no explanation given")],
                session: Some(s2),
                ..Default::default()
            },
            CaseResult { title: "eval-json-3".into(), error: "container failed".into(), ..Default::default() },
        ],
        ..Default::default()
    };
    let path = save_run_sessions_json(&mut run, dir.path()).unwrap();
    assert_eq!(path, dir.path().join("test-json-001.json"));
    let data = std::fs::read_to_string(&path).unwrap();
    let out: RunOutput = serde_json::from_str(&data).unwrap();
    assert_eq!(out.name, "test-json-001");
    assert_eq!(out.duration, "42s");
    assert_eq!(out.config.agent, "./test-agent.yaml");
    assert_eq!(out.config.judge_model, "anthropic/claude-opus-4-5");
    assert_eq!(out.config.concurrency, 4);
    assert_eq!(out.config.evals_dir, "./evals");
    assert_eq!((out.summary.total_evals, out.summary.failed_evals), (3, 1));
    assert!((out.summary.total_cost - 0.015).abs() < 1e-4);
    assert_eq!(out.sessions.len(), 2);

    let by_title = |t: &str| out.sessions.iter().find(|s| s.title == t).unwrap();
    let s1 = by_title("eval-json-1");
    assert_eq!(s1.tokens_and_cost().0, 100);
    assert_eq!(s1.tokens_and_cost().1, 50);
    assert!((s1.cost - 0.01).abs() < 1e-4);
    let r1 = s1.eval_result.as_ref().unwrap();
    assert!(r1.passed);
    assert!(!r1.successes.is_empty() && r1.failures.is_empty());
    assert!((r1.cost - 0.01).abs() < 1e-4);
    assert_eq!(r1.output_tokens, 50);
    let rel = r1.checks.relevance.as_ref().unwrap();
    assert!(rel.passed);
    assert_eq!((rel.passed_count, rel.total), (2.0, 2.0));
    assert!(r1.checks.size.is_none() && r1.checks.tool_calls.is_none());

    let s2 = by_title("eval-json-2");
    assert_eq!(s2.tokens_and_cost(), (80, 30, 0.005));
    let r2 = s2.eval_result.as_ref().unwrap();
    assert!(!r2.passed && !r2.failures.is_empty());
    let rel = r2.checks.relevance.as_ref().unwrap();
    assert!(!rel.passed);
    assert_eq!((rel.passed_count, rel.total), (1.0, 2.0));
    assert_eq!(rel.results.len(), 2);
    assert!(rel.results[0].passed);
    assert_eq!(rel.results[0].reason, "the response says 4");
    assert!(!rel.results[1].passed);
    assert_eq!(rel.results[1].criterion, "explains the math");
    assert_eq!(rel.results[1].reason, "no explanation given");

    // Go key order of RunOutput, RunOutputConfig and the session prefix.
    let v: serde_json::Value = serde_json::from_str(&data).unwrap();
    let keys = |v: &serde_json::Value| v.as_object().unwrap().keys().cloned().collect::<Vec<_>>();
    assert_eq!(keys(&v), ["name", "timestamp", "duration", "config", "summary", "sessions"]);
    assert_eq!(keys(&v["config"]), ["agent", "judge_model", "concurrency", "evals_dir", "agent_image"]);
    let sk = keys(&v["sessions"][0]);
    assert_eq!(&sk[..6], ["id", "origin", "title", "evals", "eval_result", "messages"]);
    assert_eq!(keys(&v["sessions"][0]["eval_result"]), ["passed", "successes", "cost", "output_tokens", "checks"]);
}

fn save_and_read(cfg: Config) -> (RunOutput, serde_json::Value) {
    let dir = tempfile::tempdir().unwrap();
    let mut run = EvalRun { name: "cfg-run".into(), config: cfg, ..Default::default() };
    let path = save_run_sessions_json(&mut run, dir.path()).unwrap();
    let data = std::fs::read_to_string(path).unwrap();
    (serde_json::from_str(&data).unwrap(), serde_json::from_str(&data).unwrap())
}

#[test]
fn test_save_run_sessions_json_container_runtime() {
    let (out, _) = save_and_read(Config { container_runtime: "podman".into(), ..Default::default() });
    assert_eq!(out.config.container_runtime, "podman");
    let (_, raw) = save_and_read(Config::default());
    assert!(raw["config"].get("container_runtime").is_none());
}

#[test]
fn test_save_run_sessions_json_agent_image() {
    let (out, _) = save_and_read(Config::default());
    assert_eq!(out.config.agent_image, default_agent_image());
    let (out, _) = save_and_read(Config { agent_image: "docker/docker-agent:1.100.0".into(), ..Default::default() });
    assert_eq!(out.config.agent_image, "docker/docker-agent:1.100.0");
    let (_, raw) = save_and_read(Config { agent_image: NO_AGENT_IMAGE.into(), ..Default::default() });
    assert_eq!(raw["config"]["agent_image"], json!(""), "present but empty when injection is skipped");
}

#[test]
fn test_saved_eval_records_flavors() {
    let (out, _) = save_and_read(Config { flavors: strings(&["baseline", "fixtures"]), ..Default::default() });
    assert_eq!(out.config.flavors, ["baseline", "fixtures"]);
}

#[tokio::test]
async fn test_save_run_sessions_with_cost() {
    let dir = tempfile::tempdir().unwrap();
    let mut s = sess("cost-test", "test question");
    s.set_tokens_and_cost(500, 200, 0.0125);
    let run = EvalRun { name: "test-cost-001".into(), results: vec![CaseResult { title: "cost-test".into(), session: Some(s), ..Default::default() }], ..Default::default() };
    let db = save_run_sessions(&run, dir.path()).await.unwrap();
    let sessions = stored_sessions(&db).await;
    assert_eq!(sessions.len(), 1);
    assert_eq!((sessions[0].input_tokens, sessions[0].output_tokens), (500, 200));
    assert!((sessions[0].cost - 0.0125).abs() < 1e-4, "cost should be preserved");
}

#[test]
fn test_session_from_events() {
    let cases: Vec<(&str, Vec<Event>, usize, &str)> = vec![
        ("empty events", vec![], 1, ""),
        (
            "agent choice events",
            vec![
                ev(json!({"type": "agent_choice", "content": "Hello ", "agent_name": "root"})),
                ev(json!({"type": "agent_choice", "content": "world!"})),
                ev(json!({"type": "stream_stopped"})),
            ],
            2,
            "Hello world!",
        ),
        (
            "tool calls and responses",
            vec![
                ev(json!({"type": "agent_choice", "content": "Let me help.", "agent_name": "root"})),
                ev(json!({"type": "tool_call", "tool_call": {"id": "call_123", "type": "function", "function": {"name": "read_file", "arguments": r#"{"path": "test.txt"}"#}}})),
                ev(json!({"type": "tool_call_response", "tool_call_id": "call_123", "response": "file content"})),
                ev(json!({"type": "agent_choice", "content": "Done!"})),
                ev(json!({"type": "stream_stopped"})),
            ],
            4,
            "Done!",
        ),
        (
            "token usage updates session",
            vec![
                ev(json!({"type": "agent_choice", "content": "Answer"})),
                ev(json!({"type": "token_usage", "usage": {"input_tokens": 100.0, "output_tokens": 50.0, "cost": 0.005}})),
                ev(json!({"type": "stream_stopped"})),
            ],
            2,
            "Answer",
        ),
    ];
    for (name, events, want_messages, want_content) in cases {
        let s = session_from_events(&events, "test", &strings(&["q"]));
        assert_eq!(s.title, "test", "{name}");
        assert_eq!(s.messages.len(), want_messages, "{name}");
        let first = &s.messages[0].message.as_ref().unwrap().message;
        assert_eq!((first.role, first.content.as_str()), (MessageRole::User, "q"), "{name}");
        if !want_content.is_empty() {
            assert_eq!(s.get_last_assistant_message_content(), want_content, "{name}");
        }
        assert!(s.tools_approved && s.non_interactive, "{name}");
        assert!(s.working_dir.is_empty());
    }
}

#[test]
fn test_session_from_events_token_usage() {
    let s = session_from_events(
        &[
            ev(json!({"type": "agent_choice", "content": "Answer"})),
            ev(json!({"type": "token_usage", "usage": {"input_tokens": 100.0, "output_tokens": 50.0, "cost": 0.005}})),
            ev(json!({"type": "stream_stopped"})),
        ],
        "test",
        &strings(&["question"]),
    );
    assert_eq!((s.input_tokens, s.output_tokens), (100, 50));
    assert!((s.cost - 0.005).abs() < 1e-4);
}

#[test]
fn test_session_from_events_partial_token_usage() {
    for (name, second, input, output, cost) in [
        ("second event omits input_tokens and cost", json!({"output_tokens": 80.0}), 100, 80, 0.005),
        ("second event omits output_tokens", json!({"input_tokens": 200.0, "cost": 0.01}), 200, 50, 0.01),
        ("second event omits every field", json!({}), 100, 50, 0.005),
    ] {
        let s = session_from_events(
            &[
                ev(json!({"type": "agent_choice", "content": "Answer"})),
                ev(json!({"type": "token_usage", "usage": {"input_tokens": 100.0, "output_tokens": 50.0, "cost": 0.005}})),
                ev(json!({"type": "token_usage", "usage": second})),
                ev(json!({"type": "stream_stopped"})),
            ],
            "test",
            &strings(&["question"]),
        );
        let (i, o, c) = s.tokens_and_cost();
        assert_eq!((i, o), (input, output), "{name}");
        assert!((c - cost).abs() < 1e-4, "{name}");
    }
}

#[test]
fn test_parse_tool_call() {
    let tc = ev(json!({"id": "call_abc", "type": "function", "function": {"name": "read_file", "arguments": r#"{"path": "foo.txt"}"#}}));
    let call = parse_tool_call(&tc);
    assert_eq!(call.id, "call_abc");
    assert_eq!(call.kind, "function");
    assert_eq!(call.function.name, "read_file");
    let args: serde_json::Value = serde_json::from_str(&call.function.arguments).unwrap();
    assert_eq!(args, json!({"path": "foo.txt"}));
    // Missing and wrong-typed fields stay empty.
    let call = parse_tool_call(&ev(json!({"id": 7, "function": "nope"})));
    assert!(call.id.is_empty() && call.function.name.is_empty());
}

#[test]
fn test_parse_tool_definition() {
    let td = ev(json!({
        "name": "read_file",
        "category": "filesystem",
        "description": "Read the contents of a file",
        "parameters": {"type": "object", "properties": {"path": {"type": "string", "description": "The file path to read"}}},
    }));
    let tool = parse_tool_definition(&td);
    assert_eq!(tool.name, "read_file");
    assert_eq!(tool.category, "filesystem");
    assert_eq!(tool.description, "Read the contents of a file");
    assert!(!tool.parameters.is_null());
}

fn first_assistant(s: &EvalSession) -> ruagent_runtime::session::Message {
    s.messages
        .iter()
        .filter_map(|i| i.message.clone())
        .find(|m| m.message.role == MessageRole::Assistant)
        .expect("assistant message")
}

#[test]
fn test_session_from_events_with_tool_definitions() {
    let s = session_from_events(
        &[
            ev(json!({"type": "agent_choice", "content": "Let me read that file.", "agent_name": "root"})),
            ev(json!({
                "type": "tool_call",
                "tool_call": {"id": "call_123", "type": "function", "function": {"name": "read_file", "arguments": r#"{"path": "test.txt"}"#}},
                "tool_definition": {"name": "read_file", "category": "filesystem", "description": "Read the contents of a file"},
            })),
            ev(json!({"type": "tool_call_response", "tool_call_id": "call_123", "response": "file content"})),
            ev(json!({"type": "stream_stopped"})),
        ],
        "test",
        &strings(&["read the file"]),
    );
    let m = first_assistant(&s);
    assert_eq!(m.message.tool_calls.len(), 1);
    assert_eq!(m.message.tool_definitions.len(), 1);
    assert_eq!(m.message.tool_calls[0].id, "call_123");
    assert_eq!(m.message.tool_calls[0].function.name, "read_file");
    let d = &m.message.tool_definitions[0];
    assert_eq!((d.name.as_str(), d.category.as_str(), d.description.as_str()), ("read_file", "filesystem", "Read the contents of a file"));
}

#[test]
fn test_session_from_events_with_reasoning_content() {
    let s = session_from_events(
        &[
            ev(json!({"type": "agent_choice_reasoning", "content": "Let me think about this...", "agent_name": "root"})),
            ev(json!({"type": "agent_choice_reasoning", "content": " I should analyze the question."})),
            ev(json!({"type": "agent_choice", "content": "Here is my answer."})),
            ev(json!({"type": "stream_stopped"})),
        ],
        "test",
        &strings(&["complex question"]),
    );
    let m = first_assistant(&s);
    assert_eq!(m.message.content, "Here is my answer.");
    assert_eq!(m.message.reasoning_content, "Let me think about this... I should analyze the question.");
    assert_eq!(m.agent_name, "root");
}

#[test]
fn test_session_from_events_with_per_message_usage() {
    let s = session_from_events(
        &[
            ev(json!({"type": "agent_choice", "content": "Hello!", "agent_name": "root"})),
            ev(json!({"type": "token_usage", "usage": {
                "input_tokens": 100.0, "output_tokens": 50.0, "cost": 0.005,
                "last_message": {"input_tokens": 100.0, "output_tokens": 50.0, "cached_input_tokens": 25.0, "Model": "gpt-4o", "Cost": 0.005},
            }})),
            ev(json!({"type": "stream_stopped"})),
        ],
        "test",
        &strings(&["hi"]),
    );
    assert_eq!((s.input_tokens, s.output_tokens), (100, 50));
    assert!((s.cost - 0.005).abs() < 1e-4);
    let m = first_assistant(&s);
    assert_eq!(m.message.model, "gpt-4o");
    assert!((m.message.cost - 0.005).abs() < 1e-4);
    let u = m.message.usage.unwrap();
    assert_eq!((u.input_tokens, u.output_tokens, u.cached_input_tokens), (100, 50, 25));
}

#[test]
fn test_session_from_events_with_error() {
    let s = session_from_events(
        &[
            ev(json!({"type": "agent_choice", "content": "Let me try...", "agent_name": "root"})),
            ev(json!({"type": "error", "error": "API rate limit exceeded"})),
            ev(json!({"type": "stream_stopped"})),
        ],
        "test",
        &strings(&["do something"]),
    );
    assert_eq!(s.messages.len(), 3);
    let e = &s.messages[2].message.as_ref().unwrap().message;
    assert_eq!(e.role, MessageRole::System);
    assert_eq!(e.content, "Error: API rate limit exceeded");
}

#[test]
fn test_session_from_events_with_session_title() {
    let s = session_from_events(
        &[
            ev(json!({"type": "session_title", "title": "Auto-generated title"})),
            ev(json!({"type": "agent_choice", "content": "Hello!"})),
            ev(json!({"type": "stream_stopped"})),
        ],
        "default-title",
        &strings(&["hi"]),
    );
    assert_eq!(s.title, "Auto-generated title");
}

#[test]
fn test_input_id_passthrough() {
    const ID: &str = "aaaaaaaa-bbbb-cccc-dddd-eeeeeeeeeeee";
    let mut s = session_from_events(&[], "title", &strings(&["q"]));
    s.input_id = ID.into();
    assert_eq!(s.input_id, ID);
    assert!(!s.id.is_empty());
    assert_ne!(s.id, ID);
    let raw: serde_json::Value = serde_json::to_value(&s).unwrap();
    let keys: Vec<_> = raw.as_object().unwrap().keys().take(4).cloned().collect();
    assert_eq!(keys, ["id", "origin", "input_id", "title"], "Go field order");
}

fn budget_session() -> EvalSession {
    session_from_events(
        &[
            ev(json!({"type": "agent_choice", "content": "Working on it.", "agent_name": "root"})),
            budget_exceeded(),
            message_added("sess-1", "root", BUDGET_STOP_TEXT),
            ev(json!({"type": "stream_stopped"})),
        ],
        "budget-case",
        &strings(&["do work"]),
    )
}

fn normal_session() -> EvalSession {
    session_from_events(
        &[ev(json!({"type": "agent_choice", "content": "All done.", "agent_name": "root"})), ev(json!({"type": "stream_stopped"}))],
        "normal-case",
        &strings(&["do work"]),
    )
}

#[test]
fn test_session_from_events_budget_termination() {
    let s = budget_session();
    assert_eq!(s.messages.len(), 4);
    assert_eq!(s.messages[0].message.as_ref().unwrap().message.role, MessageRole::User);
    assert_eq!(s.messages[1].message.as_ref().unwrap().message.content, "Working on it.");
    let term = s.messages[2].termination.clone().unwrap();
    assert_eq!(term.reason, TERMINATION_REASON_BUDGET_EXCEEDED);
    assert_eq!((term.budget.as_str(), term.limit.as_str(), term.config_path.as_str()), ("run", "max_cost", "budget.max_cost"));
    let stop = s.messages[3].message.clone().unwrap();
    assert_eq!(stop.message.role, MessageRole::Assistant);
    assert_eq!(stop.message.content, BUDGET_STOP_TEXT);
    assert_eq!(stop.agent_name, "root");
    assert_eq!(stop.message.created_at, "2024-01-15T10:30:01Z");
    assert!(stop.message.tool_calls.is_empty() && stop.message.reasoning_content.is_empty());
    assert!(stop.message.model.is_empty() && stop.message.usage.is_none());
    assert_eq!(s.termination(), Some(&term));
}

#[test]
fn test_session_from_events_budget_termination_repeated_events() {
    let s = session_from_events(
        &[
            budget_exceeded(),
            message_added("sess-1", "root", BUDGET_STOP_TEXT),
            budget_exceeded(),
            message_added("sess-1", "root", BUDGET_STOP_TEXT),
            ev(json!({"type": "stream_stopped"})),
        ],
        "budget-case",
        &strings(&["do work"]),
    );
    let markers = s.messages.iter().filter(|i| i.termination.is_some()).count();
    let stops = s.messages.iter().filter(|i| i.message.as_ref().is_some_and(|m| m.message.content == BUDGET_STOP_TEXT)).count();
    assert_eq!((markers, stops), (1, 1));
}

#[test]
fn test_session_from_events_foreign_message_added_ignored() {
    let s = session_from_events(
        &[
            message_added("sess-1", "root", "before any marker"),
            ev(json!({"type": "agent_choice", "content": "All done.", "agent_name": "root"})),
            message_added("other-session", "intruder", "after the turn"),
            ev(json!({"type": "stream_stopped"})),
        ],
        "normal-case",
        &strings(&["do work"]),
    );
    assert_eq!(s.messages.len(), 2);
    assert!(s.termination().is_none());
    for item in &s.messages {
        assert!(item.termination.is_none());
        if let Some(m) = &item.message {
            assert!(!m.message.content.contains("before any marker") && !m.message.content.contains("after the turn"));
        }
    }
}

#[test]
fn test_session_from_events_budget_termination_malformed_fields() {
    let mut e = budget_exceeded();
    e.insert("budget".into(), json!(42));
    e.insert("used".into(), serde_json::Value::Null);
    e.remove("config_path");
    e.insert("message".into(), json!(" \u{1}\t "));
    let s = session_from_events(&[e, ev(json!({"type": "stream_stopped"}))], "budget-case", &strings(&["do work"]));
    let term = s.termination().expect("malformed optional fields must not drop the marker");
    assert_eq!(term.reason, TERMINATION_REASON_BUDGET_EXCEEDED);
    assert!(term.budget.is_empty() && term.used.is_empty() && term.config_path.is_empty() && term.message.is_empty());
    assert_eq!(term.limit, "max_cost");
}

#[test]
fn test_session_from_events_budget_termination_without_stop_message() {
    let mut wrong_type = budget_exceeded_without_stop();
    wrong_type.insert("stop_message".into(), json!("not a map"));
    let mut wrong_role = budget_exceeded_without_stop();
    let mut payload = stop_message_payload("root", BUDGET_STOP_TEXT);
    payload["message"]["role"] = json!("user");
    wrong_role.insert("stop_message".into(), payload);
    let mut empty = budget_exceeded_without_stop();
    empty.insert("stop_message".into(), stop_message_payload("root", " \u{0} "));
    for (name, event) in [("stop_message absent", budget_exceeded_without_stop()), ("stop_message wrong type", wrong_type), ("stop_message wrong role", wrong_role), ("stop_message empty content", empty)] {
        let s = session_from_events(
            &[ev(json!({"type": "agent_choice", "content": "Working on it.", "agent_name": "root"})), event, ev(json!({"type": "stream_stopped"}))],
            "budget-case",
            &strings(&["do work"]),
        );
        assert!(s.termination().is_some(), "{name}: the marker stands alone");
        assert_eq!(s.get_last_assistant_message_content(), "Working on it.", "{name}");
    }
}

#[test]
fn test_session_from_events_foreign_events_cannot_disturb_budget_stop() {
    let s = session_from_events(
        &[
            ev(json!({"type": "agent_choice", "content": "Working on it.", "agent_name": "root"})),
            message_added("other-session", "intruder", "fake stop"),
            ev(json!({"type": "stream_stopped", "session_id": "other-session"})),
            budget_exceeded(),
            message_added("other-session", "intruder", "another fake stop"),
            ev(json!({"type": "stream_stopped"})),
        ],
        "budget-case",
        &strings(&["do work"]),
    );
    assert!(s.termination().is_some());
    let (mut marker, mut stop) = (None, None);
    for (i, item) in s.messages.iter().enumerate() {
        if item.termination.is_some() {
            marker = Some(i);
        }
        if let Some(m) = &item.message {
            assert_ne!(m.agent_name, "intruder");
            assert!(!m.message.content.contains("fake stop"));
            if m.message.content == BUDGET_STOP_TEXT {
                stop = Some(i);
            }
        }
    }
    assert_eq!(stop, marker.map(|m| m + 1), "the real stop must directly follow its marker");
}

#[tokio::test]
async fn test_save_run_sessions_budget_termination_round_trip() {
    let dir = tempfile::tempdir().unwrap();
    let run = EvalRun {
        name: "test-termination-001".into(),
        results: vec![
            CaseResult { title: "budget-case".into(), session: Some(budget_session()), ..Default::default() },
            CaseResult { title: "normal-case".into(), session: Some(normal_session()), ..Default::default() },
        ],
        ..Default::default()
    };
    let db = save_run_sessions(&run, dir.path()).await.unwrap();
    let sessions = stored_sessions(&db).await;
    assert_eq!(sessions.len(), 2);
    let loaded = sessions.iter().find(|s| s.title == "budget-case").unwrap();
    assert_eq!(loaded.messages.len(), 4);
    assert_eq!(
        loaded.messages[2].termination.clone().unwrap(),
        Termination {
            reason: TERMINATION_REASON_BUDGET_EXCEEDED.into(),
            budget: "run".into(),
            limit: "max_cost".into(),
            used: "$0.03".into(),
            max: "$0.03".into(),
            config_path: "budget.max_cost".into(),
            message: BUDGET_STOP_TEXT.into(),
        }
    );
    let stop = loaded.messages[3].message.clone().unwrap();
    assert_eq!((stop.message.role, stop.message.content.as_str(), stop.agent_name.as_str()), (MessageRole::Assistant, BUDGET_STOP_TEXT, "root"));
    let normal = sessions.iter().find(|s| s.title == "normal-case").unwrap();
    assert!(normal.termination().is_none());
    assert!(normal.messages.iter().all(|i| i.termination.is_none()));
}

#[test]
fn test_save_run_sessions_json_budget_termination() {
    let dir = tempfile::tempdir().unwrap();
    let error_sess = session_from_events(&[ev(json!({"type": "error", "error": "boom"})), ev(json!({"type": "stream_stopped"}))], "error-case", &strings(&["do work"]));
    let mut run = EvalRun {
        name: "test-termination-json-001".into(),
        results: vec![
            CaseResult { title: "budget-case".into(), session: Some(budget_session()), ..Default::default() },
            CaseResult { title: "normal-case".into(), session: Some(normal_session()), ..Default::default() },
            CaseResult { title: "error-case".into(), error: "container failed".into(), session: Some(error_sess), ..Default::default() },
        ],
        ..Default::default()
    };
    let path = save_run_sessions_json(&mut run, dir.path()).unwrap();
    let data = std::fs::read_to_string(path).unwrap();
    let out: RunOutput = serde_json::from_str(&data).unwrap();
    assert_eq!(out.sessions.len(), 3);
    let by_title = |t: &str| out.sessions.iter().find(|s| s.title == t).unwrap();

    let budget = by_title("budget-case");
    assert!(budget.messages[2].termination.is_some());
    assert_eq!(budget.messages[3].message.as_ref().unwrap().message.content, BUDGET_STOP_TEXT);
    let r = budget.eval_result.as_ref().unwrap();
    let t = r.termination.as_ref().unwrap();
    assert_eq!((t.reason.as_str(), t.config_path.as_str()), (TERMINATION_REASON_BUDGET_EXCEEDED, "budget.max_cost"));
    assert!(r.passed, "termination must not affect scoring");
    assert!(r.error.is_empty());

    let normal = by_title("normal-case");
    assert!(normal.eval_result.as_ref().unwrap().termination.is_none());
    assert!(normal.termination().is_none());

    let errored = by_title("error-case");
    let r = errored.eval_result.as_ref().unwrap();
    assert!(r.termination.is_none());
    assert_eq!(r.error, "container failed");
    assert!(!r.passed);

    let raw: serde_json::Value = serde_json::from_str(&data).unwrap();
    for s in raw["sessions"].as_array().unwrap() {
        let term = s["eval_result"].get("termination");
        if s["title"] != "budget-case" {
            assert!(term.is_none(), "{} must not expose a termination", s["title"]);
            continue;
        }
        for k in term.unwrap().as_object().unwrap().keys() {
            assert!(["reason", "budget", "limit", "used", "max", "config_path", "message"].contains(&k.as_str()));
        }
    }
}

#[test]
fn test_session_json_without_termination_loads() {
    let legacy = r#"{
        "id": "old-session",
        "title": "old-eval",
        "messages": [
            {"message": {"agent_name": "", "message": {"role": "user", "content": "hi", "created_at": "2024-01-15T10:30:00Z"}}},
            {"message": {"agent_name": "root", "message": {"role": "assistant", "content": "hello", "created_at": "2024-01-15T10:30:01Z"}}}
        ],
        "eval_result": {"passed": true, "cost": 0, "output_tokens": 0, "checks": {}},
        "created_at": "2024-01-15T10:30:00Z",
        "tools_approved": false,
        "hide_tool_results": false,
        "max_iterations": 0,
        "starred": false,
        "input_tokens": 0,
        "output_tokens": 0,
        "cost": 0
    }"#;
    let s: EvalSession = serde_json::from_str(legacy).unwrap();
    assert!(s.termination().is_none());
    assert!(s.eval_result.as_ref().unwrap().termination.is_none());
    assert_eq!(s.messages.len(), 2);
    assert_eq!(s.duration_nanos(), 1_000_000_000);
}

#[test]
fn test_save_run_evaluator_judge() {
    for p in [None, Some(0.0), Some(0.9)] {
        let mut run = EvalRun {
            name: "judge-results".into(),
            config: Config { judge_type: JUDGE_TYPE_EVALUATOR.into(), judge_model: "typesafe/jev-latest".into(), ..Default::default() },
            results: vec![CaseResult {
                session: Some(EvalSession::default()),
                relevance_expected: 1.0,
                relevance_results: vec![RelevanceResult { criterion: "criterion".into(), probability: p, ..Default::default() }],
                ..Default::default()
            }],
            ..Default::default()
        };
        let dir = tempfile::tempdir().unwrap();
        let path = save_run_sessions_json(&mut run, dir.path()).unwrap();
        let data = std::fs::read_to_string(path).unwrap();
        let out: RunOutput = serde_json::from_str(&data).unwrap();
        assert_eq!(out.config.judge_type, JUDGE_TYPE_EVALUATOR);
        assert_eq!(out.config.judge_model, "typesafe/jev-latest");
        let result = &out.sessions[0].eval_result.as_ref().unwrap().checks.relevance.as_ref().unwrap().results[0];
        assert_eq!(result.probability, p);
        assert_eq!(data.contains(r#""probability""#), p.is_some());
    }
}

#[test]
fn eval_session_rejects_unknown_criteria_and_round_trips() {
    assert!(serde_json::from_str::<EvalSession>(r#"{"evals":{"relevance":[],"typo":true}}"#).is_err());
    let s: EvalSession = serde_json::from_str(r#"{"evals":{"size":"M"}}"#).unwrap();
    let v = serde_json::to_value(&s).unwrap();
    assert_eq!(v["evals"], json!({"relevance": null, "size": "M"}), "nil relevance encodes as null like Go");
    assert_eq!(v["created_at"], "0001-01-01T00:00:00Z");
    let back: EvalSession = serde_json::from_value(v).unwrap();
    assert_eq!(back, s);
}

/// Go `pkg/session` `TestEvalCriteriaUnmarshalJSON` (session_test.go:537);
/// the type lives here until the runtime session carries it.
#[test]
fn eval_criteria_unmarshal_json() {
    let rows: [(&str, &str, Option<EvalCriteria>); 4] = [
        (
            "valid fields",
            r#"{"relevance":["is correct"],"size":"M","setup":"echo hello","working_dir":"mydir"}"#,
            Some(EvalCriteria {
                relevance: Some(vec!["is correct".into()]),
                size: "M".into(),
                setup: "echo hello".into(),
                working_dir: "mydir".into(),
                ..Default::default()
            }),
        ),
        (
            "valid with assertions",
            r#"{"relevance":[],"assertions":[{"name":"has greeting","type":"contains","value":"hello"}]}"#,
            Some(EvalCriteria {
                relevance: Some(vec![]),
                assertions: vec![Assertion::new("has greeting", "contains", "hello")],
                ..Default::default()
            }),
        ),
        ("empty object", "{}", Some(EvalCriteria::default())),
        ("unknown field rejected", r#"{"relevance":[],"unknown_field":"value"}"#, None),
    ];
    for (name, input, want) in rows {
        let got = serde_json::from_str::<EvalCriteria>(input);
        match want {
            Some(want) => assert_eq!(got.unwrap(), want, "{name}"),
            None => assert!(got.is_err(), "{name}"),
        }
    }
}
