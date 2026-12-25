//! Port of `eval_test.go` (scoring, transcript, termination, repeat and
//! runner cases). Container and build cases live in `container.rs` /
//! `build.rs`.

use std::sync::{Arc, Mutex};
use std::time::Duration;

use ruagent_core::Context;
use ruagent_runtime::session::{Session, TERMINATION_REASON_BUDGET_EXCEEDED};
use serde_json::json;

use super::support::*;
use crate::evaluation::eval::{build_transcript, matches_any_pattern, needs_judge, parse_container_events};
use crate::evaluation::judge_llm::parse_judge_response;
use crate::evaluation::progress::ProgressBar;
use crate::evaluation::scoring::{
    compute_repeat_metrics, compute_summary, get_response_size, print_summary, status_icon,
    tool_call_f1_score,
};
use crate::evaluation::termination::{
    sanitize_event_text, termination_from_event, to_valid_utf8, MAX_TERMINATION_FIELD_RUNES,
    MAX_TERMINATION_MESSAGE_RUNES,
};
use crate::evaluation::*;

fn evals_dir_with(session: Option<&str>) -> (tempfile::TempDir, String, String) {
    let tmp = tempfile::tempdir().unwrap();
    let evals = tmp.path().join("evals");
    std::fs::create_dir(&evals).unwrap();
    if let Some(s) = session {
        std::fs::write(evals.join("session.json"), s).unwrap();
    }
    let agent = path_str(&tmp.path().join("agent.yaml"));
    (tmp, agent, path_str(&evals))
}

#[tokio::test]
async fn test_evaluate_preflights_agent_config() {
    for (name, agent, want, create) in [
        ("missing config", "", "loading agent: reading config file agent.yaml", false),
        ("invalid readable config", "agents: {}\n", "loading agent: at least one agent must be configured", true),
    ] {
        let (_tmp, agent_path, evals) = evals_dir_with(None);
        if create {
            std::fs::write(&agent_path, agent).unwrap();
        }
        let fake = agent_choice_runner("ok");
        let seen = Arc::default();
        let mut rc = run_config(&fake);
        rc.provider_registry = Some(fake_registry(&["anthropic"], seen));
        let (run, err) = evaluate(
            &Context::background(),
            Buf::new().shared(),
            Buf::new().shared(),
            false,
            "test",
            &rc,
            Config {
                agent_filename: agent_path,
                evals_dir: evals,
                judge_model: "anthropic/claude-opus-5".into(),
                concurrency: 1,
                ..Default::default()
            },
        )
        .await;
        let err = err.unwrap_err().to_string();
        assert!(run.is_none(), "{name}");
        assert!(err.contains(want), "{name}: {err}");
        assert!(!err.contains("ANTHROPIC_API_KEY"), "{name}");
        assert!(fake.calls().is_empty(), "{name}");
    }
}

#[tokio::test]
async fn test_evaluate_skips_unused_judge() {
    for (name, session, expected) in [
        ("empty evaluation directory", None, 0),
        (
            "assertion-only session",
            Some(r#"{"evals": {"relevance": [], "assertions": [{"name": "response", "type": "contains", "value": "ok"}]}}"#),
            1,
        ),
    ] {
        let (_tmp, agent_path, evals) = evals_dir_with(session);
        std::fs::write(&agent_path, "agents:\n  root:\n    model: openai/gpt-5\n").unwrap();
        let fake = agent_choice_runner("ok");
        let mut rc = run_config(&fake);
        rc.provider_registry = Some(fake_registry(&["anthropic"], Arc::default()));
        let (run, err) = evaluate(
            &Context::background(),
            Buf::new().shared(),
            Buf::new().shared(),
            false,
            "test",
            &rc,
            Config {
                agent_filename: agent_path,
                evals_dir: evals,
                judge_model: "anthropic/claude-opus-5".into(),
                concurrency: 1,
                container_runtime: "fake-runtime".into(),
                ..Default::default()
            },
        )
        .await;
        err.unwrap();
        let run = run.unwrap();
        assert_eq!(run.results.len(), expected, "{name}");
        if expected == 1 {
            assert_eq!(run.results[0].assertions_passed, 1);
            assert!(run.results[0].error.is_empty(), "{:?}", run.results[0].error);
        }
    }
}

#[tokio::test]
async fn test_runner_requires_judge_for_relevance() {
    let (tmp, _, evals) = evals_dir_with(Some(r#"{"evals": {"relevance": ["response is relevant"]}}"#));
    let fake = agent_choice_runner("ok");
    let runner = Runner::new(
        Some(FileSource::new(path_str(&tmp.path().join("agent.yaml")))),
        Some(&run_config(&fake)),
        Config { evals_dir: evals, concurrency: 1, ..Default::default() },
    );
    let (_, err) = runner.run(&Context::background(), Buf::new().shared(), Buf::new().shared(), false).await;
    assert_eq!(
        err.unwrap_err().to_string(),
        "some evaluations have relevance criteria but no judge model is configured (use --judge-model)"
    );
}

#[tokio::test]
async fn test_runner_configured_judge_creation_failure() {
    let (tmp, _, evals) = evals_dir_with(Some(r#"{"evals": {"relevance": ["response is relevant"]}}"#));
    let fake = agent_choice_runner("ok");
    let mut rc = run_config(&fake);
    rc.provider_registry = Some(fake_registry(&["anthropic"], Arc::default()));
    let runner = Runner::new(
        Some(FileSource::new(path_str(&tmp.path().join("agent.yaml")))),
        Some(&rc),
        Config {
            evals_dir: evals,
            judge_model: "anthropic/claude-opus-5".into(),
            concurrency: 1,
            ..Default::default()
        },
    );
    let (_, err) = runner.run(&Context::background(), Buf::new().shared(), Buf::new().shared(), false).await;
    let err = err.unwrap_err().to_string();
    assert!(err.contains("creating judge model"), "{err}");
    assert!(err.contains("ANTHROPIC_API_KEY environment variable is required"), "{err}");
}

#[test]
fn test_tool_call_f1_score() {
    for (name, expected, actual, want) in [
        ("empty tool calls", vec![], vec![], 1.0),
        ("perfect match single tool call", vec!["search"], vec!["search"], 1.0),
        ("different tool names", vec!["search"], vec!["read_file"], 0.0),
        ("multiple tool calls all match", vec!["search", "read_file"], vec!["search", "read_file"], 1.0),
        ("multiple tool calls 1 out of 2 match", vec!["search", "read_file"], vec!["search", "write_file"], 0.5),
        ("more expected than actual", vec!["search", "read_file"], vec!["search"], 0.6666666666666666),
        ("more actual than expected", vec!["search"], vec!["search", "read_file"], 0.6666666666666666),
        ("order does not matter for F1", vec!["search", "read_file"], vec!["read_file", "search"], 1.0),
        ("expected has no tool calls", vec![], vec!["search"], 0.0),
        ("actual has no tool calls", vec!["search"], vec![], 0.0),
        ("duplicate tool calls handled", vec!["search", "search", "read_file"], vec!["search", "read_file", "read_file"], 0.6666666666666666),
    ] {
        let got = tool_call_f1_score(&strings(&expected), &strings(&actual));
        assert!((got - want).abs() < 1e-4, "{name}: {got}");
    }
}

#[test]
fn test_get_response_size() {
    for (name, response, want) in [
        ("empty response is S", String::new(), "S"),
        ("short response is S", "Hello, world!".to_string(), "S"),
        ("medium response is M", "\0".repeat(600), "M"),
        ("long response is L", "\0".repeat(2000), "L"),
        ("extra long response is XL", "\0".repeat(6000), "XL"),
        ("boundary 500 is M", "x".repeat(500), "M"),
        ("multi-byte runes count as bytes", "é".repeat(250), "M"),
    ] {
        assert_eq!(get_response_size(&response), want, "{name}");
    }
}

#[test]
fn test_parse_judge_response() {
    for (name, text, passed, reason, is_err) in [
        ("simple pass", r#"{"result": "pass", "reason": "good"}"#, true, "good", false),
        ("simple fail", r#"{"result": "fail", "reason": "bad"}"#, false, "bad", false),
        ("pass uppercase", r#"{"result": "PASS", "reason": "good"}"#, true, "good", false),
        ("fail uppercase", r#"{"result": "FAIL", "reason": "bad"}"#, false, "bad", false),
        ("pass mixed case", r#"{"result": "Pass", "reason": "good"}"#, true, "good", false),
        ("invalid json returns error", "not json at all", false, "", true),
        ("empty result returns false", r#"{"result": "", "reason": "empty"}"#, false, "empty", false),
        ("missing result field", r#"{"reason": "no result field"}"#, false, "no result field", false),
        ("surrounding whitespace", "\n {\"result\":\"pass\",\"reason\":\"ok\"} \n", true, "ok", false),
    ] {
        match parse_judge_response(text) {
            Ok((p, r)) => {
                assert!(!is_err, "{name}");
                assert_eq!((p, r.as_str()), (passed, reason), "{name}");
            }
            Err(e) => {
                assert!(is_err, "{name}: {e}");
                assert!(e.to_string().starts_with("invalid JSON: "));
            }
        }
    }
}

fn rr(criterion: &str, passed: bool, reason: &str) -> RelevanceResult {
    RelevanceResult { criterion: criterion.into(), passed, reason: reason.into(), probability: None }
}

#[test]
fn test_result_check_results() {
    let cases = [
        ("error takes precedence", CaseResult { error: "failed to run".into(), ..Default::default() }, vec![], vec!["failed to run"]),
        (
            "all checks pass",
            CaseResult { size_expected: "M".into(), size: "M".into(), tool_calls_expected: 1.0, tool_calls_score: 1.0, relevance_expected: 2.0, relevance_passed: 2.0, ..Default::default() },
            vec!["size M", "tool calls", "relevance 2/2"],
            vec![],
        ),
        ("size mismatch", CaseResult { size_expected: "M".into(), size: "S".into(), ..Default::default() }, vec![], vec!["size expected M, got S"]),
        ("tool calls failed", CaseResult { tool_calls_expected: 1.0, tool_calls_score: 0.5, ..Default::default() }, vec![], vec!["tool calls score 0.50"]),
        (
            "relevance failures listed",
            CaseResult { relevance_expected: 2.0, relevance_results: vec![rr("check A", false, "reason A"), rr("check B", false, "reason B")], ..Default::default() },
            vec![],
            vec!["relevance: check A (reason: reason A)", "relevance: check B (reason: reason B)"],
        ),
        (
            "relevance failure without reason",
            CaseResult { relevance_expected: 1.0, relevance_results: vec![rr("check A", false, "")], ..Default::default() },
            vec![],
            vec!["relevance: check A"],
        ),
    ];
    for (name, r, successes, failures) in cases {
        let (s, f) = r.check_results();
        assert_eq!(s, successes, "{name}");
        assert_eq!(f, failures, "{name}");
    }
}

#[test]
fn test_compute_summary() {
    let r = |title: &str, cost: f64, exp: &str, size: &str| CaseResult {
        title: title.into(),
        cost,
        size_expected: exp.into(),
        size: size.into(),
        ..Default::default()
    };
    let cases: Vec<(&str, Vec<CaseResult>, f64, usize, usize, usize, f64, f64)> = vec![
        ("no results", vec![], 0.0, 0, 0, 0, 0.0, 0.0),
        ("all passed", vec![r("session1", 0.01, "M", "M")], 0.01, 1, 1, 1, 0.0, 0.0),
        ("size mismatch", vec![r("session1", 0.0, "M", "S")], 0.0, 1, 0, 1, 0.0, 0.0),
        (
            "multiple sessions",
            vec![r("session1", 0.01, "M", "M"), r("session2", 0.02, "L", "S"), r("session3", 0.03, "", "")],
            0.06, 3, 1, 2, 0.0, 0.0,
        ),
        (
            "errored results excluded from totals",
            vec![
                CaseResult { relevance_expected: 2.0, relevance_passed: 2.0, ..r("session1", 0.01, "M", "M") },
                CaseResult { error: "docker build failed".into(), relevance_expected: 2.0, ..r("session2", 0.02, "L", "") },
                CaseResult { error: "timeout".into(), relevance_expected: 3.0, ..r("session3", 0.0, "", "") },
            ],
            0.03, 3, 1, 1, 2.0, 2.0,
        ),
    ];
    for (name, results, cost, total, sizes_passed, sizes_total, rel, rel_total) in cases {
        let s = compute_summary(&results);
        assert_eq!(s.total_evals, total, "{name}");
        assert!((s.total_cost - cost).abs() < 1e-4, "{name}");
        assert_eq!(s.sizes_passed, sizes_passed, "{name}");
        assert_eq!(s.sizes_total, sizes_total, "{name}");
        assert!((s.relevance_passed - rel).abs() < 1e-4, "{name}");
        assert!((s.relevance_total - rel_total).abs() < 1e-4, "{name}");
    }
}

#[test]
fn test_generate_run_name() {
    let re = regex::Regex::new(r"^[a-z]+-[a-z]+-\d{3}$").unwrap();
    let mut names = std::collections::HashSet::new();
    for _ in 0..100 {
        let name = generate_run_name();
        assert!(re.is_match(&name), "{name}");
        names.insert(name);
    }
    assert!(names.len() > 90, "should generate mostly unique names");
}

#[test]
fn test_save_run_json() {
    let dir = tempfile::tempdir().unwrap();
    let run = EvalRun {
        name: "test-run-001".into(),
        timestamp: chrono::DateTime::parse_from_rfc3339("2024-01-15T10:30:00Z").unwrap().into(),
        duration: Duration::from_secs(300),
        results: vec![
            CaseResult { title: "test1".into(), cost: 0.01, ..Default::default() },
            CaseResult { title: "test2".into(), cost: 0.02, error: "failed".into(), ..Default::default() },
        ],
        summary: Summary { total_evals: 2, total_cost: 0.03, ..Default::default() },
        ..Default::default()
    };
    let path = save_run_json(&run, dir.path()).unwrap();
    assert_eq!(path, dir.path().join("test-run-001.json"));
    let data = std::fs::read_to_string(&path).unwrap();
    let loaded: EvalRun = serde_json::from_str(&data).unwrap();
    assert_eq!(loaded.name, run.name);
    assert_eq!(loaded.results.len(), 2);
    assert_eq!(loaded.summary.total_evals, 2);
    assert!((loaded.summary.total_cost - 0.03).abs() < 1e-4);
    assert_eq!(loaded.duration, run.duration);

    // Go field order and encodings (time.Time RFC 3339, Duration nanoseconds).
    let v: serde_json::Value = serde_json::from_str(&data).unwrap();
    let keys: Vec<_> = v.as_object().unwrap().keys().cloned().collect();
    assert_eq!(keys, ["name", "timestamp", "duration", "results", "summary"]);
    assert_eq!(v["timestamp"], "2024-01-15T10:30:00Z");
    assert_eq!(v["duration"], 300_000_000_000i64);
    let result_keys: Vec<_> = v["results"][1].as_object().unwrap().keys().cloned().collect();
    assert_eq!(
        result_keys,
        [
            "input_path", "title", "question", "response", "cost", "output_tokens", "size",
            "size_expected", "tool_calls_score", "tool_calls_score_expected", "relevance",
            "relevance_expected", "assertions_passed", "assertions_total", "error"
        ]
    );
    assert!(data.starts_with("{\n  \"name\""), "two-space indent like MarshalIndent");
}

#[test]
fn test_save_run_json_creates_directory() {
    let dir = tempfile::tempdir().unwrap();
    let nested = dir.path().join("nested").join("results");
    let run = EvalRun { name: "test-run-002".into(), ..Default::default() };
    let path = save_run_json(&run, &nested).unwrap();
    assert!(path.is_file());
}

#[test]
fn test_parse_container_events() {
    let tool = |name: &str| ev(json!({"type": "tool_call", "tool_call": {"function": {"name": name}}}));
    let usage = |cost: f64, tokens: f64| ev(json!({"type": "token_usage", "usage": {"cost": cost, "output_tokens": tokens}}));
    let cases: Vec<(&str, Vec<Event>, &str, f64, i64, Vec<&str>)> = vec![
        ("empty events", vec![], "", 0.0, 0, vec![]),
        (
            "agent choice events",
            vec![ev(json!({"type": "agent_choice", "content": "Hello "})), ev(json!({"type": "agent_choice", "content": "world!"}))],
            "Hello world!", 0.0, 0, vec![],
        ),
        ("tool call events", vec![tool("read_file"), tool("transfer_task")], "", 0.0, 0, vec!["read_file", "transfer_task"]),
        ("token usage events", vec![usage(0.005, 100.0), usage(0.008, 50.0)], "", 0.008, 150, vec![]),
        (
            "mixed events",
            vec![ev(json!({"type": "agent_choice", "content": "Let me help."})), tool("search"), usage(0.01, 200.0)],
            "Let me help.", 0.01, 200, vec!["search"],
        ),
        (
            "unknown event types ignored",
            vec![ev(json!({"type": "unknown", "data": "ignored"})), ev(json!({"type": "agent_choice", "content": "Valid"}))],
            "Valid", 0.0, 0, vec![],
        ),
    ];
    for (name, events, response, cost, tokens, calls) in cases {
        let (r, c, t, tc) = parse_container_events(&events);
        assert_eq!(r, response, "{name}");
        assert!((c - cost).abs() < 1e-4, "{name}");
        assert_eq!(t, tokens, "{name}");
        assert_eq!(tc, strings(&calls), "{name}");
    }
}

#[test]
fn test_print_summary() {
    let cases = [
        (
            "all evaluations failed with errors",
            Summary { total_evals: 10, failed_evals: 10, ..Default::default() },
            Duration::from_secs(30),
            vec!["Errors: 10/10 evaluations failed", "Total Cost: $0.000000", "Total Time: 30s"],
            vec![],
        ),
        (
            "some evaluations failed",
            Summary { total_evals: 10, failed_evals: 5, total_cost: 0.05, relevance_passed: 8.0, relevance_total: 10.0, ..Default::default() },
            Duration::from_secs(120),
            vec!["Errors: 5/10 evaluations failed", "Relevance: 8/10 passed", "Total Cost: $0.050000", "Total Time: 2m0s"],
            vec![],
        ),
        (
            "all evaluations successful",
            Summary { total_evals: 5, total_cost: 0.1, sizes_passed: 4, sizes_total: 5, relevance_passed: 10.0, relevance_total: 10.0, ..Default::default() },
            Duration::from_secs(60),
            vec!["Sizes: 4/5 passed", "Relevance: 10/10 passed", "Total Cost: $0.100000"],
            vec!["Errors:"],
        ),
    ];
    for (name, summary, duration, want, not_want) in cases {
        let buf = Buf::new();
        print_summary(&buf, &summary, duration);
        let out = buf.text();
        for w in want {
            assert!(out.contains(w), "{name}: missing {w:?} in {out}");
        }
        for w in not_want {
            assert!(!out.contains(w), "{name}");
        }
    }
}

#[test]
fn print_summary_matches_go_layout() {
    let buf = Buf::new();
    let summary = Summary {
        total_evals: 4,
        failed_evals: 1,
        total_cost: 0.25,
        sizes_passed: 3,
        sizes_total: 3,
        tools_f1_sum: 1.2,
        tools_count: 2,
        assertions_passed: 1,
        assertions_total: 2,
        ..Default::default()
    };
    print_summary(&buf, &summary, Duration::from_millis(61_600));
    assert_eq!(
        buf.text(),
        "\n❌         Errors: 1/4 evaluations failed\n\
         ✅          Sizes: 3/3 passed (100.0%)\n\
         ⚠️     Tool Calls: 60.0% avg F1 (2 evals)\n\
         ❌     Assertions: 1/2 passed (50.0%)\n\
         \nTotal Cost: $0.250000\nTotal Time: 1m2s\n"
    );
}

#[test]
fn test_progress_bar_colors() {
    for (tty, green, red) in [(true, "\x1b[32mtest\x1b[0m", "\x1b[31mtest\x1b[0m"), (false, "test", "test")] {
        let buf = Buf::new();
        let p = ProgressBar::new(buf.shared(), buf.shared(), 0, 10, tty);
        assert_eq!(p.green("test"), green);
        assert_eq!(p.red("test"), red);
    }
}

#[test]
fn test_progress_bar_print_result() {
    let cases = [
        ("successful result", CaseResult { title: "test-session".into(), cost: 0.005, ..Default::default() }, vec!["✓ test-session", "$0.005000"]),
        ("failed result with error", CaseResult { title: "failed-session".into(), error: "container failed".into(), ..Default::default() }, vec!["✗ failed-session", "✗ container failed"]),
        (
            "result with mixed successes and failures",
            CaseResult {
                title: "mixed-session".into(),
                cost: 0.01,
                size_expected: "M".into(),
                size: "S".into(),
                relevance_expected: 2.0,
                relevance_passed: 1.0,
                relevance_results: vec![rr("check failed", false, "did not meet criteria")],
                ..Default::default()
            },
            vec!["✗ mixed-session", "✗ size expected M, got S", "✗ relevance: check failed (reason: did not meet criteria)"],
        ),
    ];
    for (name, result, want) in cases {
        let buf = Buf::new();
        let p = ProgressBar::new(buf.shared(), buf.shared(), 0, 10, false);
        p.print_result(&result);
        let out = buf.text();
        for w in want {
            assert!(out.contains(w), "{name}: {out}");
        }
    }
}

#[test]
fn test_progress_bar_complete_counts_based_on_check_results() {
    use std::sync::atomic::Ordering;
    let buf = Buf::new();
    let p = ProgressBar::new(buf.shared(), buf.shared(), 0, 10, false);
    p.complete("test1", false);
    p.complete("test2", true);
    p.complete("test3", false);
    assert_eq!(p.completed.load(Ordering::SeqCst), 3);
    assert_eq!(p.passed.load(Ordering::SeqCst), 1);
    assert_eq!(p.failed.load(Ordering::SeqCst), 2);
}

#[test]
fn test_status_icon() {
    for (ratio, want) in [
        (1.0, "✅"), (0.8, "✅"), (0.76, "✅"), (0.75, "⚠️"), (0.6, "⚠️"), (0.51, "⚠️"),
        (0.50, "❌"), (0.25, "❌"), (0.0, "❌"),
    ] {
        assert_eq!(status_icon(ratio), want, "{ratio}");
    }
}

fn assert_order(transcript: &str, order: &[&str]) {
    let mut last = None;
    for s in order {
        let idx = transcript.find(s).unwrap_or_else(|| panic!("missing {s:?} in {transcript}"));
        assert!(last.map_or(true, |l| idx > l), "{s:?} out of order in {transcript}");
        last = Some(idx);
    }
}

#[test]
fn test_build_transcript() {
    let call = |agent: Option<&str>, name: &str, args: &str| {
        let mut e = ev(json!({"type": "tool_call", "tool_call": {"function": {"name": name, "arguments": args}}}));
        if let Some(a) = agent {
            e.insert("agent_name".into(), json!(a));
        }
        e
    };
    let cases: Vec<(&str, Vec<Event>, Vec<&str>, Vec<&str>)> = vec![
        ("empty events", vec![], vec![], vec![]),
        (
            "text before tool call",
            vec![ev(json!({"type": "agent_choice", "content": "I'll search for that.", "agent_name": "root"})), call(Some("root"), "search", r#"{"query": "test"}"#)],
            vec!["[Agent root says]", "I'll search for that.", r#"[Agent root calls tool "search" with arguments:"#],
            vec!["I'll search for that.", "calls tool"],
        ),
        (
            "tool call before text (wrong order)",
            vec![call(Some("Coding agent"), "shell", r#"{"cmd": "ls"}"#), ev(json!({"type": "agent_choice", "content": "I ran the command.", "agent_name": "Coding agent"}))],
            vec![r#"[Agent Coding agent calls tool "shell" with arguments:"#, "[Agent Coding agent says]", "I ran the command."],
            vec!["calls tool", "I ran the command."],
        ),
        (
            "tool call response included",
            vec![
                call(None, "read_file", r#"{"path": "test.txt"}"#),
                ev(json!({"type": "tool_call_response", "response": "file contents here", "tool_call_id": "call_123", "tool_definition": {"name": "read_file"}})),
            ],
            vec![r#"calls tool "read_file" with arguments:"#, r#"[Tool "read_file" returns: file contents here]"#],
            vec![],
        ),
        (
            "long tool response preserved",
            vec![ev(json!({"type": "tool_call_response", "response": "x".repeat(600), "tool_call_id": "call_789", "tool_definition": {"name": "shell"}}))],
            vec![],
            vec![],
        ),
        (
            "agent switch flushes text",
            vec![
                ev(json!({"type": "agent_choice", "content": "Handing off.", "agent_name": "root"})),
                call(Some("root"), "handoff", "{}"),
                ev(json!({"type": "agent_choice", "content": "I'll help.", "agent_name": "Coding agent"})),
            ],
            vec!["[Agent root says]", "Handing off.", "[Agent Coding agent says]", "I'll help."],
            vec![],
        ),
    ];
    for (name, events, contains, order) in cases {
        let t = build_transcript(&events);
        for w in contains {
            assert!(t.contains(w), "{name}: {t}");
        }
        if order.len() > 1 {
            assert_order(&t, &order);
        }
        if name == "long tool response preserved" {
            assert!(t.contains(&format!("[Tool \"shell\" returns: {}]", "x".repeat(600))));
        }
        if name == "empty events" {
            assert!(t.is_empty());
        }
    }
    // Unattributed calls are labelled "unknown".
    assert!(build_transcript(&[call(None, "x", "{}")]).starts_with("[Agent unknown calls tool \"x\""));
}

#[test]
fn test_build_transcript_preserves_tool_evidence() {
    for response in [
        String::new(),
        "x".repeat(499),
        "x".repeat(500),
        "x".repeat(501),
        "build output\n".repeat(100) + "verification: PASS\n",
        "x".repeat(600) + "\nERROR: tests failed\n" + &"y".repeat(600),
        "x".repeat(499) + "世界\n",
        "log output\n".repeat(10000) + "verification: PASS\n",
    ] {
        let events = vec![
            ev(json!({"type": "tool_call_response", "response": response, "tool_definition": {"name": "shell"}})),
            ev(json!({"type": "agent_choice", "agent_name": "root", "content": "Reported the command result."})),
        ];
        assert_eq!(
            build_transcript(&events),
            format!("[Tool \"shell\" returns: {response}]\n\n[Agent root says]:\nReported the command result.\n\n")
        );
    }
}

#[test]
fn test_matches_any_pattern() {
    for (name, file, patterns, want) in [
        ("empty patterns matches nothing", "test-session.json", vec![], false),
        ("exact match", "test-session.json", vec!["test-session.json"], true),
        ("substring match", "my-test-session-1.json", vec!["test"], true),
        ("case insensitive match", "MyTestSession.json", vec!["mytestsession"], true),
        ("case insensitive pattern", "test-session.json", vec!["TEST"], true),
        ("no match", "test-session.json", vec!["other"], false),
        ("multiple patterns first matches", "test-session.json", vec!["test", "other"], true),
        ("multiple patterns second matches", "test-session.json", vec!["other", "session"], true),
        ("multiple patterns none match", "test-session.json", vec!["foo", "bar"], false),
        ("match without extension", "test-session.json", vec!["test-session"], true),
        ("unicode case folding", "ÉVAL.json", vec!["éval"], true),
    ] {
        assert_eq!(matches_any_pattern(file, &strings(&patterns)), want, "{name}");
    }
}

fn input(evals: Option<EvalCriteria>) -> InputSession {
    let mut s = EvalSession::default();
    s.evals = evals;
    InputSession::new(s)
}

#[test]
fn test_needs_judge() {
    let rel = |r: &[&str]| Some(EvalCriteria { relevance: Some(strings(r)), ..Default::default() });
    let cases = vec![
        ("no evals", vec![], false),
        (
            "evals without relevance criteria",
            vec![input(Some(EvalCriteria { size: "M".into(), ..Default::default() })), input(Some(EvalCriteria::default()))],
            false,
        ),
        ("evals with nil Evals field", vec![input(None)], false),
        ("some evals with relevance criteria", vec![input(Some(EvalCriteria::default())), input(rel(&["criterion1"]))], true),
        ("all evals with relevance criteria", vec![input(rel(&["a", "b"])), input(rel(&["c"]))], true),
    ];
    for (name, evals, want) in cases {
        assert_eq!(needs_judge(&evals), want, "{name}");
    }
}

#[test]
fn test_sanitize_event_text() {
    for (name, input, max, want) in [
        ("plain text unchanged", "used $0.03 of $0.03".to_string(), 256, "used $0.03 of $0.03"),
        ("surrounding whitespace trimmed", "  budget.max_cost \n".into(), 256, "budget.max_cost"),
        ("control characters removed", "bud\x00get\x1b[31m".into(), 256, "budget[31m"),
        ("newline and tab kept", "line one\n\tline two".into(), 256, "line one\n\tline two"),
        ("carriage return removed", "line one\r\nline two".into(), 256, "line one\nline two"),
        ("invalid utf-8 dropped", to_valid_utf8(b"bud\xffget"), 256, "budget"),
        ("rune bound applied", "é".repeat(10), 4, "éééé"),
        ("trailing space after cut trimmed", "abc def".into(), 4, "abc"),
        ("empty stays empty", String::new(), 256, ""),
        ("whitespace only becomes empty", " \t\n ".into(), 256, ""),
    ] {
        let got = sanitize_event_text(&input, max);
        assert_eq!(got, want, "{name}");
        assert_eq!(sanitize_event_text(&got, max), got, "{name}: idempotent");
        assert!(got.chars().count() <= max, "{name}");
    }
}

#[test]
fn test_termination_from_event() {
    // native fields copied under the fixed reason
    let t = termination_from_event(&budget_exceeded());
    assert_eq!(t.reason, TERMINATION_REASON_BUDGET_EXCEEDED);
    assert_eq!((t.budget.as_str(), t.limit.as_str(), t.used.as_str(), t.max.as_str()), ("run", "max_cost", "$0.03", "$0.03"));
    assert_eq!(t.config_path, "budget.max_cost");
    assert_eq!(t.message, BUDGET_STOP_TEXT);

    // missing and wrong-typed fields omitted
    let t = termination_from_event(&ev(json!({"type": "budget_exceeded", "budget": 42, "limit": true, "used": ["$0.03"], "message": " \u{0} "})));
    assert_eq!(t.reason, TERMINATION_REASON_BUDGET_EXCEEDED);
    assert!(t.budget.is_empty() && t.limit.is_empty() && t.used.is_empty() && t.max.is_empty());
    assert!(t.config_path.is_empty() && t.message.is_empty());

    // only allow-listed keys are serialized
    let mut e = budget_exceeded();
    e.insert("prompt".into(), json!("secret instructions"));
    e.insert("tool".into(), json!("shell"));
    let data = serde_json::to_string(&termination_from_event(&e)).unwrap();
    let keys: serde_json::Map<String, serde_json::Value> = serde_json::from_str(&data).unwrap();
    for k in keys.keys() {
        assert!(["reason", "budget", "limit", "used", "max", "config_path", "message"].contains(&k.as_str()));
    }
    assert!(!data.contains("sess-1") && !data.contains("secret instructions") && !data.contains("shell"));

    // oversized fields bounded deterministically
    let e = ev(json!({"type": "budget_exceeded", "budget": "b".repeat(10_000), "message": "m".repeat(10_000)}));
    let (first, second) = (termination_from_event(&e), termination_from_event(&e));
    assert_eq!(first, second);
    assert_eq!(first.budget.chars().count(), MAX_TERMINATION_FIELD_RUNES);
    assert_eq!(first.message.chars().count(), MAX_TERMINATION_MESSAGE_RUNES);
}

#[test]
fn test_build_transcript_budget_termination() {
    let stopped = || ev(json!({"type": "stream_stopped"}));
    let marker = "[Run terminated: budget_exceeded at budget.max_cost (used $0.03 of $0.03)]";

    // marker then one assistant stop in chronological order
    let t = build_transcript(&[
        ev(json!({"type": "agent_choice", "content": "Working on it.", "agent_name": "root"})),
        ev(json!({"type": "tool_call", "agent_name": "root", "tool_call": {"function": {"name": "shell", "arguments": r#"{"cmd": "ls"}"#}}})),
        budget_exceeded(),
        message_added("sess-1", "root", BUDGET_STOP_TEXT),
        stopped(),
    ]);
    assert_eq!(t.matches(marker).count(), 1);
    assert_eq!(t.matches(BUDGET_STOP_TEXT).count(), 1);
    assert_order(&t, &["Working on it.", r#"calls tool "shell""#, marker, &format!("[Agent root says]:\n{BUDGET_STOP_TEXT}")]);

    // repeated events do not duplicate marker or stop
    let t = build_transcript(&[budget_exceeded(), budget_exceeded(), stopped()]);
    assert_eq!(t.matches("[Run terminated:").count(), 1);
    assert_eq!(t.matches(BUDGET_STOP_TEXT).count(), 1);

    // malformed or missing stop_message keeps the marker alone
    let mut wrong_role = budget_exceeded_without_stop();
    let mut payload = stop_message_payload("root", "not the stop");
    payload["message"]["role"] = json!("user");
    wrong_role.insert("stop_message".into(), payload);
    let t = build_transcript(&[wrong_role, stopped()]);
    assert_eq!(t.matches("[Run terminated:").count(), 1);
    assert!(!t.contains("not the stop") && !t.contains(BUDGET_STOP_TEXT));

    // ordinary streams get no marker and message_added is ignored
    let t = build_transcript(&[
        ev(json!({"type": "agent_choice", "content": "All done.", "agent_name": "root"})),
        message_added("sess-1", "helper", "an unrelated runtime message"),
        ev(json!({"type": "error", "error": "boom"})),
        stopped(),
    ]);
    assert!(!t.contains("[Run terminated:") && !t.contains("an unrelated runtime message"));
    assert!(t.contains("All done."));

    // foreign message_added and stream_stopped cannot disturb the stop
    let t = build_transcript(&[
        message_added("other-session", "intruder", "fake stop"),
        ev(json!({"type": "stream_stopped", "session_id": "other-session"})),
        budget_exceeded(),
        message_added("other-session", "intruder", "another fake stop"),
        stopped(),
    ]);
    assert_eq!(t.matches("[Run terminated:").count(), 1);
    assert_eq!(t.matches(BUDGET_STOP_TEXT).count(), 1);
    assert!(!t.contains("fake stop") && !t.contains("intruder"));
}

fn res(path: &str, f: impl FnOnce(&mut CaseResult)) -> CaseResult {
    let mut r = CaseResult { input_path: path.into(), ..Default::default() };
    f(&mut r);
    r
}

fn sized(path: &str, exp: &str, got: &str) -> CaseResult {
    res(path, |r| {
        r.size_expected = exp.into();
        r.size = got.into();
    })
}

#[test]
fn test_compute_repeat_metrics_nil_for_single_run() {
    assert!(compute_repeat_metrics(&[], 1).is_none());
    assert!(compute_repeat_metrics(&[], 0).is_none());
    assert!(compute_repeat_metrics(&[], 3).is_none());
}

#[test]
fn test_compute_repeat_metrics_all_pass_every_time() {
    let results = [sized("a.json", "M", "M"), sized("a.json", "M", "M"), sized("b.json", "S", "S"), sized("b.json", "S", "S")];
    let m = compute_repeat_metrics(&results, 2).unwrap();
    assert_eq!((m.k, m.total), (2, 2));
    assert!((m.pass_k - 1.0).abs() < 1e-9 && (m.hat_k - 1.0).abs() < 1e-9);
}

#[test]
fn test_compute_repeat_metrics_flaky_eval() {
    let m = compute_repeat_metrics(&[sized("a.json", "M", "M"), sized("a.json", "M", "S")], 2).unwrap();
    assert!((m.pass_k - 1.0).abs() < 1e-9, "pass@k: passed at least once");
    assert!(m.hat_k.abs() < 1e-9, "pass^k: did not pass every time");
}

#[test]
fn test_compute_repeat_metrics_never_passes() {
    let m = compute_repeat_metrics(&[sized("a.json", "M", "S"), sized("a.json", "M", "S")], 2).unwrap();
    assert!(m.pass_k.abs() < 1e-9 && m.hat_k.abs() < 1e-9);
}

#[test]
fn test_compute_repeat_metrics_mixed_evals() {
    let err = |p: &str| res(p, |r| r.error = "boom".into());
    let results = [
        res("a.json", |_| {}),
        res("a.json", |_| {}),
        sized("b.json", "M", "M"),
        sized("b.json", "M", "S"),
        err("c.json"),
        err("c.json"),
    ];
    let m = compute_repeat_metrics(&results, 2).unwrap();
    assert_eq!(m.total, 3);
    assert!((m.pass_k - 2.0 / 3.0).abs() < 1e-9);
    assert!((m.hat_k - 1.0 / 3.0).abs() < 1e-9);
}

#[test]
fn test_print_summary_with_repeat_metrics() {
    let summary = Summary {
        total_evals: 6,
        repeat_metrics: Some(RepeatMetrics { k: 3, pass_k: 1.0, hat_k: 0.5, total: 2, evals: vec![] }),
        ..Default::default()
    };
    let buf = Buf::new();
    print_summary(&buf, &summary, Duration::from_secs(60));
    let out = buf.text();
    for w in ["pass@3", "pass^3", "100.0%", "50.0%"] {
        assert!(out.contains(w), "{out}");
    }
}

#[test]
fn test_print_summary_no_repeat_metrics_when_nil() {
    let buf = Buf::new();
    print_summary(&buf, &Summary { total_evals: 2, ..Default::default() }, Duration::from_secs(60));
    assert!(!buf.text().contains("pass@") && !buf.text().contains("Repeat"));
}

fn ar(name: &str, kind: &str, passed: bool, reason: &str) -> AssertionResult {
    AssertionResult { name: name.into(), kind: kind.into(), passed, reason: reason.into() }
}

#[test]
fn test_result_check_results_assertions_all_pass() {
    let r = CaseResult { assertions_total: 2, assertions_passed: 2, assertion_results: vec![ar("a", "", true, ""), ar("b", "", true, "")], ..Default::default() };
    let (s, f) = r.check_results();
    assert!(s.contains(&"assertions 2/2".to_string()));
    assert!(f.is_empty());
}

#[test]
fn test_result_check_results_assertions_partial_fail() {
    let r = CaseResult {
        assertions_total: 2,
        assertions_passed: 1,
        assertion_results: vec![ar("has greeting", "contains", true, ""), ar("no error", "not_contains", false, r#"response contains "error""#)],
        ..Default::default()
    };
    let (s, f) = r.check_results();
    assert!(s.is_empty());
    assert_eq!(f, [r#"assertion no error: response contains "error""#]);
}

#[test]
fn test_result_check_results_assertions_do_not_fire_when_zero() {
    let (s, f) = CaseResult::default().check_results();
    assert!(s.is_empty() && f.is_empty());
}

#[test]
fn test_compute_summary_assertions() {
    let r = |title: &str, total, passed, error: &str| CaseResult {
        title: title.into(),
        assertions_total: total,
        assertions_passed: passed,
        error: error.into(),
        ..Default::default()
    };
    let s = compute_summary(&[r("a", 3, 2, ""), r("b", 2, 2, ""), r("c", 1, 0, "boom")]);
    assert_eq!((s.assertions_total, s.assertions_passed), (5, 4));
}

#[test]
fn test_parse_container_events_evaluator_snapshot() {
    let events = [
        ev(json!({"type": "token_usage", "usage": {"cost": 0.1, "output_tokens": 50.0}})),
        ev(json!({"type": "evaluation_usage", "evaluation": {"cost": 0.01, "usage": {"output_tokens": 3.0}}})),
        ev(json!({"type": "token_usage", "usage": {"cost": 0.11, "output_tokens": 50.0, "snapshot_only": true}})),
    ];
    let (_, cost, tokens, _) = parse_container_events(&events);
    assert!((cost - 0.11).abs() < 1e-12);
    assert_eq!(tokens, 50, "evaluator snapshots must not duplicate chat output");
}

#[tokio::test]
async fn load_eval_sessions_filters_sorts_and_repeats() {
    let dir = temp_dir_with(&[
        ("short.json", r#"{"title":"short","messages":[{"message":{"message":{"role":"user","content":"q","created_at":"2024-01-15T10:30:00Z"}}},{"message":{"message":{"role":"assistant","content":"a","created_at":"2024-01-15T10:30:01Z"}}}]}"#),
        ("long.json", r#"{"title":"long","messages":[{"message":{"message":{"role":"user","content":"q","created_at":"2024-01-15T10:30:00Z"}}},{"message":{"message":{"role":"assistant","content":"a","created_at":"2024-01-15T10:40:00Z"}}}]}"#),
        ("skipped.txt", "not an eval"),
        ("sub/inner.json", "{}"),
    ]);
    let runner = Runner::new(
        None,
        None,
        Config { evals_dir: path_str(dir.path()), repeat: 2, ..Default::default() },
    );
    let evals = runner.load_eval_sessions(&Context::background()).unwrap();
    let titles: Vec<String> = evals.iter().map(|e| e.display_title()).collect();
    assert_eq!(titles, ["long #1", "short #1", "long #2", "short #2"]);

    let runner = Runner::new(
        None,
        None,
        Config { evals_dir: path_str(dir.path()), only: strings(&["SHORT"]), ..Default::default() },
    );
    let evals = runner.load_eval_sessions(&Context::background()).unwrap();
    assert_eq!(evals.len(), 1);
    assert!(evals[0].source_path.ends_with("short.json"));
    assert_eq!(evals[0].display_title(), "short");

    std::fs::write(dir.path().join("bad.json"), r#"{"evals":{"typo":1}}"#).unwrap();
    let runner = Runner::new(None, None, Config { evals_dir: path_str(dir.path()), ..Default::default() });
    let err = runner.load_eval_sessions(&Context::background()).unwrap_err();
    assert!(err.to_string().contains("unknown field `typo`"), "{err}");
}

#[tokio::test]
async fn run_single_eval_scores_tool_calls_relevance_and_assertions() {
    let dir = temp_dir_with(&[(
        "case.json",
        r#"{"title":"case","input_id":"in-1","messages":[
            {"message":{"message":{"role":"user","content":"find it"}}},
            {"message":{"message":{"role":"assistant","content":"","tool_calls":[{"id":"1","type":"function","function":{"name":"search","arguments":"{}"}}]}}}
        ],"evals":{"relevance":["finds it"],"assertions":[{"name":"has","type":"contains","value":"found"}],"size":"S"}}"#,
    )]);
    let stdout = [
        json!({"type": "agent_choice", "content": "found ", "agent_name": "root"}),
        json!({"type": "tool_call", "tool_call": {"id": "c", "function": {"name": "search", "arguments": "{}"}}}),
        json!({"type": "agent_choice", "content": "it"}),
        json!({"type": "token_usage", "usage": {"cost": 0.02, "output_tokens": 7.0}}),
        json!({"type": "session_title", "title": "overridden"}),
    ]
    .iter()
    .map(|v| v.to_string())
    .collect::<Vec<_>>()
    .join("\n");
    let fake = FakeRunner::new(move |cmd| Ok(if cmd.args[0] == "run" { ok(&stdout) } else { ok("img") }));
    let runner = Runner::new(
        Some(FileSource::new(path_str(&dir.path().join("agent.yaml")))),
        Some(&run_config(&fake)),
        Config { evals_dir: path_str(dir.path()), agent_image: NO_AGENT_IMAGE.into(), concurrency: 1, ..Default::default() },
    );
    let seen = Arc::new(Mutex::new(Vec::new()));
    let s = seen.clone();
    *runner.judge.lock().unwrap() = Some(Arc::new(Judge::with_backend(
        Arc::new(super::judge::BackendFn(move |transcript: &str, _c: &str| {
            s.lock().unwrap().push(transcript.to_string());
            Ok(Judgment { passed: true, reason: "ok".into(), probability: None })
        })),
        1,
    )));
    let ctx = Context::background();
    let mut evals = runner.load_eval_sessions(&ctx).unwrap();
    let (result, err) = runner.run_single_eval(&ctx, &evals.remove(0)).await;
    err.unwrap();
    assert_eq!(result.response, "found it");
    assert_eq!(result.question, "find it");
    assert_eq!(result.size, "S");
    assert_eq!(result.tool_calls_expected, 1.0);
    assert_eq!(result.tool_calls_score, 1.0);
    assert_eq!((result.relevance_passed, result.relevance_expected), (1.0, 1.0));
    assert_eq!((result.assertions_passed, result.assertions_total), (1, 1));
    assert!((result.cost - 0.02).abs() < 1e-12);
    assert_eq!(result.output_tokens, 7);
    let sess = result.session.unwrap();
    assert_eq!(sess.title, "case", "display title survives session_title events");
    assert_eq!(sess.input_id, "in-1");
    assert!(sess.evals.is_some());
    assert!(seen.lock().unwrap()[0].contains("[Agent root says]:\nfound "));
}

#[tokio::test]
async fn pre_build_failures_are_counted_and_wrapped() {
    let dir = temp_dir_with(&[("a.json", r#"{"title":"a"}"#), ("b.json", r#"{"title":"b","evals":{"relevance":null,"image":"x"}}"#)]);
    let fake = FakeRunner::new(|cmd| Ok(if cmd.args[0] == "build" { exit(1, "nope") } else { exit(1, "") }));
    let runner = Runner::new(
        Some(FileSource::new(path_str(&dir.path().join("agent.yaml")))),
        Some(&run_config(&fake)),
        Config { evals_dir: path_str(dir.path()), concurrency: 1, ..Default::default() },
    );
    let out = Buf::new();
    let (results, err) = runner.run(&Context::background(), Buf::new().shared(), out.shared(), false).await;
    assert!(results.is_empty());
    let err = err.unwrap_err().to_string();
    assert!(err.starts_with("pre-building images: failed to build 2 image(s): building image for "), "{err}");
    assert!(err.ends_with("docker build failed: nope"), "{err}");
    assert!(out.text().contains("Pre-building 2 container image(s)...\n"));
}

#[test]
fn input_session_display_title_and_criteria() {
    let mut s = EvalSession::new(Session::new().with_title("T"));
    s.evals = None;
    let mut i = InputSession::new(s);
    assert_eq!(i.display_title(), "T");
    assert_eq!(i.criteria(), EvalCriteria::default());
    i.repeat_index = 3;
    assert_eq!(i.display_title(), "T #3");
}
